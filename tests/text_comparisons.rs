//! `==`, `!=`, and `match` on texts, which machine code compares inline
//! (`FnGen::texts_differ` in `src/native/typed.rs`): the lengths first, then the bytes a
//! word at a time, a long text in the runtime, and a constant of at most 8 bytes as an
//! immediate. These tests compare the `off`, `tir`, and `typed` modes, and compiled
//! programs with bytecode, on texts of each length around a word and around the length at
//! which the runtime compares.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::*;
use rift::store::Workspace;
use rift::vm::Native;
use std::fmt::Write;
use std::process::Command;

fn build(src: &str) -> Workspace {
    let ws = common::build(&[("t.rift", src)]);
    let found: Vec<_> = common::diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(found.is_empty(), "{found:#?}\n{src}");
    ws
}

/// Runs `t.main` in the three modes with `max_steps`, checks that they agree and that
/// machine code leaves no allocation behind, and returns the outcome.
fn agree_at(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let entry = ws.lookup("t", "main").expect("the program has a main");
    let run = |mode| run_entry(ws, entry, Vec::new(), mode, max_steps).0;
    let off = run(Native::Off);
    for mode in [Native::Tir, Native::Typed] {
        assert_eq!(off, run(mode), "{mode:?} differs from off: {what}");
    }
    let before = counting::live();
    run(Native::Typed);
    assert_eq!(
        counting::live(),
        before,
        "limit {max_steps:?} leaks: {what}"
    );
    off
}

fn agree(src: &str) -> Outcome {
    let ws = build(src);
    agree_at(&ws, None, src)
}

/// What `src` prints when it is compiled.
fn compiled(src: &str) -> String {
    let dir = common::TestDir::new("text-comparisons");
    let (from, to) = (dir.join("t.rift"), dir.join("t"));
    std::fs::write(&from, src).unwrap();
    let built = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["build", "--aot-c"])
        .arg(&from)
        .arg("-o")
        .arg(&to)
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let ran = common::bounded("the compiled program", || {
        Command::new(&to).output().unwrap()
    });
    assert!(ran.status.success(), "{ran:?}");
    String::from_utf8(ran.stdout).unwrap()
}

/// A text of `len` bytes of ASCII, with `end` as its last byte.
fn ascii(len: usize, end: char) -> String {
    let letters = "abcdefghijklmnopqrstuvwxyz".chars().cycle();
    let mut out: String = letters.take(len.saturating_sub(1)).collect();
    if len > 0 {
        out.push(end);
    }
    out
}

/// Every form of a comparison of two texts, as one digit each. `built` gives each text an
/// allocation of its own.
const FORMS: &str = "module t

function digit(b: Bool) -> Text {
  return if b { \"1\" } else { \"0\" }
}

function built(t: Text) -> Text {
  return t + text_slice(\"x\", 1, 1)
}

function forms(a: Text, b: Text) -> Text {
  var out = digit(a == b) + digit(a != b) + digit(!(a == b))
  if a == b { out = out + \"1\" } else { out = out + \"0\" }
  if a != b { out = out + \"1\" }
  if !(a != b) && a == b { out = out + \"1\" }
  var passes = 0
  while a == b && passes < 3 { passes = passes + 1 }
  return out + text_of_int(passes)
}
";

/// The digits of `forms` for texts that are equal or not.
fn digits(equal: bool) -> &'static str {
    if equal { "100113" } else { "011010" }
}

#[test]
fn texts_of_each_length_compare_by_their_bytes() {
    let mut src = FORMS.to_string();
    let mut expected = String::new();
    let mut lines = String::new();
    let mut add = |a: &str, b: &str| {
        writeln!(lines, "  print(forms(built(\"{a}\"), built(\"{b}\")))").unwrap();
        writeln!(expected, "{}", digits(a == b)).unwrap();
    };
    for len in (0..=26).chain(120..=137).chain([255, 256, 1000]) {
        let text = ascii(len, 'e');
        add(&text, &text);
        add(&text, &ascii(len, 'f'));
        add(&text, &ascii(len + 1, 'e'));
        if len > 0 {
            let other_start = format!("Z{}", &text[1..]);
            add(&other_start, &text);
        }
        if len > 1 {
            // The last character takes two bytes, so the lengths in bytes are equal and
            // one text is ASCII and the other is not.
            let wide = format!("{}é", &text[..len - 2]);
            add(&wide, &text);
            add(&wide, &wide);
            add(&wide, &format!("{}è", &text[..len - 2]));
        }
    }
    src += &format!("\nfunction main() -> Unit effects {{ io }} {{\n{lines}}}\n");
    let out = agree(&src);
    assert_eq!(out.output, expected);
    assert_eq!(compiled(&src), expected);
}

/// The constants of the test below: each length to 9 bytes, some with characters of more
/// than one byte, and a zero byte.
const CONSTANTS: &[&str] = &[
    "",
    "a",
    "a\0",
    "\0",
    "é",
    "ab",
    "abc",
    "日",
    "abcd",
    "abcde",
    "日本",
    "abcdef",
    "abcdefg",
    "abcdefgh",
    "éééé",
    "abcdefgi",
    "abcdefghi",
    "a longer constant of the program",
];

#[test]
fn a_text_compares_with_constants_on_either_side_and_in_a_match() {
    let mut src = FORMS.to_string();
    let mut calls = String::new();
    let mut expected = String::new();
    for (i, c) in CONSTANTS.iter().enumerate() {
        let k = c;
        write!(
            src,
            "
function c{i}(t: Text) -> Text {{
  var out = digit(t == \"{k}\") + digit(\"{k}\" == t) + digit(t != \"{k}\")
  if \"{k}\" != t {{ out = out + \"0\" }} else {{ out = out + \"1\" }}
  if t == \"{k}\" {{ return out + \"1\" }}
  return out + \"0\"
}}
"
        )
        .unwrap();
        writeln!(calls, "    print(c{i}(t))").unwrap();
    }
    src += "\nfunction which(t: Text) -> I64 {\n  return match t {\n";
    for (i, c) in CONSTANTS.iter().enumerate() {
        writeln!(src, "    \"{}\" => {i}", c).unwrap();
    }
    src += "    _ => -1\n  }\n}\n";
    let mut texts: Vec<String> = CONSTANTS.iter().map(|c| c.to_string()).collect();
    texts.extend(
        [
            "b",
            "aa",
            "abd",
            "xbcdefgh",
            "abcdefg\0",
            "è",
            "a longer constant of the programs",
        ]
        .map(String::from),
    );
    let mut lines = String::new();
    for t in &texts {
        writeln!(lines, "    built(\"{}\"),", t).unwrap();
        for c in CONSTANTS {
            expected += if t == c { "11011\n" } else { "00100\n" };
        }
        let at = CONSTANTS.iter().position(|c| c == t);
        writeln!(expected, "{}", at.map_or(-1, |i| i as i64)).unwrap();
    }
    write!(
        src,
        "
function main() -> Unit effects {{ io }} {{
  const texts = [
{lines}  ]
  for t in texts {{
{calls}    print(text_of_int(which(t)))
  }}
}}
"
    )
    .unwrap();
    let out = agree(&src);
    assert_eq!(out.output, expected);
    assert_eq!(compiled(&src), expected);
}

/// Numbers in every register live across the comparisons of a loop, one of them of texts
/// that the runtime compares. The texts are a parameter, a field, an element, and a
/// constant.
#[test]
fn a_comparison_keeps_the_numbers_and_the_texts_in_registers() {
    let names: Vec<String> = (0..14).map(|i| format!("n{i}")).collect();
    let floats: Vec<String> = (0..12).map(|i| format!("f{i}")).collect();
    let mut start = String::new();
    let mut step = String::new();
    for (i, n) in names.iter().enumerate() {
        writeln!(start, "  var {n} = {i}").unwrap();
        writeln!(step, "    {n} = {n} + {}", i + 1).unwrap();
    }
    for (i, f) in floats.iter().enumerate() {
        writeln!(start, "  var {f} = {i}.5").unwrap();
        writeln!(step, "    {f} = {f} + {i}.25").unwrap();
    }
    let ints = names.join(" + ");
    let reals = floats.join(" + ");
    let long = ascii(300, 'e');
    let src = format!(
        "module t

type R = record {{ name: Text, n: I64 }}

function count(t: Text, r: R, ts: List<Text>) -> Text {{
{start}  var hits = 0
  for i in list_range(0, list_length(ts)) {{
    if ts[i] == t {{ hits = hits + 1 }}
    if r.name == ts[i] {{ hits = hits + 10 }}
    if ts[i] != \"short\" {{ hits = hits + 100 }}
    if t == \"{long}\" {{ hits = hits + 1000 }}
{step}  }}
  return text_of_int(hits) + \" \" + text_of_int({ints}) + \" \" + text_of_f64({reals})
}}

function main() -> Unit effects {{ io }} {{
  const long = text_slice(\"{long}\", 0, 300)
  const ts = [long, \"short\", text_slice(\"short!\", 0, 5), long + \"\", \"\", \"{long}\"]
  print(count(long, R {{ name: \"short\", n: 1 }}, ts))
  print(count(\"short\", R {{ name: long, n: 1 }}, ts))
}}
"
    );
    let out = agree(&src);
    // 6 passes: `long` three times, `short` twice, and neither once.
    let ints: i64 = (0..14).map(|i| i + 6 * (i + 1)).sum();
    let reals: f64 = (0..12)
        .map(|i| f64::from(i) + 0.5 + 6.0 * (f64::from(i) + 0.25))
        .sum();
    assert_eq!(
        out.output,
        format!("6423 {ints} {reals:?}\n432 {ints} {reals:?}\n")
    );
}

#[test]
fn a_run_stops_at_the_same_step_around_comparisons() {
    let src = format!(
        "{FORMS}
function name(t: Text) -> Text {{
  return match t {{
    \"\" => \"nothing\"
    \"one\" => forms(t, \"one\")
    \"a text of more than eight bytes\" => \"long\"
    _ => t + \"?\"
  }}
}}

function main() -> Unit effects {{ io }} {{
  for t in text_split(\",one,a text of more than eight bytes,two\", \",\") {{
    print(name(t))
  }}
}}
"
    );
    let ws = build(&src);
    let out = agree_at(&ws, None, &src);
    assert_eq!(out.output, "nothing\n100113\nlong\ntwo?\n");
    for limit in 1..=out.steps {
        agree_at(&ws, Some(limit), &src);
    }
}

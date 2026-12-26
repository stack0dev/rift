//! Machine code reads the numbers of a map's entry where they are, and writes them there
//! when the map and the record have one reference (`src/tir/entries.rs`). These tests
//! compare the `off`, `tir`, and `typed` modes, at every step limit, on maps and records
//! that something else holds, on new keys, and on stops between the read and the write,
//! then on generated programs, and count live allocations.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::*;
use common::numbers::Rng;
use rift::store::Workspace;
use rift::vm::Native;
use std::fmt::Write as _;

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

/// `src` as a workspace, which has no errors.
fn checked(src: &str) -> Workspace {
    let ws = common::build(&[("t.rift", src)]);
    let found: Vec<_> = common::diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(found.is_empty(), "{found:#?}\n{src}");
    ws
}

/// The outcome of `src`, which every mode has, also at each step limit up to `limits`.
fn agree(src: &str, limits: u64) -> Outcome {
    let ws = checked(src);
    for limit in 1..=limits {
        agree_at(&ws, Some(limit), src);
    }
    agree_at(&ws, None, src)
}

const HEAD: &str = "module t

type Row = record {
  n: I64
  top: I64
  sum: F64
  odd: Bool
  small: U8
}

function show(m: Map<Text, Row>) -> Text {
  var out = \"\"
  for k in map_keys(m) {
    const r = map_get_or(m, k, Row { n: 0, top: 40, sum: 0.0, odd: false, small: 0 })
    out = out + k + \"=\" + text_of_int(r.n) + \"/\" + text_of_int(r.top) + \",\" + text_of_f64(r.sum) + (if r.odd { \"o\" } else { \"e\" }) + text_of_int(int_of_u8(r.small)) + \" \"
  }
  return out
}

";

/// A program that counts the words of a text into `m`, with `before`, `between`, and
/// `after` around the read and the write of each entry.
fn counting_words(before: &str, between: &str, after: &str) -> String {
    format!(
        "{HEAD}function main() -> Unit
effects {{ io }}
{{
  var m: Map<Text, Row> = map_empty()
  var held: Map<Text, Row> = map_empty()
  var kept: List<Row> = []
  var i = 0
  for line in text_split(\"ab;1\\ncd;2\\nab;3\\nef;4\\nab;5\\ncd;6\\n\", \"\\n\") {{
    if line != \"\" {{
      const pair = text_split(line, \";\")
      const k = pair[0]
      {before}
      const r = map_get_or(m, k, Row {{ n: 0, top: 40, sum: 0.5, odd: false, small: 250 }})
      {between}
      m = map_set(m, k, Row {{ n: r.n + i, top: r.top + 10, sum: r.sum * 2.0, odd: !r.odd, small: r.small + 1 }})
      {after}
      i += 1
    }}
  }}
  print(show(m))
  print(show(held))
  for r in kept {{ print(text_of_int(r.n) + text_of_f64(r.sum)) }}
}}
"
    )
}

#[test]
fn a_record_of_numbers_is_updated_by_key_in_every_mode_at_every_step_limit() {
    let out = agree(&counting_words("", "", ""), 330);
    assert!(out.result.is_ok(), "{out:?}");
}

#[test]
fn a_map_that_something_else_holds_keeps_its_entries() {
    // The other name is made before the read, between, and after, in some passes only.
    let hold = "if i % 2 == 1 { held = m }";
    for (before, between, after) in [
        (hold, "", ""),
        ("", hold, ""),
        ("", "", hold),
        ("held = m", "held = map_empty()", ""),
    ] {
        agree(&counting_words(before, between, after), 120);
    }
}

#[test]
fn a_record_that_something_else_holds_keeps_its_fields() {
    let keep = "if map_has(m, k) { kept = list_push(kept, map_get_or(m, k, Row { n: 9, top: 40, sum: 9.0, odd: true, small: 9 })) }";
    for (before, between, after) in [(keep, "", ""), ("", keep, ""), ("", "", keep)] {
        agree(&counting_words(before, between, after), 120);
    }
}

#[test]
fn a_map_that_changes_between_the_read_and_the_write_is_looked_up_again() {
    for between in [
        "m = map_remove(m, k)",
        "m = map_remove(m, \"ab\")",
        "m = map_set(m, \"zz\", r)",
        "if i > 2 { m = map_set(m, k, Row { n: 100, top: 40, sum: 1.0, odd: true, small: 1 }) }",
        "for j in list_range(0, 20) { m = map_set(m, text_of_int(j), r) }",
    ] {
        agree(&counting_words("", between, ""), 60);
    }
}

#[test]
fn a_stop_between_the_read_and_the_write_is_the_same_in_every_mode() {
    // `small` overflows at the sixth update of one key, after the numbers before it.
    let src = counting_words("", "", "").replace("small: 250", "small: 253");
    let out = agree(&src, 0);
    assert!(message(&out).contains("overflow"), "{out:?}");
    let src = counting_words("", "if r.n > 3 { print(\"left\") return }", "");
    agree(&src, 0);
}

#[test]
fn keys_and_numbers_of_each_type_agree() {
    for (key, make) in [
        ("Text", "text_of_int(i % 5)"),
        (
            "Text",
            "\"a key too long to be kept in place \" + text_of_int(i % 5)",
        ),
        ("I64", "i % 5"),
        ("Bool", "i % 2 == 0"),
        ("Bytes", "bytes_of_text(text_of_int(i % 5))"),
    ] {
        for (value, first, next, show) in [
            ("I64", "7", "v * 3 + i", "text_of_int(v)"),
            ("I32", "7", "v + 1", "text_of_int(int_of_i32(v))"),
            ("F64", "0.5", "v * 1.5", "text_of_f64(v)"),
            ("Bool", "true", "!v", "(if v { \"t\" } else { \"f\" })"),
        ] {
            let from_was = next.replace('v', "was");
            let src = format!(
                "module t

function main() -> Unit
effects {{ io }}
{{
  var m: Map<{key}, {value}> = map_empty()
  var old: Map<{key}, {value}> = map_empty()
  for i in list_range(0, 17) {{
    const k: {key} = {make}
    const was = map_get_or(m, k, {first})
    m = map_set(m, k, {from_was})
    if i == 9 {{ old = m }}
    match map_get(m, k) {{
      Some(v) => {{ if i % 3 == 0 {{ m = map_set(m, k, {next}) }} }}
      None => {{ m = map_set(m, k, {first}) }}
    }}
  }}
  for v in map_values(m) {{ print({show}) }}
  for v in map_values(old) {{ print({show}) }}
}}
"
            );
            agree(&src, 40);
        }
    }
}

#[test]
fn an_update_of_a_known_key_allocates_nothing_in_machine_code() {
    let made = |passes: u64| {
        let ws = checked(&format!(
            "{HEAD}function main() -> Unit
effects {{ io }}
{{
  var m: Map<Text, Row> = map_empty()
  const keys = [\"a key that is long enough\", \"another key of that length\"]
  for i in list_range(0, {passes}) {{
    const k = keys[i % 2]
    const r = map_get_or(m, k, Row {{ n: 0, top: 40, sum: 0.5, odd: false, small: 1 }})
    m = map_set(m, k, Row {{ n: r.n + i, top: r.top + 10, sum: r.sum + 1.0, odd: !r.odd, small: r.small }})
  }}
  print(show(m))
}}
"
        ));
        let out = agree_at(&ws, None, "the update of two keys");
        assert!(out.result.is_ok(), "{out:?}");
        let entry = ws.lookup("t", "main").expect("the program has a main");
        let before = counting::made();
        run_entry(&ws, entry, Vec::new(), Native::Typed, None);
        counting::made() - before
    };
    // The printed totals have more digits after more passes, in texts of the same count.
    assert_eq!(made(1000), made(4000));
}

/// A few statements that read and write `m` under `k` and `other`.
fn statements(rng: &mut Rng, depth: usize, names: &mut u32) -> String {
    let mut out = String::new();
    for _ in 0..1 + rng.below(3) {
        *names += 1;
        let r = format!("r{names}");
        let k = rng.pick(&["k", "k", "k", "other"]);
        let new = |r: &str| {
            format!(
                "Row {{ n: {r}.n + 1, top: {r}.top + 10, sum: {r}.sum + 0.5, odd: {r}.odd != (i % 2 == 0), small: {r}.small }}"
            )
        };
        let read = format!(
            "const {r} = map_get_or(m, {k}, Row {{ n: i, top: 40, sum: 0.25, odd: false, small: 3 }})\n"
        );
        let _ = match rng.below(if depth == 0 { 7 } else { 11 }) {
            0..=2 => writeln!(out, "{read}m = map_set(m, {k}, {})", new(&r)),
            3 => writeln!(out, "held = m"),
            4 => writeln!(out, "{read}kept = list_push(kept, {r})"),
            5 => writeln!(out, "m = map_remove(m, {k})"),
            6 => writeln!(
                out,
                "counts = map_set(counts, {k}, map_get_or(counts, {k}, i) + 1)"
            ),
            7 => {
                let inside = statements(rng, depth - 1, names);
                write!(
                    out,
                    "{read}if i % {} == 0 {{\n{inside}}}\nm = map_set(m, {k}, {})\n",
                    2 + rng.below(3),
                    new(&r)
                )
            }
            8 => {
                let (some, none) = (
                    statements(rng, depth - 1, names),
                    statements(rng, depth - 1, names),
                );
                write!(
                    out,
                    "match map_get(m, {k}) {{\nSome({r}) => {{\n{some}m = map_set(m, {k}, {})\n}}\nNone => {{\n{none}}}\n}}\n",
                    new(&r)
                )
            }
            9 => {
                let inside = statements(rng, depth - 1, names);
                let n = rng.below(4);
                write!(
                    out,
                    "{read}for _ in list_range(0, {n}) {{\n{inside}m = map_set(m, {k}, {})\n}}\n",
                    new(&r)
                )
            }
            _ => write!(
                out,
                "{read}if {r}.n > {} {{ {} }}\nm = map_set(m, {k}, {})\n",
                rng.below(9),
                rng.pick(&["continue", "break", "held = m", "print(show(m))"]),
                new(&r)
            ),
        };
    }
    out
}

fn generated(rng: &mut Rng) -> String {
    let mut names = 0;
    let body = statements(rng, 3, &mut names);
    let keys = [2, 8, 9, 30][rng.below(4) as usize];
    format!(
        "{HEAD}function main() -> Unit
effects {{ io }}
{{
  var m: Map<Text, Row> = map_empty()
  var held: Map<Text, Row> = map_empty()
  var counts: Map<Text, I64> = map_empty()
  var kept: List<Row> = []
  var i = 0
  var text = \"\"
  for j in list_range(0, 40) {{ text = text + text_of_int(j * 7 % {keys}) + \";x\\n\" }}
  for line in text_split(text, \"\\n\") {{
    if line == \"\" {{ continue }}
    i += 1
    const k = text_split(line, \";\")[0]
    const other = text_of_int(i % 3)
    {body}
  }}
  print(show(m))
  print(show(held))
  for r in kept {{ print(text_of_int(r.n) + text_of_f64(r.sum)) }}
  for v in map_values(counts) {{ print(text_of_int(v)) }}
}}
"
    )
}

#[test]
fn generated_programs_that_update_entries_agree() {
    let mut rng = Rng(0x5eed_0fa9_a911);
    for _ in 0..400 {
        let src = generated(&mut rng);
        let ws = checked(&src);
        agree_at(&ws, None, &src);
        for _ in 0..4 {
            agree_at(&ws, Some(1 + rng.below(4000)), &src);
        }
    }
}

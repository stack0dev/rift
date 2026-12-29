//! Loops that empty a list and fill it again in the same memory (`src/tir/emptied.rs`), in
//! machine code and in compiled programs. The results must be those of the bytecode
//! interpreter.
mod common;
#[path = "common/compiled.rs"]
mod compiled;
#[path = "common/counting.rs"]
mod counting;

use common::modes;
use compiled::{Random, agree_with_bytecode, compile, has_cc};
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::Native;
use std::fmt::Write as _;

/// A type of element, an expression that makes one from the integer `n`, one that makes a
/// text from the element `x`, and one that makes a text from the list `LIST`, with a
/// built-in where there is one.
const ELEMENTS: [(&str, &str, &str, &str); 5] = [
    ("I64", "n * 3", "text_of_int(x)", "text_of_codes(LIST)"),
    ("F64", "f64_of_int(n) / 4.0", "text_of_f64(x)", "show(LIST)"),
    (
        "Bool",
        "n % 3 == 0",
        "text_of_int(if x { 1 } else { 0 })",
        "show(LIST)",
    ),
    (
        "Text",
        "\"t\" + text_of_int(n)",
        "x",
        "text_join(LIST, \",\")",
    ),
    (
        "List<I64>",
        "[n, n]",
        "text_of_int(list_length(x))",
        "show(LIST)",
    ),
];

/// Statements that only append to a list, read it, and empty it.
fn private(r: &mut Random, read: &str, depth: usize) -> String {
    let mut text = String::new();
    for _ in 0..2 + r.below(4) {
        let list = r.pick(&["word", "word", "other"]);
        let c = r.below(9);
        let _ = match r.below(if depth == 0 { 6 } else { 9 }) {
            0 | 1 => writeln!(text, "{list} = list_push({list}, item(i + {c}))"),
            2 => writeln!(
                text,
                "for _ in list_range(0, {}) {{ {list} = list_push({list}, item(i + {c})) }}",
                r.pick(&["1", "3", "5", "20", "70"])
            ),
            3 => writeln!(
                text,
                "out = out + {}\n{list} = []",
                read.replace("LIST", list)
            ),
            4 => writeln!(text, "out = out + {}", read.replace("LIST", list)),
            5 => writeln!(text, "total += list_length({list})\n{list} = []"),
            6 | 7 => {
                let (then, other) = (private(r, read, depth - 1), private(r, read, depth - 1));
                let n = r.below(5);
                writeln!(
                    text,
                    "if list_length({list}) > {n} {{\n{then}}} else {{\n{other}}}"
                )
            }
            _ => writeln!(
                text,
                "if i % 11 == {c} {{ {} }}",
                r.pick(&["break", "continue"])
            ),
        };
    }
    text
}

fn statements(r: &mut Random, depth: usize) -> String {
    let mut text = String::new();
    for _ in 0..1 + r.below(4) {
        let list = r.pick(&["word", "word", "word", "other"]);
        let c = r.below(9);
        let _ = match r.below(if depth == 0 { 11 } else { 13 }) {
            0 | 1 => writeln!(text, "{list} = list_push({list}, item(i + {c}))"),
            2 => writeln!(
                text,
                "for _ in list_range(0, {}) {{ {list} = list_push({list}, item(i + {c})) }}",
                1 + r.below(20)
            ),
            3 => writeln!(text, "out = out + show({list})\n{list} = []"),
            4 => writeln!(text, "total += list_length({list})\n{list} = []"),
            5 => writeln!(text, "rows = list_push(rows, {list})"),
            6 => writeln!(text, "rows = list_push(rows, {list})\n{list} = []"),
            7 => writeln!(text, "held = {list}"),
            8 => writeln!(text, "other = word\nword = []"),
            // The empty list has a second holder when it is filled again.
            9 => writeln!(
                text,
                "total += list_length({list})\n{list} = []\nheld = {list}\n{list} = list_push({list}, item({c}))"
            ),
            10 => writeln!(text, "out = out + show(held)"),
            11 => {
                let (then, other) = (statements(r, depth - 1), statements(r, depth - 1));
                let n = r.below(5);
                writeln!(
                    text,
                    "if list_length({list}) > {n} {{\n{then}}} else {{\n{other}}}"
                )
            }
            _ => {
                let body = statements(r, depth - 1);
                writeln!(text, "for _ in list_range(0, {}) {{\n{body}}}", r.below(9))
            }
        };
    }
    text
}

fn program(seed: u64) -> String {
    let mut r = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let (ty, item, shown, read) = ELEMENTS[r.below(ELEMENTS.len())];
    let mut text = format!(
        "module t

function item(n: I64) -> {ty} => {item}

function show(items: List<{ty}>) -> Text {{
  var out = \"[\"
  for x in items {{ out = out + {shown} + \" \" }}
  return out + \"]\"
}}

"
    );
    // Each pass fills the list past the memory it has, and some passes empty it while
    // another name holds it.
    let _ = write!(
        text,
        "function fill(passes: I64) -> Text {{
var word: List<{ty}> = []
var held: List<{ty}> = []
var out = \"\"
for i in list_range(0, passes) {{
for j in list_range(0, i + {}) {{ word = list_push(word, item(j)) }}
out = out + show(word) + show(held)
word = []
if i % 3 == 0 {{ held = word }}
}}
return out
}}

",
        r.below(4)
    );
    let mut calls = String::from("print(fill(90))\n");
    for f in 0..16 {
        let body = if f < 12 {
            statements(&mut r, 2)
        } else {
            private(&mut r, read, 2)
        };
        let _ = write!(
            text,
            "function f{f}(first: List<{ty}>, passes: I64) -> Text {{
var word = first
var other: List<{ty}> = []
var held: List<{ty}> = []
var rows: List<List<{ty}>> = []
var out = \"\"
var total = 0
for i in list_range(0, passes) {{
{body}}}
for row in rows {{ out = out + show(row) }}
return out + show(word) + show(other) + show(held) + text_of_int(total)
}}

"
        );
        for passes in [1, 40] {
            let _ = writeln!(
                calls,
                "print(f{f}([], {passes}))\nprint(f{f}(kept, {passes}))"
            );
        }
    }
    let _ = write!(
        text,
        "function main() -> Unit effects {{ io }} {{
const kept = [item(1), item(2)]
{calls}print(show(kept))
}}
"
    );
    text
}

fn fuzz(seeds: std::ops::Range<u64>) {
    let (mut emptied, mut by_pointer) = (0, 0);
    for seed in seeds {
        let dir = common::TestDir::new("emptied_lists");
        let source = program(seed);
        let c = compile(&dir, &source);
        emptied += c.matches("= rift_list_emptied(v").count();
        by_pointer += c.matches("->cap <= 64) { _next_").count();
        agree_with_bytecode(&dir, &source);
    }
    println!("{emptied} lists keep their memory, and {by_pointer} their pointer");
    assert!(emptied > 0, "no loop keeps the memory of a list");
    assert!(
        by_pointer > 0,
        "no loop empties a list it appends to by a pointer"
    );
}

#[test]
fn loops_that_empty_a_list_give_the_results_of_bytecode() {
    if has_cc() {
        fuzz(1..9);
    }
}

fn run(ws: &Workspace, name: &str, args: &[Value], mode: Native, limit: u64) -> modes::Outcome {
    let entry = ws.lookup("t", name).expect("the program defines the entry");
    modes::run_entry(ws, entry, args.to_vec(), mode, Some(limit)).0
}

#[test]
fn loops_that_empty_a_list_agree_in_bytecode_and_machine_code() {
    for seed in 1..60 {
        let source = program(seed);
        let ws = modes::workspace(&[("t.rift", &source)]);
        let run = |mode| run(&ws, "main", &[], mode, 100_000_000);
        let expected = run(Native::Off);
        assert!(expected.result.is_ok(), "{:?}\n{source}", expected.result);
        assert_eq!(run(Native::Typed), expected, "seed {seed}:\n{source}");
        let before = counting::live();
        run(Native::Typed);
        assert_eq!(counting::live(), before, "seed {seed}:\n{source}");
    }
}

/// Splits a text into its words, `held` every third one, so that some lists have a second
/// holder when they are emptied. `bad` is the word that reads outside its list.
const WORDS: &str = "module t

function words(bad: I64) -> I64 {
  var word: List<I64> = []
  var names: List<Text> = []
  var held: List<I64> = []
  var total = 0
  var i = 0
  while i < 40 {
    if i % 7 == 6 {
      if i % 3 == 0 { held = word }
      total += word[if total == bad { 99 } else { 0 }]
      word = []
      total += list_length(names) + list_length(held)
      names = []
    } else {
      word = list_push(word, i)
      names = list_push(names, \"n\" + text_of_int(i))
    }
    i += 1
  }
  return total + list_length(word) + list_length(names)
}

function letters(n: I64) -> I64 {
  var word: List<I64> = []
  var total = 0
  for i in list_range(0, n) {
    if i % 10 == 9 {
      total += list_length(word)
      word = []
    } else {
      word = list_push(word, i)
    }
  }
  return total
}
";

#[test]
fn a_stop_at_any_step_drops_each_emptied_list_once() {
    let ws = modes::workspace(&[("t.rift", WORDS)]);
    for bad in [-1, 0, 28] {
        let args = [Value::Int(bad)];
        let whole = run(&ws, "words", &args, Native::Off, 100_000);
        for limit in 1..=whole.steps + 1 {
            let [off, tir, typed] = [Native::Off, Native::Tir, Native::Typed]
                .map(|mode| run(&ws, "words", &args, mode, limit));
            assert_eq!(off, typed, "bad {bad}, limit {limit}");
            assert_eq!(tir, typed, "bad {bad}, limit {limit}");
            let before = counting::live();
            run(&ws, "words", &args, Native::Typed, limit);
            assert_eq!(counting::live(), before, "bad {bad}, limit {limit}");
        }
    }
}

#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
#[test]
fn a_loop_that_empties_a_list_allocates_once_for_all_passes() {
    let ws = modes::workspace(&[("t.rift", WORDS)]);
    let made = |n| {
        let run = || run(&ws, "letters", &[Value::Int(n)], Native::Typed, 1_000_000);
        run();
        counting::made_by(run).1
    };
    assert_eq!(made(100), made(10_000));
}

/// Each list that is given up is a candidate for each `[]` after it.
#[test]
fn a_function_with_many_empty_lists_compiles_in_linear_time() {
    common::assert_cpu_linear("empty lists in one function", 700, 9, |n| {
        let lists: String = (0..n)
            .map(|i| format!("var x{i}: List<I64> = []\ntotal += list_length(x{i})\n"))
            .collect();
        let source = format!(
            "module t\n\nfunction main() -> I64 {{\nvar total = 0\n{lists}return total\n}}\n"
        );
        let (ws, _) = Workspace::build(vec![("t.rift".into(), source)], 1);
        let whole = run(&ws, "main", &[], Native::Typed, 1_000_000);
        assert!(whole.result.is_ok(), "{:?}", whole.result);
    });
}

/// `RIFT_BUFFER_FUZZ=100 RIFT_BUFFER_FUZZ_FROM=1` runs that many more programs.
#[test]
#[ignore = "runs for minutes"]
fn many_loops_that_empty_a_list_give_the_results_of_bytecode() {
    let read =
        |name: &str, or: u64| std::env::var(name).map_or(or, |v| v.parse().expect("a number"));
    let from = read("RIFT_BUFFER_FUZZ_FROM", 1000);
    fuzz(from..from + read("RIFT_BUFFER_FUZZ", 40));
}

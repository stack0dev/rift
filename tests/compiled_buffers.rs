//! Loops of a compiled program that empty a list and fill it again in the same memory
//! (`src/aot_c/opt/buffers.rs`). The results must be those of the bytecode interpreter.
mod common;
#[path = "common/compiled.rs"]
mod compiled;

use compiled::{Random, agree_with_bytecode, compile, has_cc};
use std::fmt::Write as _;

/// A type of element, an expression that makes one from the integer `n`, and one that
/// makes a text from the element `x`.
const ELEMENTS: [(&str, &str, &str); 5] = [
    ("I64", "n * 3", "text_of_int(x)"),
    ("F64", "f64_of_int(n) / 4.0", "text_of_f64(x)"),
    ("Bool", "n % 3 == 0", "text_of_int(if x { 1 } else { 0 })"),
    ("Text", "\"t\" + text_of_int(n)", "x"),
    ("List<I64>", "[n, n]", "text_of_int(list_length(x))"),
];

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
    let (ty, item, shown) = ELEMENTS[r.below(ELEMENTS.len())];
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
    for f in 0..12 {
        let body = statements(&mut r, 2);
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
    let mut emptied = 0;
    for seed in seeds {
        let dir = common::TestDir::new("compiled_buffers");
        let source = program(seed);
        let c = compile(&dir, &source);
        emptied += c.matches("= rift_list_emptied(v").count();
        agree_with_bytecode(&dir, &source);
    }
    println!("{emptied} lists keep their memory");
    assert!(emptied > 0, "no loop keeps the memory of a list");
}

#[test]
fn loops_that_empty_a_list_give_the_results_of_bytecode() {
    if has_cc() {
        fuzz(1..9);
    }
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

//! The map operations of a compiled program that share the hash of one key
//! (`src/aot_c/opt/maps.rs`). The results must be those of the bytecode interpreter.
mod common;
#[path = "common/compiled.rs"]
mod compiled;

use compiled::{RIFT, Random, compile, has_cc, output};
use std::fmt::Write as _;
use std::process::Command;

/// A type of key, and the expression that makes one from the integer `n`.
const KEYS: [(&str, &str); 5] = [
    ("Text", "text_of_int(n)"),
    (
        "Text",
        "\"a longer key that is not kept in place \" + text_of_int(n)",
    ),
    ("I64", "n * 4294967296"),
    ("Bytes", "bytes_of_text(text_of_int(n))"),
    ("Bool", "n % 2 == 0"),
];

/// A few statements that read and change the maps `m`, `held`, and `rows` under the keys
/// `k0` and `k1`, which some of them change.
fn statements(r: &mut Random, depth: usize) -> String {
    let mut text = String::new();
    for _ in 0..1 + r.below(4) {
        let k = r.pick(&["k0", "k0", "k1"]);
        let c = r.below(9);
        let _ = match r.below(if depth == 0 { 9 } else { 12 }) {
            0 | 1 => writeln!(text, "m = map_set(m, {k}, map_get_or(m, {k}, {c}) + 1)"),
            2 => writeln!(text, "m = map_set(m, {k}, {c})"),
            3 => writeln!(text, "m = map_remove(m, {k})"),
            4 => writeln!(
                text,
                "rows = map_update(rows, {k}, [], fn(row: List<I64>) -> List<I64> => list_push(row, {c}))"
            ),
            5 => writeln!(text, "total += map_get_or(held, {k}, {c})"),
            6 => writeln!(text, "held = m"),
            7 => writeln!(text, "k0 = key(i + {c})"),
            8 => writeln!(text, "k1 = k0"),
            9 => {
                let (then, other) = (statements(r, depth - 1), statements(r, depth - 1));
                writeln!(text, "if map_has(m, {k}) {{\n{then}}} else {{\n{other}}}")
            }
            10 => {
                let (some, none) = (statements(r, depth - 1), statements(r, depth - 1));
                writeln!(
                    text,
                    "match map_get(m, {k}) {{\nSome(v{depth}) => {{\ntotal += v{depth}\n{some}}}\nNone => {{\n{none}}}\n}}"
                )
            }
            _ => {
                let body = statements(r, depth - 1);
                writeln!(text, "for _ in list_range(0, {}) {{\n{body}}}", r.below(4))
            }
        };
    }
    text
}

fn program(seed: u64) -> String {
    let mut r = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let (ty, key) = KEYS[r.below(KEYS.len())];
    let mut text = format!("module t\n\nfunction key(n: I64) -> {ty} => {key}\n\n");
    let mut calls = String::new();
    for f in 0..12 {
        let body = statements(&mut r, 3);
        // Up to eight keys a map has no index.
        let keys = [3, 8, 9, 60][r.below(4)];
        let _ = write!(
            text,
            "function f{f}(first: {ty}, passes: I64) -> Text {{
var m: Map<{ty}, I64> = map_empty()
var held: Map<{ty}, I64> = map_empty()
var rows: Map<{ty}, List<I64>> = map_empty()
var k1 = first
var total = 0
for i in list_range(0, passes) {{
var k0 = key((i * 7) % {keys})
{body}}}
var out = text_of_int(total)
for k in map_keys(m) {{ out = out + \" \" + text_of_int(map_get_or(m, k, -1)) }}
for v in map_values(m) {{ out = out + \",\" + text_of_int(v) }}
for v in map_values(held) {{ out = out + \";\" + text_of_int(v) }}
for k in map_keys(rows) {{
out = out + \"|\"
for x in map_get_or(rows, k, []) {{ out = out + text_of_int(x) }}
}}
return out
}}

"
        );
        for passes in [1, 100] {
            let _ = writeln!(calls, "print(f{f}(key({}), {passes}))", r.below(9));
        }
    }
    let _ = write!(
        text,
        "function main() -> Unit effects {{ io }} {{\n{calls}}}\n"
    );
    text
}

fn fuzz(seeds: std::ops::Range<u64>) {
    let (mut shared, mut own) = (0, 0);
    for seed in seeds {
        let dir = common::TestDir::new("compiled_maps");
        let source = program(seed);
        let c = compile(&dir, &source);
        shared += c.matches(", _hash_v").count();
        own += c.matches("), rift_hash_val(").count() + c.matches(", rift_hash_val(v").count();
        let bytecode = output(
            Command::new(RIFT)
                .env("RIFT_NATIVE", "off")
                .args(["run", "t.rift"])
                .current_dir(&*dir),
        );
        assert!(bytecode.status.success(), "seed {seed}\n{source}");
        let run = output(Command::new(dir.join("t")).env("ASAN_OPTIONS", "detect_leaks=0"));
        let errors = String::from_utf8_lossy(&run.stderr);
        assert!(run.status.success(), "seed {seed}: {errors}\n{source}");
        assert_eq!(
            String::from_utf8(run.stdout).unwrap(),
            String::from_utf8(bytecode.stdout).unwrap(),
            "seed {seed}\n{source}"
        );
    }
    println!("{shared} operations use a shared hash, {own} hash their key");
    assert!(
        shared > own,
        "few operations share a hash: {shared} and {own}"
    );
}

#[test]
fn map_operations_that_share_a_hash_give_the_results_of_bytecode() {
    if has_cc() {
        fuzz(1..7);
    }
}

/// `RIFT_MAP_FUZZ=100 RIFT_MAP_FUZZ_FROM=1` runs that many more programs.
#[test]
#[ignore = "runs for minutes"]
fn many_generated_map_programs_give_the_results_of_bytecode() {
    let read =
        |name: &str, or: u64| std::env::var(name).map_or(or, |v| v.parse().expect("a number"));
    let from = read("RIFT_MAP_FUZZ_FROM", 1000);
    fuzz(from..from + read("RIFT_MAP_FUZZ", 40));
}

//! The map operations of a compiled program that share the hash of one key
//! (`src/aot_c/opt/maps.rs`). The results must be those of the bytecode interpreter.
mod common;
#[path = "common/compiled.rs"]
mod compiled;

use compiled::{Random, agree_with_bytecode, compile, has_cc};
use std::fmt::Write as _;

/// A type of key, the expression that makes one from the integer `n`, and that for 7.
const KEYS: [(&str, &str, &str); 5] = [
    ("Text", "text_of_int(n)", "\"7\""),
    (
        "Text",
        "\"a longer key that is not kept in place \" + text_of_int(n)",
        "\"a longer key that is not kept in place 7\"",
    ),
    ("I64", "n * 4294967296", "30064771072"),
    ("Bytes", "bytes_of_text(text_of_int(n))", "b\"7\""),
    ("Bool", "n % 2 == 0", "false"),
];

/// A few statements that read and change the maps `m`, `held`, and `rows` under the keys
/// `k0` and `k1`, which some of them change, under those keys in a record and a list, and
/// under the constant `seven`.
fn statements(r: &mut Random, seven: &str, depth: usize) -> String {
    let mut text = String::new();
    for _ in 0..1 + r.below(4) {
        let k = r.pick(&[
            "k0",
            "k0",
            "k1",
            "pair.key",
            "pair.key",
            "pair.keys[0]",
            seven,
        ]);
        let c = r.below(9);
        let _ = match r.below(if depth == 0 { 11 } else { 14 }) {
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
            9 => writeln!(text, "pair = Pair {{ key: k1, keys: [k0] }}"),
            // The function reads and changes the map whose value is taken out.
            10 => {
                let n = r.below(1 << 30);
                writeln!(
                    text,
                    "const all{n} = rows
const at{n} = {k}
const less{n} = k1
rows = map_update(rows, at{n}, [], fn(row: List<I64>) -> List<I64> {{
const rest = map_set(map_remove(all{n}, less{n}), at{n}, row)
return list_push(row, list_length(map_get_or(all{n}, at{n}, [])) + map_size(rest))
}})"
                )
            }
            11 => {
                let (then, other) = (
                    statements(r, seven, depth - 1),
                    statements(r, seven, depth - 1),
                );
                writeln!(text, "if map_has(m, {k}) {{\n{then}}} else {{\n{other}}}")
            }
            12 => {
                let (some, none) = (
                    statements(r, seven, depth - 1),
                    statements(r, seven, depth - 1),
                );
                writeln!(
                    text,
                    "match map_get(m, {k}) {{\nSome(v{depth}) => {{\ntotal += v{depth}\n{some}}}\nNone => {{\n{none}}}\n}}"
                )
            }
            _ => {
                let body = statements(r, seven, depth - 1);
                writeln!(text, "for _ in list_range(0, {}) {{\n{body}}}", r.below(4))
            }
        };
    }
    text
}

fn program(seed: u64) -> String {
    let mut r = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let (ty, key, seven) = KEYS[r.below(KEYS.len())];
    let mut text = format!(
        "module t\n\ntype Pair = record {{\n  key: {ty}\n  keys: List<{ty}>\n}}\n
function key(n: I64) -> {ty} => {key}\n\n"
    );
    let mut calls = String::new();
    for f in 0..12 {
        let body = statements(&mut r, seven, 3);
        // Up to eight keys a map has no index.
        let keys = [3, 8, 9, 60][r.below(4)];
        let _ = write!(
            text,
            "function f{f}(first: {ty}, passes: I64) -> Text {{
var m: Map<{ty}, I64> = map_empty()
var held: Map<{ty}, I64> = map_empty()
var rows: Map<{ty}, List<I64>> = map_empty()
var k1 = first
var pair = Pair {{ key: first, keys: [key(3)] }}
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
        agree_with_bytecode(&dir, &source);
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

/// How often the C code of `run`, a function with `body`, looks for a key.
fn lookups(body: &str) -> usize {
    let dir = common::TestDir::new("compiled_lookups");
    let source = format!(
        "module t

type Row = record {{
  name: Text
  line: I64
}}

function run(first: Map<Text, I64>, other: Map<Text, I64>, by_line: Map<I64, F64>, row: Row, k: Text) -> I64 {{
  var m = first
  var lines = by_line
  var total = 0
  {body}
  return total + map_size(m) + map_size(lines)
}}

function main() -> Unit effects {{ io }} {{
  for name in [\"a\", \"b\", \"a\"] {{
    const m = map_set(map_empty<Text, I64>(), \"a\", 4)
    const lines = map_set(map_empty<I64, F64>(), 2, 0.5)
    print(text_of_int(run(m, m, lines, Row {{ name: name, line: 2 }}, name)))
  }}
}}
"
    );
    let c = compile(&dir, &source);
    agree_with_bytecode(&dir, &source);
    let start =
        c.find("bool _proved, RiftVal v0, RiftVal v1, RiftVal v2, RiftVal v3, RiftVal v4) {");
    let run = &c[start.expect("the function `run`")..];
    let run = &run[..run.find("\n}\n").expect("its end")];
    [
        "rift_map_find(",
        "rift_map_get_or(",
        "rift_map_get(",
        "rift_map_has(",
        "rift_map_set(",
        "rift_map_remove(",
    ]
    .iter()
    .map(|name| run.matches(name).count())
    .sum()
}

#[test]
fn operations_on_one_map_and_one_key_look_for_the_key_once() {
    if !has_cc() {
        return;
    }
    for (body, expected) in [
        // A key that is read from a record twice.
        (
            "lines = map_set(lines, row.line, map_get_or(lines, row.line, 0.0) + 1.0)",
            1,
        ),
        (
            "m = map_set(m, row.name, map_get_or(m, row.name, 0) + 1)",
            1,
        ),
        ("m = map_set(m, \"a\", map_get_or(m, \"a\", 0) + 1)", 1),
        // In other blocks.
        (
            "if map_has(m, k) { total += map_get_or(m, k, 0) } else { m = map_set(m, k, 1) }",
            1,
        ),
        (
            "match map_get(m, k) {\nSome(n) => { m = map_set(m, k, n + 1) }\nNone => { m = map_set(m, k, 1) }\n}",
            1,
        ),
        ("if map_has(m, k) { m = map_remove(m, k) }", 1),
        ("m = map_update(m, k, 0, fn(n: I64) -> I64 => n * 2 + 1)", 1),
        // Another map, another key, and a map with other entries.
        ("total += map_get_or(m, k, 0) + map_get_or(other, k, 0)", 2),
        ("m = map_set(m, row.name, map_get_or(m, k, 0) + 1)", 2),
        (
            "if map_has(m, k) { m = map_remove(m, row.name)\ntotal += map_get_or(m, k, 0) }",
            3,
        ),
        // Neither lookup comes before the other.
        (
            "if row.line == 2 { total += map_get_or(m, k, 0) } else { total -= map_get_or(m, k, 0) }",
            2,
        ),
    ] {
        assert_eq!(lookups(body), expected, "{body}");
    }
}

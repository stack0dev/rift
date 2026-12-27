//! Lookups that look for a key at its position in `map_keys` first (`src/tir/positions.rs`).
//! The position is only where to look first: machine code and compiled programs must give
//! the results of bytecode when keys were removed, when the map changes in the loop, and when the position is that of
//! another key.
mod common;
#[path = "common/compiled.rs"]
mod compiled;
#[path = "common/counting.rs"]
mod counting;

use common::modes::{self, Outcome};
use compiled::{Random, agree_with_bytecode, compile, has_cc};
use rift::store::Workspace;
use rift::vm::Native;
use std::fmt::Write as _;

fn run(ws: &Workspace, mode: Native, limit: u64) -> Outcome {
    let entry = ws.lookup("t", "main").expect("the program has an entry");
    modes::run_entry(ws, entry, Vec::new(), mode, Some(limit)).0
}

/// A type of key, and an expression that makes one from the integer `n`.
const KEYS: [(&str, &str); 4] = [
    ("I64", "n"),
    ("Text", "\"key \" + text_of_int(n)"),
    ("Bytes", "bytes_of_text(\"k\" + text_of_int(n))"),
    ("Bool", "n % 2 == 0"),
];

/// Loops over the keys of `m`, whose bodies read and change `m` and `other`.
fn loops(r: &mut Random) -> String {
    let mut text = String::new();
    for _ in 0..4 {
        let listed = r.pick(&["m", "m", "other"]);
        let mut body = String::new();
        for _ in 0..1 + r.below(4) {
            let map = r.pick(&["m", "m", "other"]);
            let c = r.below(30);
            let _ = match r.below(9) {
                0 | 1 => writeln!(body, "total += map_get_or({map}, k, {c})"),
                2 => writeln!(
                    body,
                    "{map} = map_set({map}, k, map_get_or({map}, k, 0) + {c})"
                ),
                3 => writeln!(body, "{map} = map_remove({map}, key({c}))"),
                4 => writeln!(body, "{map} = map_set({map}, key({c}), total)"),
                5 => writeln!(
                    body,
                    "if map_get_or({map}, k, 0) % 3 == 0 {{ {map} = map_remove({map}, k) }}"
                ),
                6 => writeln!(
                    body,
                    "match map_get({map}, k) {{\nSome(v) => total += v\nNone => total += {c}\n}}"
                ),
                7 => writeln!(
                    body,
                    "rows = map_update(rows, k, [], fn(old: List<I64>) -> List<I64> => list_push(old, {c}))\ntotal += list_length(map_get_or(rows, k, []))"
                ),
                _ => writeln!(body, "held = {map}"),
            };
        }
        let _ = write!(
            text,
            "for k in map_keys({listed}) {{\n{body}}}\nfor k in map_keys(rows) {{ total += list_length(map_get_or(rows, k, [])) }}\ntotal = total % 1000003 + map_size(held)\n"
        );
    }
    text
}

fn program(seed: u64) -> String {
    let mut r = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let (ty, key) = KEYS[r.below(KEYS.len())];
    let size = [3, 8, 9, 40][r.below(4)];
    let body = loops(&mut r);
    format!(
        "module t

function key(n: I64) -> {ty} => {key}

function main() -> Unit effects {{ io }} {{
var m: Map<{ty}, I64> = map_empty()
var other: Map<{ty}, I64> = map_empty()
var rows: Map<{ty}, List<I64>> = map_empty()
var total = 0
for i in list_range(0, {size}) {{
m = map_set(m, key(i), i)
other = map_set(other, key({size} - i), i * 2)
}}
var held = m
{body}
for k in map_keys(m) {{ total += map_get_or(m, k, 0) }}
print(text_of_int(total))
}}
"
    )
}

#[test]
fn loops_over_the_keys_of_changing_maps_agree_with_bytecode() {
    for seed in 1..400 {
        let source = program(seed);
        let ws = modes::workspace(&[("t.rift", &source)]);
        let whole = run(&ws, Native::Off, 1_000_000);
        assert!(whole.result.is_ok(), "{:?}\n{source}", whole.result);
        assert_eq!(run(&ws, Native::Typed, 1_000_000), whole, "{source}");
        let before = counting::live();
        for limit in [whole.steps / 3, whole.steps / 2, whole.steps - 1] {
            assert_eq!(
                run(&ws, Native::Typed, limit),
                run(&ws, Native::Off, limit),
                "limit {limit}\n{source}"
            );
        }
        assert_eq!(counting::live(), before, "{source}");
    }
}

#[test]
fn compiled_loops_over_the_keys_of_changing_maps_agree_with_bytecode() {
    if !has_cc() {
        return;
    }
    let mut lookups = 0;
    for seed in 1..13 {
        let dir = common::TestDir::new("key_positions");
        let source = program(seed);
        let c = compile(&dir, &source);
        for lookup in [", rift_map_find_near(v", ", rift_map_seek_near(v"] {
            lookups += c.matches(lookup).count();
        }
        agree_with_bytecode(&dir, &source);
    }
    assert!(lookups > 0, "no lookup takes a position");
}

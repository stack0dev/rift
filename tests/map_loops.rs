//! Loops over `map_keys` and `map_values`, which machine code runs over the entries of the
//! map with no list (`src/tir/listed.rs`). These tests compare the `off`, `tir`, and
//! `typed` modes, at every step limit, on keys and values of each type, on maps with
//! removed keys, on loops that keep what they read, leave early, or write the map, and on
//! generated programs, and count allocations.

mod common;
#[path = "common/compiled.rs"]
mod compiled;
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

/// The types of keys and values, and an expression of each for a number `n`.
const KEYS: [(&str, &str); 4] = [
    ("Text", "\"key \" + text_of_int(n)"),
    ("I64", "n * 7 - 3"),
    ("U8", "u8_wrap(n)"),
    ("Bytes", "bytes_of_text(text_of_int(n))"),
];
const VALUES: [(&str, &str); 10] = [
    ("I64", "n"),
    ("U32", "u32_wrap(n * 90000000)"),
    ("Unit", "()"),
    ("F64", "f64_of_int(n) / 4.0"),
    ("Bool", "n % 3 == 0"),
    ("Text", "\"value \" + text_of_int(n)"),
    ("Row", "Row { n: n, name: text_of_int(n) }"),
    ("List<I64>", "[n, n + 1]"),
    (
        "Option<Text>",
        "if n % 2 == 0 { None } else { Some(text_of_int(n)) }",
    ),
    (
        "Map<I64, Text>",
        "map_set(map_empty<I64, Text>(), n, \"inner\")",
    ),
];

const LOOPS: &str = "
function show(ks: List<KEY>, vs: List<VALUE>) -> Unit effects { io } {
  print(text_of_int(list_length(ks)) + \" \" + text_of_int(list_length(vs)))
}

function kept_keys(m: Map<KEY, VALUE>) -> List<KEY> {
  var out: List<KEY> = []
  for k in map_keys(m) { out = list_push(out, k) }
  return out
}

function kept_values(m: Map<KEY, VALUE>) -> List<VALUE> {
  var out: List<VALUE> = []
  for v in map_values(m) { out = list_push(out, v) }
  return out
}

function equal_keys(m: Map<KEY, VALUE>, wanted: KEY) -> I64 {
  var n = 0
  for k in map_keys(m) {
    if k == wanted { continue }
    n = n + 1
    if n == 5 { break }
  }
  return n
}

function first_value(m: Map<KEY, VALUE>, wanted: VALUE) -> Option<VALUE> {
  for v in map_values(m) { if v != wanted { return Some(v) } }
  return None
}

function copied(m: Map<KEY, VALUE>, default: VALUE) -> Map<KEY, VALUE> {
  var out: Map<KEY, VALUE> = map_empty()
  for k in map_keys(m) { out = map_set(out, k, map_get_or(m, k, default)) }
  return out
}

function found(m: Map<KEY, VALUE>, default: VALUE, wanted: VALUE) -> I64 {
  var n = 0
  for k in map_keys(m) { if map_get_or(m, k, default) == wanted { n = n + 1 } }
  return n
}

function emptied(first: Map<KEY, VALUE>) -> Map<KEY, VALUE> {
  var m = first
  for k in map_keys(m) { m = map_remove(m, k) }
  return m
}

function pairs(m: Map<KEY, VALUE>) -> I64 {
  var n = 0
  for a in map_keys(m) { for b in map_keys(m) { if a == b { n = n + 1 } } }
  return n
}
";

fn program(key: (&str, &str), value: (&str, &str), size: usize, removed: &str) -> String {
    let loops = LOOPS.replace("KEY", key.0).replace("VALUE", value.0);
    format!(
        "module t

type Row = record {{ n: I64, name: Text }}

function key(n: I64) -> {} {{ return {} }}
function value(n: I64) -> {} {{ return {} }}
{loops}
function main() -> Unit effects {{ io }} {{
  var m: Map<{}, {}> = map_empty()
  for i in list_range(0, {size}) {{ m = map_set(m, key(i), value(i)) }}
  {removed}
  const ks = kept_keys(m)
  const vs = kept_values(m)
  show(ks, vs)
  print(if ks == map_keys(m) && vs == map_values(m) {{ \"same\" }} else {{ \"other\" }})
  print(text_of_int(equal_keys(m, key(2))) + \" \" + text_of_int(pairs(m)))
  match first_value(m, value(0)) {{
    Some(v) => print(if v == value(1) {{ \"second\" }} else {{ \"later\" }})
    None => print(\"none\")
  }}
  print(if copied(m, value(-1)) == m {{ \"equal\" }} else {{ \"not equal\" }})
  print(text_of_int(found(m, value(-1), value(1))))
  print(text_of_int(map_size(emptied(m))) + \" \" + text_of_int(map_size(m)))
}}
",
        key.0, key.1, value.0, value.1, key.0, value.0
    )
}

#[test]
fn a_loop_over_keys_and_values_of_each_type_agrees_with_bytecode() {
    for key in KEYS {
        for value in VALUES {
            for (size, removed) in [
                (0, ""),
                (1, ""),
                (7, ""),
                (30, ""),
                (7, "m = map_remove(m, key(0))"),
                (
                    30,
                    "for i in list_range(3, 9) { m = map_remove(m, key(i)) }",
                ),
                (4, "for i in list_range(0, 4) { m = map_remove(m, key(i)) }"),
            ] {
                let src = program(key, value, size, removed);
                let done = agree(&src, 0);
                assert!(done.output.contains("same\n"), "{}\n{src}", done.output);
                assert!(done.output.contains("\nequal\n"), "{}\n{src}", done.output);
            }
        }
    }
}

/// Compares the compiled program with bytecode, where there is a C compiler.
fn agree_compiled(name: &str, src: &str) {
    if compiled::has_cc() {
        let dir = common::TestDir::new(name);
        compiled::compile(&dir, src);
        compiled::agree_with_bytecode(&dir, src);
    }
}

#[test]
fn compiled_loops_over_keys_and_values_of_each_type_agree_with_bytecode() {
    std::thread::scope(|s| {
        for (k, key) in KEYS.into_iter().enumerate() {
            s.spawn(move || {
                for (v, value) in VALUES.into_iter().enumerate() {
                    let removed = ["", "m = map_remove(m, key(3))"][(k + v) % 2];
                    let src = program(key, value, 12, removed);
                    agree_compiled(&format!("map_loops_{k}_{v}"), &src);
                }
            });
        }
    });
}

#[test]
fn a_loop_over_a_map_stops_at_every_step_limit_as_bytecode_does() {
    for (key, value) in [(0, 0), (1, 3), (0, 4), (3, 6)] {
        for removed in ["", "m = map_remove(m, key(1))"] {
            agree(&program(KEYS[key], VALUES[value], 4, removed), 330);
        }
    }
}

#[test]
fn a_loop_that_writes_its_map_reads_the_keys_the_map_had() {
    let writes = [
        "m = map_set(m, k, 0)",
        "m = map_set(m, k + \"!\", 1)",
        "m = map_remove(m, k)",
        "m = map_update(m, k, 0, fn(x: I64) -> I64 { return x + 1 })",
        "m = grown(m, k)",
        "m = map_empty()",
        "s = State { ..s, m: map_set(s.m, k + \"?\", 2) }",
        "s = step(s, k)",
        "s = step(s, k)\n    m = s.m",
        "held = list_push(held, m)",
    ];
    for listed in ["m", "s.m", "held[0]", "made(3)"] {
        for list in ["map_keys", "map_values"] {
            for write in writes {
                let write = match list {
                    "map_keys" => write.to_string(),
                    _ => write
                        .replace("k", "text_of_int(k)")
                        .replace("text_of_int(k)eys", "keys"),
                };
                let src = format!(
                    "module t

type State = record {{ m: Map<Text, I64>, n: I64 }}

function grown(m: Map<Text, I64>, k: Text) -> Map<Text, I64> {{
  return map_set(map_remove(m, k), k + \"-\", 5)
}}

function step(s: State, k: Text) -> State {{
  return State {{ ..s, m: map_set(s.m, k + \"+\", s.n), n: s.n + 1 }}
}}

function made(n: I64) -> Map<Text, I64> {{
  var m: Map<Text, I64> = map_empty()
  for i in list_range(0, n) {{ m = map_set(m, text_of_int(i), i * i) }}
  return m
}}

function show(m: Map<Text, I64>) -> Text {{
  var line = \"\"
  for k in map_keys(m) {{ line = line + k + \"=\" + text_of_int(map_get_or(m, k, -1)) + \" \" }}
  return line
}}

function main() -> Unit effects {{ io }} {{
  var m = made(4)
  var s = State {{ m: made(3), n: 9 }}
  var held = [made(2), m]
  var passes = 0
  for k in {list}({listed}) {{
    passes = passes + 1
    {write}
  }}
  print(text_of_int(passes) + \" \" + show(m) + \"/ \" + show(s.m) + \"/ \" + text_of_int(list_length(held)))
}}
"
                );
                agree(&src, 60);
            }
        }
    }
}

/// How many allocations `t.main` makes in machine code.
fn made(src: &str) -> u64 {
    let ws = checked(src);
    let entry = ws.lookup("t", "main").unwrap();
    let run = || run_entry(&ws, entry, Vec::new(), Native::Typed, None);
    run();
    counting::made_by(run).1
}

#[test]
fn a_loop_over_the_entries_of_a_map_allocates_nothing_for_each_pass() {
    if !cfg!(all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    )) {
        return;
    }
    for (value, body) in [
        (
            "i",
            "for k in map_keys(m) { total = total + text_length(k) }",
        ),
        (
            "i",
            "for k in map_keys(m) { total = total + map_get_or(m, k, 0) }",
        ),
        ("i", "for v in map_values(m) { total = total + v }"),
        (
            "text_of_int(i)",
            "for v in map_values(m) { total = total + text_length(v) }",
        ),
        ("[i]", "for v in map_values(m) { total = total + v[0] }"),
    ] {
        let kind = match value {
            "i" => "I64",
            "[i]" => "List<I64>",
            _ => "Text",
        };
        let program = |passes: usize| {
            format!(
                "module t

function main() -> Unit effects {{ io }} {{
  var m: Map<Text, {kind}> = map_empty()
  for i in list_range(0, 100) {{ m = map_set(m, \"key \" + text_of_int(i), {value}) }}
  var total = 0
  for _ in list_range(0, {passes}) {{ {body} }}
  print(text_of_int(total))
}}
"
            )
        };
        assert_eq!(made(&program(10)), made(&program(50)), "{body}");
    }
}

/// A statement of a loop body, which can read `k`, a key of `Text`, or `v`, its value.
fn statement(rng: &mut Rng, element: &str, depth: usize) -> String {
    let read = match element {
        "k" => [
            "text_length(k)",
            "map_get_or(m, k, 1)",
            "map_get_or(other, k, 2)",
        ],
        _ => ["v", "v * 2 % 1000", "map_get_or(m, text_of_int(v), 3)"],
    }[rng.below(3) as usize];
    let text = if element == "k" {
        "k"
    } else {
        "text_of_int(v)"
    };
    match rng.below(if depth == 0 { 9 } else { 11 }) {
        0..=2 => format!("total = (total + {read}) % 1000003"),
        3 => format!("kept = list_push(kept, {text})"),
        4 => format!("other = map_set(other, {text}, {read})"),
        5 => format!("m = map_set(m, {text}, total)"),
        6 => format!("if total % 3 == 0 {{ m = map_remove(m, {text}) }}"),
        7 => format!("if total % 7 == {} {{ break }}", rng.below(7)),
        8 => format!("if {read} % 4 == 1 {{ continue }}"),
        9 => format!(
            "if total % 2 == 0 {{ {} }} else {{ {} }}",
            statement(rng, element, depth - 1),
            statement(rng, element, depth - 1)
        ),
        _ => format!("for w in map_values(other) {{ total = (total + w * {read}) % 1000003 }}"),
    }
}

#[test]
fn generated_loops_over_maps_agree_with_bytecode_and_leak_nothing() {
    let mut rng = Rng(0x6d61_705f_6c6f_6f70);
    for n in 0..600 {
        let mut body = String::new();
        for _ in 0..1 + rng.below(3) {
            let element = ["k", "v"][rng.below(2) as usize];
            let list = if element == "k" {
                "map_keys"
            } else {
                "map_values"
            };
            let map = ["m", "m", "other", "first"][rng.below(4) as usize];
            let _ = writeln!(body, "  for {element} in {list}({map}) {{");
            for _ in 0..1 + rng.below(4) {
                let _ = writeln!(body, "    {}", statement(&mut rng, element, 2));
            }
            body.push_str("  }\n");
        }
        let gap = if rng.below(3) == 0 {
            "m = map_remove(m, \"2\")"
        } else {
            ""
        };
        let src = format!(
            "module t

function run(first: Map<Text, I64>) -> Text {{
  var m = first
  {gap}
  var other = map_set(map_empty<Text, I64>(), \"0\", 5)
  var kept: List<Text> = []
  var total = 0
{body}  return text_of_int(total) + text_join(kept, \",\") + text_join(list_map(map_values(m), fn(v: I64) -> Text {{ return text_of_int(v) }}), \" \") + text_join(map_keys(other), \";\")
}}

function main() -> Unit effects {{ io }} {{
  var m: Map<Text, I64> = map_empty()
  for i in list_range(0, {}) {{ m = map_set(m, text_of_int(i), i * 3) }}
  print(run(m))
  print(text_of_int(map_size(m)))
}}
",
            rng.below(14)
        );
        let ws = checked(&src);
        agree_at(&ws, None, &src);
        if n % 20 == 0 {
            agree_compiled("map_loops_generated", &src);
        }
        if n % 6 == 0 {
            let steps = 1 + rng.below(300);
            agree_at(&ws, Some(steps), &src);
        }
    }
}

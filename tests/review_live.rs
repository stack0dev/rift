//! Independent checks of moves, control flow, and reused names.

mod common;

use common::*;
use rift::compile::{Chunk, Op};
use rift::host::LiveHost;
use rift::value::Value;
use rift::vm::{self, Limits};
use std::collections::{BTreeSet, VecDeque};

// Follow both edges of each branch. A Store ends the effect of a Take.
// This checks bytecode control flow without using the liveness pass.
fn check_moves(chunk: &Chunk, src: &str) {
    let mut states: Vec<Option<BTreeSet<u32>>> = vec![None; chunk.code.len()];
    states[0] = Some(BTreeSet::new());
    let mut pending = VecDeque::from([0]);
    while let Some(pc) = pending.pop_front() {
        let mut empty = states[pc].clone().unwrap();
        match chunk.code[pc] {
            Op::Load(slot) | Op::Take(slot) => {
                assert!(
                    !empty.contains(&slot),
                    "read after Take: pc={pc}, slot={slot}, span={:?}\n{src}",
                    chunk.spans[pc]
                );
                if matches!(chunk.code[pc], Op::Take(_)) {
                    empty.insert(slot);
                }
            }
            Op::Store(slot) => {
                empty.remove(&slot);
            }
            _ => {}
        }
        let successors = match chunk.code[pc] {
            Op::Return | Op::Trap(_) => vec![],
            Op::Jump(to) => vec![to as usize],
            Op::JumpIfFalse(to) | Op::JumpIfTrue(to) => vec![pc + 1, to as usize],
            _ => vec![pc + 1],
        };
        for next in successors {
            assert!(next < states.len());
            let changed = match &mut states[next] {
                None => {
                    states[next] = Some(empty.clone());
                    true
                }
                Some(old) => {
                    let before = old.len();
                    old.extend(empty.iter().copied());
                    old.len() != before
                }
            };
            if changed {
                pending.push_back(next);
            }
        }
    }
}

fn run(src: &str, functions: &[&str]) -> Value {
    let ws = build(&[("t.rift", src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}\n{src}");
    for name in functions.iter().copied().chain(["main"]) {
        check_moves(&ws.chunk(ws.lookup("t", name).unwrap()).unwrap(), src);
    }
    let mut host = LiveHost::new(Vec::new(), false);
    vm::run(
        &ws,
        ws.lookup("t", "main").unwrap(),
        Vec::new(),
        &mut host,
        Limits::default(),
    )
    .unwrap()
}

fn main_body(body: &str) -> String {
    format!("module t\nfunction main() -> I64 {{\n{body}\n}}\n")
}

#[test]
fn nested_loop_exits_and_match_arms_keep_outer_values() {
    for outer in ["while i < 3", "for unused in [0, 0, 0]"] {
        for inner in ["while j < 3", "for ignored in [0, 0, 0]"] {
            let src = main_body(&format!(
                r#"const items = [7]
var total = 0
var i = 0
{outer} {{
  i = i + 1
  var j = 0
  match Some(items) {{
    Some(xs) => {{
      {inner} {{
        j = j + 1
        total = total + xs[0] + items[0]
        if j == 1 {{ continue }}
        break
      }}
      total = total + xs[0]
    }}
    None => {{ continue }}
  }}
  if i == 1 {{ continue }}
  if i == 3 {{ break }}
  total = total + items[0]
}}
return total + items[0]"#
            ));
            assert_eq!(run(&src, &[]), Value::Int(119));
        }
    }
}

#[test]
fn sequential_scopes_reuse_loop_and_match_names() {
    let src = main_body(
        r#"var total = 0
for pass in [0, 1] {
  if pass == 0 {
    const x = [2]
    total = total + x[0]
  } else {
    const x = [3]
    total = total + x[0]
  }
  for x in [[4], [5]] {
    total = total + x[0]
    if x[0] == 4 { continue }
    break
  }
  match Some([6]) {
    Some(x) => {
      for n in [0, 1] {
        total = total + x[0]
        if n == 0 { continue }
        break
      }
    }
    None => {}
  }
  const x = [7]
  total = total + x[0]
}
const x = [8]
return total + x[0]"#,
    );
    assert_eq!(run(&src, &[]), Value::Int(69));
}

#[test]
fn else_if_and_short_circuit_paths_keep_values() {
    for flag in ["true", "false"] {
        let src = main_body(&format!(
            r#"const items = [5]
var total = 0
if {flag} && items[0] == 5 {{
  total = items[0]
}} else if !{flag} || items[0] == 9 {{
  total = items[0]
}} else {{
  total = items[0]
}}
const a = false && items[0] == 5
const b = true || items[0] == 5
if a || b {{ total = total + items[0] }}
return total + items[0]"#
        ));
        assert_eq!(run(&src, &[]), Value::Int(15));
    }
}

#[test]
fn expression_order_records_nominals_variants_and_maps() {
    let src = r#"module t
type Box = nominal List<I64>
type Pair = record { first: List<I64>, second: List<I64> }
type Both = union { Empty, Full(List<I64>, List<I64>) }
function pick(a: List<I64>, b: List<I64>) -> I64 {
  return a[b[0]]
}
function main() -> I64 {
  var items = [0, 4]
  const pair = Pair { second: items, first: list_set<I64>(items, 0, items[1]) }
  const boxed = Box(items)
  const both = Both.Full(items, items)
  const nested = [items, items]
  const p = pick(items, items)
  const n = nested[nested[0][0]][items[0]]
  var m = map_empty<I64, List<I64>>()
  m = map_set<I64, List<I64>>(m, map_size<I64, List<I64>>(m), items)
  items = list_set<I64>(items, items[0], list_length<I64>(items))
  match both {
    Both.Full(a, b) => {
      match map_get<I64, List<I64>>(m, 0) {
        Some(value) => return pair.first[0] + pair.second[1] + boxed.value[1] + a[1] + b[1] + value[1] + items[0] + p + n
        None => return -1
      }
    }
    Both.Empty => return -2
  }
}
"#;
    assert_eq!(run(src, &["pick"]), Value::Int(26));
}

#[test]
fn contracts_keep_parameters_on_each_return_path() {
    let src = r#"module t
function f(items: List<I64>, early: Bool) -> List<I64>
requires list_length<I64>(items) == 1
requires items[0] == 7
ensures result[0] == items[0]
ensures list_length<I64>(result) == list_length<I64>(items)
{
  if early { return items }
  for n in [0, 1] {
    match Some(items) {
      Some(xs) => {
        if n == 1 { return xs }
        const _ = items[0]
        continue
      }
      None => { break }
    }
  }
  return items
}
function unit(items: List<I64>) -> Unit
requires items[0] == 7
ensures items[0] == 7
{
  const _ = items[0]
}
function main() -> I64 {
  const items = [7]
  unit(items)
  return f(items, true)[0] + f(items, false)[0] + items[0]
}
"#;
    assert_eq!(run(src, &["f", "unit"]), Value::Int(21));
}

#[test]
fn for_hidden_list_keeps_its_value_when_source_changes() {
    let src = main_body(
        r#"var items = [[1], [2], [3]]
var total = 0
for x in items {
  items = [[9]]
  total = total + x[0]
  if x[0] == 1 { continue }
  if x[0] == 3 { break }
}
return total + items[0][0]"#,
    );
    assert_eq!(run(&src, &[]), Value::Int(15));
}

#[test]
fn nested_loops_with_distinct_live_names_compile_quickly() {
    let depth = 48;
    let mut body = String::new();
    for n in 0..depth {
        body.push_str(&format!("const x{n} = [{n}]\n"));
    }
    for n in 0..depth {
        body.push_str(&format!("for i{n} in x{n} {{\n"));
    }
    body.push_str("const _ = x0[0]\n");
    for n in (0..depth).rev() {
        body.push_str(&format!("const _ = x{n}[0]\n}}\n"));
    }
    body.push_str("return x0[0]");
    let src = main_body(&body);
    assert_eq!(run(&src, &[]), Value::Int(0));
    let visits = statements_visited(&build(&[("t.rift", &src)]), "t", "main");
    eprintln!("{visits} statements visited");
    // The analysis visits the 145 statements 4,850 times: each loop takes a few passes,
    // and each pass visits the loops inside it. Loops that settled from scratch inside
    // every pass of the loop around them would take a number of passes exponential in
    // the depth.
    assert!(visits < 20_000, "{visits} statements visited");
}

#[test]
fn generated_control_flow_has_no_read_after_take() {
    fn next(seed: &mut u64) -> usize {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (*seed >> 32) as usize
    }

    fn statements(seed: &mut u64, depth: usize, in_loop: bool) -> String {
        let mut text = String::new();
        for _ in 0..3 {
            let x = ["x", "y", "z"][next(seed) % 3];
            let y = ["x", "y", "z"][next(seed) % 3];
            let choice = next(seed) % if depth == 0 { 5 } else { 9 };
            match choice {
                0 => text.push_str(&format!("const _ = {x}[0]\n")),
                1 => text.push_str(&format!("{x} = [1]\n")),
                2 => text.push_str(&format!("{x} = {y}\n")),
                3 => text.push_str(&format!("{x} = list_set<I64>({x}, 0, {y}[0])\n")),
                4 => {
                    let exit = if in_loop {
                        ["break", "continue", "return x[0] + y[0] + z[0]"][next(seed) % 3]
                    } else {
                        "return x[0] + y[0] + z[0]"
                    };
                    text.push_str(&format!("if {x}[0] == 0 {{ {exit} }}\n"));
                }
                5 => {
                    let body = statements(seed, depth - 1, true);
                    text.push_str(&format!("for item{depth} in [0, 1] {{\n{body}}}\n"));
                }
                6 => {
                    let body = statements(seed, depth - 1, true);
                    text.push_str(&format!("while fuel > 0 {{\nfuel = fuel - 1\n{body}}}\n"));
                }
                7 => {
                    let yes = statements(seed, depth - 1, in_loop);
                    let no = statements(seed, depth - 1, in_loop);
                    text.push_str(&format!(
                        "if {x}[0] == 0 {{\n{yes}}} else if {y}[0] == 1 {{\n{no}}} else {{\nconst _ = {x}[0]\n}}\n"
                    ));
                }
                _ => {
                    let body = statements(seed, depth - 1, in_loop);
                    text.push_str(&format!(
                        "match Some({x}) {{\nSome(bound{depth}) => {{\nconst _ = bound{depth}[0]\n{body}}}\nNone => {{ {y} = [0] }}\n}}\n"
                    ));
                }
            }
        }
        text
    }

    for case in 0..256 {
        let body = statements(&mut (case + 1), 3, false);
        let src = main_body(&format!(
            "var x = [0]\nvar y = [1]\nvar z = [2]\nvar fuel = 3\n{body}\nreturn x[0] + y[0] + z[0]"
        ));
        run(&src, &[]);
    }
}

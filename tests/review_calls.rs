//! Calls in the interpreter: depth, call stacks in errors, function values, and step limits.

mod common;

use common::*;
use rift::compile::Op;
use rift::host::LiveHost;
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Limits, Trap};

fn entry(ws: &Workspace) -> u32 {
    ws.lookup("t", "main").expect("test programs define t.main")
}

fn program(body: &str) -> String {
    format!("module t\n\n{body}")
}

/// Checks `src` (module `t`), runs `t.main`, and returns the workspace, the output, and the result.
fn run_with(src: &str, limits: Limits) -> (Workspace, String, Result<Value, Trap>) {
    let ws = build(&[("t.rift", src)]);
    let found: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(found.is_empty(), "the program has errors: {found:#?}");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let result = vm::run(&ws, entry(&ws), Vec::new(), &mut host, limits);
    (ws, String::from_utf8(out).unwrap(), result)
}

fn output(src: &str) -> String {
    let (_, out, result) = run_with(src, Limits::default());
    if let Err(t) = result {
        panic!("trap: {}\noutput so far:\n{out}", t.message);
    }
    out
}

fn trap_of(src: &str, limits: Limits) -> (Workspace, Trap) {
    let (ws, _, result) = run_with(src, limits);
    match result {
        Err(t) => (ws, t),
        Ok(v) => panic!("expected a trap, got {v:?}"),
    }
}

/// The message and call stack of a trap as function names, lines, and columns,
/// innermost frame first.
fn stack_of(src: &str) -> (String, Vec<(String, u32, u32)>) {
    let (ws, trap) = trap_of(src, Limits::default());
    let frames = trap
        .frames
        .iter()
        .map(|(id, span)| {
            let at = ws
                .locate_span(*id, *span)
                .expect("a frame is inside a definition");
            (ws.qualified_name(*id), at.line, at.col)
        })
        .collect();
    (trap.message, frames)
}

fn steps(n: u64) -> Limits {
    Limits {
        max_steps: Some(n),
        ..Limits::default()
    }
}

fn frames(items: &[(&str, u32, u32)]) -> Vec<(String, u32, u32)> {
    items
        .iter()
        .map(|(name, line, col)| (name.to_string(), *line, *col))
        .collect()
}

const DEPTH: &str = "function depth(n: I64) -> I64
{
  if n == 0 {
    return 0
  }
  return 1 + depth(n - 1)
}

function main() -> Unit
effects { io }
{
  print(text_of_int(depth(DEPTH_ARG)))
}
";

#[test]
fn a_recursion_99000_deep_returns_the_right_value() {
    let src = program(&DEPTH.replace("DEPTH_ARG", "99000"));
    assert_eq!(output(&src), "99000\n");
}

#[test]
fn a_recursion_200000_deep_stops_with_a_short_trace() {
    let src = program(&DEPTH.replace("DEPTH_ARG", "200000"));
    let (ws, trap) = trap_of(&src, Limits::default());
    assert_eq!(
        trap.message,
        "stack overflow: more than 100000 nested calls"
    );
    assert_eq!(trap.frames.len(), 40);
    assert_eq!(trap.frames.len() + trap.omitted, vm::MAX_FRAMES);
    assert_eq!(ws.qualified_name(trap.frames[0].0), "t.depth");
    assert_eq!(ws.qualified_name(trap.frames[39].0), "t.main");
}

#[test]
fn an_error_three_calls_deep_reports_three_frames() {
    let src = program(
        "function c(x: I64) -> I64
{
  return 1 / x
}

function b(x: I64) -> I64
{
  return c(x) + 1
}

function a(x: I64) -> I64
{
  return b(x) + 2
}

function main() -> Unit
{
  const _ = a(0)
}
",
    );
    let (message, found) = stack_of(&src);
    assert_eq!(message, "division by zero");
    assert_eq!(
        found,
        frames(&[
            ("t.c", 5, 10),
            ("t.b", 10, 10),
            ("t.a", 15, 10),
            ("t.main", 20, 13),
        ])
    );
}

#[test]
fn an_error_in_a_function_value_reports_its_frames() {
    let src = program(
        "function apply(f: fn(I64) -> I64, x: I64) -> I64
{
  return f(x)
}

function main() -> Unit
{
  const half = fn(x: I64) -> I64 {
    return 1 / x
  }
  const _ = apply(half, 0)
}
",
    );
    let (message, found) = stack_of(&src);
    assert_eq!(message, "division by zero");
    assert_eq!(
        found,
        frames(&[("t.main", 11, 12), ("t.apply", 5, 10), ("t.main", 13, 13),])
    );
}

#[test]
fn an_error_in_a_function_value_inside_another_reports_its_frames() {
    let src = program(
        "function main() -> Unit
{
  const outer = fn(x: I64) -> I64 {
    const inner = fn(y: I64) -> I64 {
      return 1 / y
    }
    return inner(x)
  }
  const _ = outer(0)
}
",
    );
    let (message, found) = stack_of(&src);
    assert_eq!(message, "division by zero");
    assert_eq!(
        found,
        frames(&[("t.main", 7, 14), ("t.main", 9, 12), ("t.main", 11, 13),])
    );
}

#[test]
fn two_functions_that_call_each_other_return_the_right_value() {
    let src = program(
        "function is_even(n: I64) -> Bool
{
  if n == 0 {
    return true
  }
  return is_odd(n - 1)
}

function is_odd(n: I64) -> Bool
{
  if n == 0 {
    return false
  }
  return is_even(n - 1)
}

function show(b: Bool) -> Text
{
  if b {
    return \"true\"
  }
  return \"false\"
}

function main() -> Unit
effects { io }
{
  print(show(is_even(50000)))
  print(show(is_odd(49999)))
  print(show(is_odd(50000)))
}
",
    );
    assert_eq!(output(&src), "true\ntrue\nfalse\n");
}

#[test]
fn a_function_value_given_to_list_map_runs_100000_times() {
    let src = program(
        "function main() -> Unit
effects { io }
{
  const base = 3
  const out = list_map<I64, I64>(list_range(0, 100000), fn(x: I64) -> I64 {
    return x + base
  })
  const sum = list_fold<I64, I64>(out, 0, fn(a: I64, x: I64) -> I64 {
    return a + x
  })
  print(text_of_int(sum))
}
",
    );
    // The numbers 0 to 99999 add to 4999950000, and each of the 100000 elements gains 3.
    assert_eq!(output(&src), "5000250000\n");
}

#[test]
fn a_function_with_requires_and_ensures_runs_in_a_loop() {
    let src = program(
        "function step(n: I64) -> I64
requires n >= 0
ensures result == n + 1
{
  return n + 1
}

function main() -> Unit
effects { io }
{
  var i = 0
  while i < 50000 {
    i = step(i)
  }
  print(text_of_int(i))
}
",
    );
    assert_eq!(output(&src), "50000\n");
}

#[test]
fn a_loop_that_never_ends_stops_at_a_small_step_limit() {
    let src = program("function main() -> Unit\n{\n  while true {\n  }\n}\n");
    let (_, trap) = trap_of(&src, steps(1000));
    assert!(
        trap.message.starts_with("the program ran more than"),
        "{}",
        trap.message
    );
}

#[test]
fn a_function_that_calls_itself_without_end_stops_at_a_small_step_limit() {
    let src = program(
        "function down(n: I64) -> I64
{
  return down(n + 1)
}

function main() -> Unit
{
  const _ = down(0)
}
",
    );
    let (_, trap) = trap_of(&src, steps(1000));
    // The step limit stops this program before the limit on nested calls.
    assert_eq!(trap.message, "the program ran more than 1000 steps");
}

#[test]
fn a_function_value_that_calls_itself_without_end_stops_at_a_small_step_limit() {
    let src = program(
        "function run_it(f: fn(I64) -> I64) -> I64
{
  return f(0)
}

function loops(n: I64) -> I64
{
  return run_it(fn(x: I64) -> I64 {
    return loops(x + 1)
  })
}

function main() -> Unit
{
  const _ = loops(0)
}
",
    );
    let (_, trap) = trap_of(&src, steps(1000));
    assert_eq!(trap.message, "the program ran more than 1000 steps");
}

#[test]
fn a_function_value_called_in_a_loop_stops_at_a_small_step_limit() {
    let src = program(
        "function main() -> Unit
{
  const same = fn(x: I64) -> I64 {
    return x
  }
  while true {
    const _ = same(1)
  }
}
",
    );
    let (_, trap) = trap_of(&src, steps(1000));
    assert_eq!(trap.message, "the program ran more than 1000 steps");
}

#[test]
fn a_loop_that_calls_a_prelude_function_stops_at_a_small_step_limit() {
    let src = program(
        "function main() -> Unit
{
  var items: List<I64> = [1]
  while true {
    items = list_reverse<I64>(items)
  }
}
",
    );
    let (_, trap) = trap_of(&src, steps(1000));
    assert_eq!(trap.message, "the program ran more than 1000 steps");
}

#[test]
fn a_prelude_function_given_a_function_that_loops_stops_at_a_small_step_limit() {
    let src = program(
        "function main() -> Unit
{
  const _ = list_map<I64, I64>([1, 2, 3], fn(x: I64) -> I64 {
    while true {
    }
    return x
  })
}
",
    );
    let (_, trap) = trap_of(&src, steps(1000));
    assert_eq!(trap.message, "the program ran more than 1000 steps");
}

#[test]
fn a_long_for_loop_stops_at_a_small_step_limit() {
    let src = program(
        "function main() -> Unit
{
  var n = 0
  for i in list_range(0, 1000000) {
    n = n + i
  }
}
",
    );
    let (_, trap) = trap_of(&src, steps(1000));
    assert_eq!(trap.message, "the program ran more than 1000 steps");
}

#[test]
fn straight_line_code_is_not_stopped_by_a_small_step_limit() {
    let mut body = String::from("function main() -> Unit\neffects { io }\n{\n  var n = 0\n");
    for _ in 0..5000 {
        body.push_str("  n = n + 1\n");
    }
    body.push_str("  print(text_of_int(n))\n}\n");
    let (_, out, result) = run_with(&program(&body), steps(10));
    result.unwrap();
    assert_eq!(out, "5000\n");
}

#[test]
fn only_a_loop_jumps_backward() {
    // The interpreter counts a step at a backward `Jump` and at a call, so a program
    // that runs without end must pass one of them. That holds only while every other
    // jump goes forward.
    let src = program(
        "function pick(n: I64) -> Option<I64>
{
  if n > 2 {
    return Some(n)
  }
  return None
}

function main() -> Unit
{
  var i = 0
  while i < 10 {
    i = i + 1
    if i == 3 {
      continue
    }
    match pick(i) {
      Some(v) => {
        if v > 7 {
          break
        }
      }
      None => {}
    }
    for x in [1, 2, 3] {
      if x == 2 && i > 1 || x == 3 {
        continue
      }
    }
  }
}
",
    );
    let ws = build(&[("t.rift", &src)]);
    let mut checked = 0;
    for id in 0..ws.headers.len() as u32 {
        let Some(chunk) = ws.chunk(id) else { continue };
        for (at, op) in chunk.code.iter().enumerate() {
            let target = match *op {
                Op::JumpIfFalse(t) | Op::JumpIfTrue(t) => t,
                Op::JumpUnlessI64 { target, .. }
                | Op::JumpUnlessTag { target, .. }
                | Op::JumpUnlessI64L { target, .. }
                | Op::JumpUnlessF64L { target, .. } => target,
                _ => continue,
            };
            checked += 1;
            assert!(
                target as usize > at,
                "{} jumps backward at {at}",
                ws.qualified_name(id)
            );
        }
    }
    assert!(checked > 20, "{checked}");
}

//! A text or a `Bytes` written in a program that a function only reads is read where the
//! code's table holds it, with no reference added (`Func::constants_in_place`). These
//! tests run programs that read constants, keep them, and do both, in the `off`, `tir`,
//! and `typed` modes at every step limit, and count live allocations; stop while a
//! constant is read; read one constant from many tasks; keep a constant past the edit
//! that drops the code it came from; and change a value built from a constant and check
//! that the constant stays as it was.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::*;
use rift::host::LiveHost;
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Native};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

/// Runs `main` of `ws` in the three modes with `max_steps`, checks that the runs agree and
/// that a second run in each leaves no allocation behind, and returns the outcome.
fn agree_and_keep_nothing(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let main = vm::find_entry(ws, None).expect("the program has a main");
    let run = |mode| run_entry(ws, main, Vec::new(), mode, max_steps).0;
    let off = run(Native::Off);
    for mode in MODES {
        assert_eq!(off, run(mode), "{mode:?} at {max_steps:?}: {what}");
        let before = counting::live();
        drop(run(mode));
        assert_eq!(
            counting::live(),
            before,
            "{mode:?} at {max_steps:?} leaks: {what}"
        );
    }
    off
}

/// Reads and uses that keep a constant, in loops, in both sides of a branch, through
/// callees that borrow and that take, and in function values.
const USES: &str = r#"module t

type R = record {
  t: Text
  n: I64
}

function reads(t: Text, u: Text) -> I64 {
  return (if text_starts_with(t, u) { 1 } else { 0 }) + text_length(u)
}

function keeps(t: Text) -> List<Text> {
  return [t, t]
}

function kind(t: Text) -> I64 {
  return match t {
    "get" => 1
    "put" => 2
    "" => 3
    _ => 4
  }
}

function either(b: Bool) -> Text {
  const c = "either side"
  if b {
    return c
  }
  return c + "!"
}

function header(b: Bytes) -> I64 {
  return match bytes_find(b, b"\r\n", 0) {
    Some(i) => i
    None => -1
  }
}

function main() -> Unit
effects { io }
{
  var total = 0
  var i = 0
  var made: List<Text> = []
  var last = R { t: "start", n: 0 }
  while i < 4 {
    const word = if i % 2 == 0 { "get" } else { "" }
    total = total + kind(word) + reads("get it", word) + reads("get it", "get")
    if text_contains(either(i > 1), "side!") {
      made = list_push<Text>(made, "side!")
    }
    made = list_push<Text>(made, keeps("kept")[1])
    last = R { ..last, t: last.t + "+", n: header(b"a: b\r\n") }
    const shown = list_map<Text, I64>(["x", "yy"], fn(t: Text) -> I64 { return reads(t, "y") })
    total = total + shown[0] + shown[1]
    i = i + 1
  }
  print(text_of_int(total))
  print(text_join(made, ","))
  print(last.t)
  print(text_of_int(last.n))
}
"#;

#[test]
fn constants_that_are_read_and_kept_agree_in_every_mode_at_every_step_limit_and_leak_nothing() {
    let ws = workspace(&[("t.rift", USES)]);
    let whole = agree_and_keep_nothing(&ws, None, "whole");
    assert!(whole.result.is_ok(), "{whole:?}");
    assert!(whole.output.ends_with("start++++\n4\n"), "{whole:?}");
    for limit in 1..=whole.steps {
        agree_and_keep_nothing(&ws, Some(limit), "uses");
    }
}

#[test]
fn a_stop_while_a_constant_is_read_reports_the_same_error_and_leaks_nothing() {
    // The constant is read before and after the call that stops, so the frame holds it
    // when the stop unwinds.
    let src = r#"module t

function inner(t: Text, n: I64) -> I64 {
  return text_length(text_slice(t, 0, n))
}

function outer(n: I64) -> I64 {
  const c = "a constant of the caller"
  const before = text_length(c)
  const middle = inner(c, n)
  return before + middle + (if text_contains(c, "caller") { 1 } else { 0 })
}

function main() -> Unit
effects { io }
{
  print(text_of_int(outer(3)))
  print(text_of_int(outer(100)))
}
"#;
    let ws = workspace(&[("t.rift", src)]);
    let o = agree_and_keep_nothing(&ws, None, "stop");
    assert_eq!(o.output, "28\n");
    assert_eq!(frame_names(&o), ["t.inner", "t.outer", "t.main"]);
}

#[test]
fn a_value_built_from_a_constant_changes_without_changing_the_constant() {
    let src = r#"module t

function pushed(k: I64) -> Bytes {
  const c = b"abc"
  const n = bytes_length(c)
  var b = c
  var i = 0
  while i < k {
    b = bytes_push(b, 33)
    i = i + 1
  }
  if bytes_length(c) != n {
    return b"changed"
  }
  return bytes_concat(b, c)
}

function main() -> Unit
effects { io }
{
  var i = 0
  while i < 3 {
    print(text_of_int(bytes_length(pushed(i))))
    print(if pushed(1) == b"abc!abc" { "same" } else { "other" })
    i = i + 1
  }
}
"#;
    let ws = workspace(&[("t.rift", src)]);
    let o = agree_and_keep_nothing(&ws, None, "pushes");
    assert_eq!(o.output, "6\nsame\n7\nsame\n8\nsame\n");
}

#[test]
fn many_tasks_read_one_constant_at_once_and_agree_with_one_thread() {
    let src = r#"module t

function count(t: Text, n: I64) -> I64 {
  var found = 0
  var i = 0
  while i < n {
    if text_contains(t, "needle") {
      found = found + text_length("needle")
    }
    i = i + 1
  }
  return found
}

function main() -> Unit
effects { io }
{
  var tasks: List<Task<I64>> = []
  var i = 0
  while i < 16 {
    tasks = list_push<Task<I64>>(tasks, spawn count("hay needle hay", 2000))
    i = i + 1
  }
  var total = 0
  for t in tasks {
    total = total + wait<I64>(t)
  }
  print(text_of_int(total))
}
"#;
    let ws = workspace(&[("t.rift", src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    let one = agree_and_keep_nothing(&ws, None, "tasks");
    assert_eq!(one.output, "192000\n");
    for mode in MODES {
        agree_on_threads(&ws, main, mode, None, &one, "tasks");
    }
}

#[test]
fn a_constant_outlives_the_workspace_whose_code_returned_it() {
    // A part of a constant that a read returned, and a constant passed on, are values of
    // their own when the code that held the constant is gone.
    let src = r#"module t

function f(b: Bool) -> List<Text> {
  const c = "first,second"
  return list_concat<Text>(text_split(c, ","), [text_replace(c, "none", "x"), "last"])
}
"#;
    for mode in MODES {
        let ws = workspace(&[("t.rift", src)]);
        let f = ws.lookup("t", "f").unwrap();
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        let limits = vm::Limits {
            max_steps: None,
            native: mode,
            tasks: 1,
        };
        let args = vec![Value::Bool(true)];
        let (value, _) = vm::run_with_stats(&ws, f, args, &mut host, limits);
        drop(ws);
        assert_eq!(
            format!("{:?}", value.expect("the function returns")),
            format!(
                "{:?}",
                Value::List(
                    ["first", "second", "first,second", "last"]
                        .map(Value::text)
                        .into_iter()
                        .collect()
                )
            ),
            "{mode:?}"
        );
    }
}

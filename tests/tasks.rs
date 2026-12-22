//! Tasks (plan 075): `spawn f(args)` makes a task whose call `f(args)` runs at the first
//! `wait` for it, or after the entry returns when nobody waits for it (plan 081), and
//! `wait<T>(task)` gives its result or stops the run with its error. Each program runs in
//! the `off`, `tir`, and `typed` modes, which must print the same output, end the same
//! way with the same message and frames, and count the same steps. A run-time error in a
//! task shows at `wait`, with the task's frames, a line for the `spawn`, and the frames
//! of the waiting function. Tasks that print, read files, and draw random numbers record
//! the same trace in every mode, and a trace recorded in one mode replays in the others.

mod common;

use std::path::Path;
use std::process::{Command, Output};

use common::modes::*;
use common::owned::{qualifies, replay};
use common::{TestDir, codes};
use rift::host::{Host, LiveHost, Trace, write_trace};
use rift::json::{self, Json};
use rift::store::Workspace;
use rift::vm::{self, Native};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

/// Runs `main` of `src` (module `t`) in every mode with `max_steps`, checks that the runs
/// agree and that `tir` and `typed` ran `main` in the typed form, checks that runs on 2
/// and 8 threads agree with them (`assert_parallel_agrees`), and returns the outcome.
fn agree_in_every_mode_ws(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let main = vm::find_entry(ws, None).expect("the program has a main");
    let (off, _) = run_entry(ws, main, Vec::new(), Native::Off, max_steps);
    for mode in [Native::Tir, Native::Typed] {
        let (o, stats) = run_entry(ws, main, Vec::new(), mode, max_steps);
        assert_eq!(off, o, "{mode:?} differs from off at {max_steps:?}: {what}");
        assert!(
            stats.entry_typed,
            "{mode:?} did not run `main` typed: {what}"
        );
        if mode == Native::Typed {
            assert_eq!(
                stats.owned_machine_entries, stats.owned_entries,
                "{what} ran in the typed interpreter"
            );
        }
    }
    if off.result.is_err() {
        spawn_lines(ws, max_steps, what);
    }
    for mode in MODES {
        agree_on_threads(ws, main, mode, max_steps, &off, what);
    }
    off
}

/// The positions of the lines of a spawn in the call stack of the run of `main` of `ws`
/// with `max_steps`, which are the same in every mode, or `None` when the run ends
/// normally.
fn spawn_lines(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Option<Vec<usize>> {
    let main = vm::find_entry(ws, None).expect("the program has a main");
    let runs: Vec<Option<Vec<usize>>> = (MODES.iter())
        .map(|&native| {
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, false);
            let limits = vm::Limits {
                max_steps,
                native,
                tasks: 1,
            };
            let r = vm::run(ws, main, Vec::new(), &mut host, limits);
            r.err().map(|t| t.spawns)
        })
        .collect();
    assert!(
        runs.iter().all(|r| *r == runs[0]),
        "the lines of a spawn differ at {max_steps:?}: {runs:?}: {what}"
    );
    runs[0].clone()
}

fn agree_in_every_mode(src: &str) -> Outcome {
    let ws = workspace(&[("t.rift", src)]);
    assert_eq!(qualifies(&ws, "main"), Ok(()), "{src}");
    agree_in_every_mode_ws(&ws, None, src)
}

/// What `main` of `src` prints, in every mode, when it ends normally.
fn output(src: &str) -> String {
    let o = agree_in_every_mode(src);
    assert_eq!(o.result, Ok("Unit".into()), "{src}\n{}", o.output);
    o.output
}

/// The line and column of byte `at` of the first `needle` in `src`, both from 1.
fn position(src: &str, needle: &str, at: usize) -> (u32, u32) {
    let start = src
        .find(needle)
        .unwrap_or_else(|| panic!("no `{needle}` in the program"))
        + at;
    let before = &src[..start];
    let line = before.matches('\n').count() as u32 + 1;
    let col = (before.len() - before.rfind('\n').map_or(0, |i| i + 1)) as u32 + 1;
    (line, col)
}

const SUM: &str = "function sum(items: List<I64>) -> I64 {
  var s = 0
  for x in items {
    s = s + x
  }
  return s
}
";

#[test]
fn two_tasks_sum_two_lists() {
    let src = program(&format!(
        "{SUM}
function total(left: List<I64>, right: List<I64>) -> I64 {{
  const a = spawn sum(left)
  const b = spawn sum(right)
  return wait<I64>(a) + wait<I64>(b)
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(total([1, 2, 3], [4, 5])))
}}
"
    ));
    assert_eq!(output(&src), "15\n");
}

#[test]
fn a_list_of_tasks_is_waited_in_order_and_in_reverse_order() {
    let src = program(
        "function square(n: I64) -> I64 {
  return n * n
}

function main() -> Unit
effects { io }
{
  var tasks: List<Task<I64>> = []
  for n in list_range(0, 10) {
    tasks = list_push<Task<I64>>(tasks, spawn square(n))
  }
  var out: List<Text> = []
  for t in tasks {
    out = list_push<Text>(out, text_of_int(wait<I64>(t)))
  }
  print(text_join(out, \",\"))
  var back: List<Text> = []
  var i = list_length<Task<I64>>(tasks) - 1
  while i >= 0 {
    back = list_push<Text>(back, text_of_int(wait<I64>(tasks[i])))
    i = i - 1
  }
  print(text_join(back, \",\"))
}
",
    );
    assert_eq!(
        output(&src),
        "0,1,4,9,16,25,36,49,64,81\n81,64,49,36,25,16,9,4,1,0\n"
    );
}

#[test]
fn a_task_that_spawns_and_a_tree_sum_that_spawns_one_side_twelve_deep() {
    let src = program(
        "function inner(n: I64) -> I64 {
  return n + 1
}

function outer(n: I64) -> I64 {
  const t = spawn inner(n)
  return wait<I64>(t) * 2
}

function tree(depth: I64) -> I64 {
  if depth == 0 {
    return 1
  }
  const left = spawn tree(depth - 1)
  const right = tree(depth - 1)
  return wait<I64>(left) + right
}

function main() -> Unit
effects { io }
{
  const t = spawn outer(4)
  print(text_of_int(wait<I64>(t)))
  print(text_of_int(tree(12)))
}
",
    );
    assert_eq!(output(&src), "10\n4096\n");
}

#[test]
fn generic_functions_are_spawned_and_wait_in_a_generic_function() {
    let src = program(
        "function twice<T>(x: T) -> List<T> {
  return [x, x]
}

function first<T>(t: Task<T>) -> T {
  return wait<T>(t)
}

function square(n: I64) -> I64 {
  return n * n
}

function main() -> Unit
effects { io }
{
  const t = spawn twice<Text>(\"a\")
  print(text_join(wait<List<Text>>(t), \"+\"))
  const n = spawn twice<I64>(4)
  print(text_of_int(list_length<I64>(wait<List<I64>>(n))))
  print(text_of_int(first<I64>(spawn square(3))))
  print(text_join(first<List<Text>>(spawn twice<Text>(\"b\")), \"\"))
}
",
    );
    assert_eq!(output(&src), "a+a\n2\n9\nbb\n");
}

#[test]
fn a_task_gives_a_result_of_every_kind() {
    let src = program(
        "type P = record {
  n: I64
  t: Text
}

type Shape = union {
  Dot
  Box(I64, Text)
}

function i32() -> I32 {
  return 0 - 7
}

function i64() -> I64 {
  return 9223372036854775807
}

function u8() -> U8 {
  return 255
}

function u32() -> U32 {
  return 4000000000
}

function u64() -> U64 {
  return 18446744073709551615
}

function f64() -> F64 {
  return 2.5
}

function yes() -> Bool {
  return true
}

function nothing() -> Unit {
}

function text() -> Text {
  return \"text\"
}

function list() -> List<I64> {
  return [1, 2, 3]
}

function pair() -> P {
  return P { n: 4, t: \"p\" }
}

function shape() -> Shape {
  return Shape.Box(5, \"b\")
}

function map() -> Map<Text, I64> {
  return map_set<Text, I64>(map_empty<Text, I64>(), \"k\", 6)
}

function adder(n: I64) -> fn(I64) -> I64 {
  return fn(x: I64) -> I64 {
    return x + n
  }
}

function main() -> Unit
effects { io }
{
  const a = spawn i32()
  const b = spawn i64()
  const c = spawn u8()
  const d = spawn u32()
  const e = spawn u64()
  const f = spawn f64()
  const g = spawn yes()
  const h = spawn nothing()
  const i = spawn text()
  const j = spawn list()
  const k = spawn pair()
  const l = spawn shape()
  const m = spawn map()
  const n = spawn adder(10)
  print(text_of_int(0 - 3) + \" \" + text_of_int(wait<I64>(b)))
  const small = wait<I32>(a)
  if small == 0 - 7 {
    print(\"i32\")
  }
  if wait<U8>(c) == 255 && wait<U32>(d) == 4000000000 && wait<U64>(e) == 18446744073709551615 {
    print(\"unsigned\")
  }
  print(text_of_f64(wait<F64>(f)))
  if wait<Bool>(g) {
    print(\"bool\")
  }
  wait<Unit>(h)
  print(wait<Text>(i))
  print(text_of_int(list_length<I64>(wait<List<I64>>(j))))
  const p = wait<P>(k)
  print(text_of_int(p.n) + p.t)
  match wait<Shape>(l) {
    Shape.Dot => print(\"dot\")
    Shape.Box(x, s) => print(text_of_int(x) + s)
  }
  print(text_of_int(map_get_or<Text, I64>(wait<Map<Text, I64>>(m), \"k\", 0)))
  const add = wait<fn(I64) -> I64>(n)
  print(text_of_int(add(5)))
}
",
    );
    assert_eq!(
        output(&src),
        "-3 9223372036854775807\ni32\nunsigned\n2.5\nbool\ntext\n3\n4p\n5b\n6\n15\n"
    );
}

#[test]
fn a_result_from_a_task_is_used_with_a_question_mark_after_wait() {
    let src = program(
        "function parse(s: Text) -> Result<I64, Text> {
  match int_of_text(s) {
    Some(n) => {
      return Ok(n)
    }
    None => {
      return Err(\"not a number: \" + s)
    }
  }
}

function add(a: Text, b: Text) -> Result<I64, Text> {
  const x = spawn parse(a)
  const y = spawn parse(b)
  return Ok(wait<Result<I64, Text>>(x)? + wait<Result<I64, Text>>(y)?)
}

function main() -> Unit
effects { io }
{
  match add(\"2\", \"40\") {
    Ok(n) => print(text_of_int(n))
    Err(e) => print(e)
  }
  match add(\"2\", \"x\") {
    Ok(n) => print(text_of_int(n))
    Err(e) => print(e)
  }
}
",
    );
    assert_eq!(output(&src), "42\nnot a number: x\n");
}

const FAILS: &str = "function divide(a: I64, b: I64) -> I64 {
  return a / b
}

function half(n: I64) -> I64 {
  return divide(n, 0)
}

function main() -> Unit
effects { io }
{
  const t = spawn half(8)
  print(\"before wait\")
  print(text_of_int(wait<I64>(t)))
  print(\"not reached\")
}
";

/// The frames of the run of `FAILS`: the task's, the `spawn`, then `main` at the `wait`.
fn fails_frames(src: &str) -> Vec<(String, Option<(u32, u32)>)> {
    vec![
        ("t.divide".into(), Some(position(src, "a / b", 0))),
        ("t.half".into(), Some(position(src, "divide(n, 0)", 0))),
        ("t.main".into(), Some(position(src, "spawn half(8)", 0))),
        ("t.main".into(), Some(position(src, "wait<I64>(t)", 0))),
    ]
}

#[test]
fn a_run_time_error_in_a_task_shows_at_wait_after_the_code_between() {
    let src = program(FAILS);
    let o = agree_in_every_mode(&src);
    assert_eq!(o.output, "before wait\n");
    let f = o.result.expect_err("the run stops at the wait");
    assert_eq!(f.message, "division by zero");
    assert_eq!(f.frames, fails_frames(&src));
    let ws = workspace(&[("t.rift", &src)]);
    assert_eq!(spawn_lines(&ws, None, &src), Some(vec![2]));
}

#[test]
fn a_failed_task_that_is_never_waited_does_not_stop_the_run() {
    let src = program(
        "function divide(a: I64, b: I64) -> I64 {
  return a / b
}

function main() -> Unit
effects { io }
{
  const t = spawn divide(1, 0)
  const u = spawn divide(6, 3)
  print(text_of_int(wait<I64>(u)))
  if list_length<Task<I64>>([t]) == 1 {
    print(\"after\")
  }
}
",
    );
    assert_eq!(output(&src), "2\nafter\n");
}

#[test]
fn waiting_twice_gives_the_same_value_and_a_failed_task_fails_at_the_first_wait() {
    let src = program(
        "function name(n: I64) -> Text {
  return \"n\" + text_of_int(n)
}

function main() -> Unit
effects { io }
{
  const t = spawn name(3)
  print(wait<Text>(t) + wait<Text>(t))
  const z = 0
  const bad = spawn name(1 / z)
  print(\"spawned\")
}
",
    );
    // The argument of a `spawn` is evaluated in the spawning function: its error is
    // the spawner's own.
    let o = agree_in_every_mode(&src);
    assert_eq!(o.output, "n3n3\n");
    let f = o.result.expect_err("the argument fails");
    assert_eq!(f.message, "division by zero");
    assert_eq!(
        f.frames,
        vec![("t.main".to_string(), Some(position(&src, "1 / z", 0)))]
    );
}

#[test]
fn a_task_is_waited_in_a_callee_that_takes_it_as_a_parameter() {
    let src = program(&format!(
        "{SUM}
function show(t: Task<I64>) -> Text {{
  return text_of_int(wait<I64>(t))
}}

function show_all(ts: List<Task<I64>>) -> Text {{
  var out = \"\"
  for t in ts {{
    out = out + show(t) + \";\"
  }}
  return out
}}

function main() -> Unit
effects {{ io }}
{{
  const t = spawn sum([1, 2])
  print(show(t))
  print(show_all([spawn sum([3]), t, spawn sum([])]))
}}
"
    ));
    assert_eq!(output(&src), "3\n3;3;0;\n");
}

#[test]
fn an_error_in_a_task_that_waits_for_a_failed_task_shows_both_spawns() {
    let src = program(
        "function divide(a: I64, b: I64) -> I64 {
  return a / b
}

function middle(n: I64) -> I64 {
  const t = spawn divide(n, 0)
  return wait<I64>(t) + 1
}

function main() -> Unit
effects { io }
{
  const t = spawn middle(5)
  print(text_of_int(wait<I64>(t)))
}
",
    );
    let o = agree_in_every_mode(&src);
    let f = o.result.expect_err("the run stops at the outer wait");
    assert_eq!(f.message, "division by zero");
    let at = |name: &str, needle: &str| (name.to_string(), Some(position(&src, needle, 0)));
    assert_eq!(
        f.frames,
        vec![
            at("t.divide", "a / b"),
            at("t.middle", "spawn divide(n, 0)"),
            at("t.middle", "wait<I64>(t) + 1"),
            at("t.main", "spawn middle(5)"),
            at("t.main", "wait<I64>(t))"),
        ]
    );
    let ws = workspace(&[("t.rift", &src)]);
    assert_eq!(spawn_lines(&ws, None, &src), Some(vec![1, 3]));
}

#[test]
fn a_requires_that_fails_in_a_task_and_an_error_in_a_function_value_in_a_task_show_at_wait() {
    let src = program(
        "function positive(n: I64) -> I64
requires n > 0
{
  return n
}

function update(items: List<I64>) -> List<I64> {
  return list_update<I64>(items, 0, fn(x: I64) -> I64 {
    return x / 0
  })
}

function main() -> Unit
effects { io }
{
  const a = spawn positive(0 - 1)
  const b = spawn update([1])
  print(\"spawned\")
  print(text_of_int(list_length<I64>(wait<List<I64>>(b))))
  print(text_of_int(wait<I64>(a)))
}
",
    );
    let o = agree_in_every_mode(&src);
    assert_eq!(o.output, "spawned\n");
    let f = o.result.expect_err("the run stops at the first wait");
    assert_eq!(f.message, "division by zero");
    let at = |name: &str, needle: &str| (name.to_string(), Some(position(&src, needle, 0)));
    assert_eq!(
        f.frames,
        vec![
            at("t.update", "x / 0"),
            at("t.update", "list_update<I64>(items, 0,"),
            at("t.main", "spawn update([1])"),
            at("t.main", "wait<List<I64>>(b)"),
        ]
    );
    let ws = workspace(&[("t.rift", &src)]);
    assert_eq!(spawn_lines(&ws, None, &src), Some(vec![2]));
}

/// `rift run` in a project with `src` as `t.rift`.
fn rift_run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("run")
        .args(args)
        .arg(dir)
        .output()
        .unwrap()
}

#[test]
fn rift_run_prints_the_line_of_the_spawn_in_the_call_stack_of_a_failed_task() {
    let src = program(FAILS);
    let dir = TestDir::with_files("tasks-cli", &[("t.rift", &src)]);
    let out = rift_run(&dir, &[]);
    assert_eq!(out.status.code(), Some(1));
    let file = dir.join("t.rift");
    let at = |needle: &str| {
        let (l, c) = position(&src, needle, 0);
        format!("{}:{l}:{c}", file.display())
    };
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stderr,
        format!(
            "rift: run-time error: division by zero\n  at t.divide ({})\n  at t.half ({})\n  task spawned at t.main ({})\n  at t.main ({})\n",
            at("a / b"),
            at("divide(n, 0)"),
            at("spawn half(8)"),
            at("wait<I64>(t)")
        )
    );
    let out = rift_run(&dir, &["--json"]);
    let text = String::from_utf8_lossy(&out.stderr);
    let j = json::parse(text.trim()).unwrap();
    let Some(Json::Array(trace)) = j.get("trace") else {
        panic!("no trace in {j}")
    };
    let spawns: Vec<bool> = trace
        .iter()
        .map(|f| f.get("spawn") == Some(&Json::Bool(true)))
        .collect();
    assert_eq!(spawns, [false, false, true, false], "{j}");
}

const EFFECTS: &str = "function roll(label: Text) -> I64
effects { io, random }
{
  const n = random_below(6)
  print(label + text_of_int(n))
  return n
}

function load(path: Text) -> Text
effects { fs }
{
  match file_read(path) {
    Ok(t) => {
      return t
    }
    Err(e) => {
      return \"error\"
    }
  }
}

function main() -> Unit
effects { io, random, fs }
{
  const a = spawn roll(\"a\")
  const b = spawn roll(\"b\")
  const f = spawn load(\"/no/such/file/for/rift\")
  print(\"spawned\")
  print(text_of_int(wait<I64>(a) + wait<I64>(b)))
  print(wait<Text>(f))
}
";

/// Records a run of `EFFECTS` in `mode`, and returns the trace text and the output.
fn record(ws: &Workspace, mode: Native) -> (String, Vec<u8>) {
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    let entry = vm::find_entry(ws, None).unwrap();
    let limits = vm::Limits {
        max_steps: None,
        native: mode,
        tasks: 1,
    };
    let result = vm::run(ws, entry, Vec::new(), &mut host, limits);
    assert!(result.is_ok(), "{mode:?}: {result:?}");
    assert_eq!(host.exit_status(), 0);
    let trace = Trace {
        entry: "t.main".into(),
        program: "p".into(),
        entries: host.recorded.take().unwrap(),
        waiting: false,
        stopped: None,
        returned: None,
    };
    drop(host);
    (write_trace(&trace), out)
}

#[test]
fn tasks_with_effects_record_the_same_trace_in_every_mode_and_replay_in_the_others() {
    let ws = workspace(&[("t.rift", &program(EFFECTS))]);
    assert_eq!(qualifies(&ws, "main"), Ok(()));
    let runs: Vec<(String, Vec<u8>)> = MODES.iter().map(|&m| record(&ws, m)).collect();
    for (m, run) in MODES.iter().zip(&runs) {
        let text = String::from_utf8(run.1.clone()).unwrap();
        // Each task runs at its `wait`: `a`, then `b`, then `f`.
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 5, "{m:?}: {text}");
        assert!(
            lines[0] == "spawned" && lines[1].starts_with('a') && lines[2].starts_with('b'),
            "{m:?}: {text}"
        );
        assert!(text.ends_with("\nerror\n"), "{m:?}: {text}");
        assert!(run.0.contains("random_below") && run.0.contains("file_read"));
    }
    // The random numbers differ between runs; each trace replays in every mode.
    for (from, (trace, out)) in MODES.iter().zip(&runs) {
        for &to in &MODES {
            assert_eq!(&replay(&ws, to, trace), out, "{from:?} replayed in {to:?}");
        }
    }
}

#[test]
fn spawn_is_a_keyword_and_task_a_type_and_a_module_may_keep_its_own_type_named_task() {
    // A type of the module named `Task` is that type, as a name of the module hides a
    // name of the prelude.
    let own = program(
        "type Task = record {
  text: Text
}

function main() -> Unit
effects { io }
{
  const t = Task { text: \"mine\" }
  print(t.text)
}
",
    );
    assert_eq!(output(&own), "mine\n");
    assert_eq!(
        codes(&program("function spawn(n: I64) -> I64 {\n  return n\n}\n")),
        ["SYN001"]
    );
}

/// Tasks that print: the entry, task 1, task 2, and task 2.1, which task 2 spawns.
const IDS: &str = "function say(text: Text) -> I64
effects { io }
{
  print(text)
  return 1
}

function both(a: Text, b: Text) -> I64
effects { io }
{
  const t = spawn say(a)
  print(b)
  return wait<I64>(t)
}

function main() -> Unit
effects { io }
{
  print(\"start\")
  const x = spawn say(\"one\")
  const y = spawn both(\"two-a\", \"two-b\")
  print(\"middle\")
  print(text_of_int(wait<I64>(x) + wait<I64>(y)))
}
";

/// The task and the printed text of each line of `trace`.
fn tasks_and_texts(trace: &Trace) -> Vec<(String, String)> {
    (trace.entries.iter())
        .map(|e| {
            (
                e.task.to_string(),
                e.args[0].value().unwrap().as_text().to_string(),
            )
        })
        .collect()
}

/// Records a run of `main` of `ws` in `mode` on one thread.
fn recorded_trace(ws: &Workspace, mode: Native) -> Trace {
    let (text, _) = record(ws, mode);
    rift::host::read_trace(&text).unwrap()
}

#[test]
fn each_effect_of_a_task_records_the_id_of_the_task_and_the_entry_records_none() {
    let ws = workspace(&[("t.rift", &program(IDS))]);
    let pairs = |v: &[(&str, &str)]| -> Vec<(String, String)> {
        v.iter().map(|&(a, b)| (a.into(), b.into())).collect()
    };
    for mode in MODES {
        let trace = recorded_trace(&ws, mode);
        assert_eq!(
            tasks_and_texts(&trace),
            pairs(&[
                ("", "start"),
                ("", "middle"),
                ("1", "one"),
                ("2", "two-b"),
                ("2.1", "two-a"),
                ("", "2"),
            ]),
            "{mode:?}"
        );
        let text = write_trace(&trace);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[5],
            "{\"effect\":\"print\",\"args\":[\"two-a\"],\"result\":null,\"task\":\"2.1\"}"
        );
        assert_eq!(
            lines[1],
            "{\"effect\":\"print\",\"args\":[\"start\"],\"result\":null}"
        );
    }
}

#[test]
fn a_trace_whose_tasks_made_their_effects_in_another_order_replays_in_the_order_of_the_file() {
    let ws = workspace(&[("t.rift", &program(IDS))]);
    let mut trace = recorded_trace(&ws, Native::Typed);
    // An order a run on several threads can record: task 2 prints before the entry's
    // "middle", and task 2.1 and task 1 after it.
    let order = [0, 3, 1, 4, 2, 5];
    trace.entries = order.iter().map(|&i| trace.entries[i].clone()).collect();
    let text = write_trace(&trace);
    for mode in MODES {
        let out = String::from_utf8(replay(&ws, mode, &text)).unwrap();
        assert_eq!(out, "start\ntwo-b\nmiddle\ntwo-a\none\n2\n", "{mode:?}");
    }
    // A call of a task diverges against the next line of that task.
    let changed = program(&IDS.replace("\"two-a\"", "\"two-x\""));
    let other = workspace(&[("t.rift", &changed)]);
    for mode in MODES {
        let mut out = Vec::new();
        let mut host = rift::host::ReplayHost::new(&mut out, trace.clone());
        let main = vm::find_entry(&other, None).unwrap();
        let limits = vm::Limits {
            max_steps: None,
            native: mode,
            tasks: 1,
        };
        let trap = vm::run(&other, main, Vec::new(), &mut host, limits).unwrap_err();
        assert_eq!(
            trap.message,
            "replay diverged at effect #4, effect #1 of task 2.1: the trace has print(\"two-a\"), but the program called print(\"two-x\")",
            "{mode:?}"
        );
        let d = host.divergence.clone().unwrap();
        assert_eq!((d.at, d.task.to_string(), d.task_at), (4, "2.1".into(), 1));
        drop(host);
        // What the lines before the first line not matched wrote is out; the rest waits.
        // The entry's "middle", task 1, and task 2 ran before task 2.1 diverged.
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "start\ntwo-b\nmiddle\n",
            "{mode:?}"
        );
    }
}

#[test]
fn a_trace_without_task_ids_has_no_line_for_a_spawned_task() {
    let ws = workspace(&[("t.rift", &program(IDS))]);
    let trace = recorded_trace(&ws, Native::Off);
    // A trace with no `task` in any line: every line is the entry's (plan 110). Before,
    // such a trace was matched line by line whichever task called, so a task could
    // take a line of the entry.
    let text: String = write_trace(&trace)
        .lines()
        .map(|l| match l.find(",\"task\":") {
            Some(i) => format!("{}}}\n", &l[..i]),
            None => format!("{l}\n"),
        })
        .collect();
    assert!(!text.contains("task"), "{text}");
    let main = rift::vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        let mut out = Vec::new();
        let trace = rift::host::read_trace(&text).unwrap();
        let mut host = rift::host::ReplayHost::new(&mut out, trace);
        let limits = rift::vm::Limits {
            max_steps: None,
            native: mode,
            tasks: 1,
        };
        let r = rift::vm::run(&ws, main, Vec::new(), &mut host, limits);
        let said = r.expect_err("a task has no line").message;
        assert!(
            said.contains(
                "the trace has no more effects of the task, but the program called print("
            ),
            "{mode:?}: {said}"
        );
        assert!(host.divergence.is_some(), "{mode:?}");
    }
}

#[test]
fn a_trace_with_a_bad_task_id_is_refused() {
    for bad in ["\"0\"", "\"1.\"", "\"\"", "3"] {
        let text = format!(
            "{{\"rift_trace\":1,\"entry\":\"t.main\",\"program\":\"p\"}}\n{{\"effect\":\"print\",\"args\":[\"a\"],\"result\":null,\"task\":{bad}}}\n"
        );
        let e = rift::host::read_trace(&text).unwrap_err();
        assert!(e.starts_with("trace line 2: a bad `task`"), "{bad}: {e}");
    }
}

// Plan 081: one thread is a pool of one. A `spawn` puts the task's job on the queue and
// goes on; a `wait` for a job that has not started runs it; the jobs nobody waited for
// run after the entry returns, the oldest first.

const SAY: &str = "function say(text: Text) -> I64
effects { io }
{
  print(text)
  return 1
}
";

#[test]
fn on_one_thread_a_task_runs_at_its_wait_so_main_prints_first_then_the_task_waited_first() {
    let src = program(&format!(
        "{SAY}
function main() -> Unit
effects {{ io }}
{{
  const a = spawn say(\"A\")
  const b = spawn say(\"B\")
  print(\"main\")
  const n = wait<I64>(b)
  const m = wait<I64>(a)
  print(text_of_int(n + m))
}}
"
    ));
    assert_eq!(output(&src), "main\nB\nA\n2\n");
}

#[test]
fn on_one_thread_tasks_nobody_waits_for_run_after_the_entry_returns_the_oldest_first() {
    let src = program(&format!(
        "{SAY}
function fan(text: Text) -> I64
effects {{ io }}
{{
  const t = spawn say(text + \".1\")
  print(text)
  return 1
}}

function main() -> Unit
effects {{ io }}
{{
  const a = spawn say(\"A\")
  const b = spawn fan(\"B\")
  const c = spawn say(\"C\")
  const d = spawn say(\"D\")
  print(text_of_int(wait<I64>(d)))
  if list_length<Task<I64>>([a, b, c]) == 3 {{
    print(\"main\")
  }}
}}
"
    ));
    // Task 4 runs at its `wait`. Then tasks 1, 2, and 3 run in the order of their spawns,
    // and task 2.1, which task 2 spawned while it ran, after them.
    assert_eq!(output(&src), "D\n1\nmain\nA\nB\nC\nB.1\n");
}

/// Tasks that spawn tasks, are waited for in another order than they were spawned or not
/// at all, and print and read a file.
const MIXED_EFFECTS: &str = "function both(a: Text, b: Text) -> I64
effects { io }
{
  const t = spawn say(a)
  const u = spawn say(b + \"!\")
  print(b)
  return wait<I64>(u) + wait<I64>(t)
}

function read(path: Text) -> Text
effects { fs }
{
  match file_read(path) {
    Ok(t) => {
      return t
    }
    Err(e) => {
      return \"error\"
    }
  }
}

function main() -> Unit
effects { io, fs }
{
  print(\"start\")
  var tasks: List<Task<I64>> = []
  for k in list_range(0, 20) {
    tasks = list_push<Task<I64>>(tasks, spawn both(\"a\" + text_of_int(k), \"b\" + text_of_int(k)))
  }
  const f = spawn read(\"/no/such/file/for/rift\")
  const lost = spawn say(\"never waited\")
  var s = 0
  var i = list_length<Task<I64>>(tasks) - 1
  while i >= 0 {
    if i % 3 == 0 {
      s = s + wait<I64>(tasks[i])
    }
    i = i - 1
  }
  print(wait<Text>(f))
  print(text_of_int(s))
  if list_length<Task<I64>>([lost]) == 1 {
    print(\"end\")
  }
}
";

/// Records a run of `main` of `ws` in `mode` on one thread: the trace text, the output,
/// and the steps.
fn recorded_run(ws: &Workspace, mode: Native) -> (String, String, u64) {
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    let entry = vm::find_entry(ws, None).unwrap();
    let limits = vm::Limits {
        max_steps: None,
        native: mode,
        tasks: 1,
    };
    let (result, stats) = vm::run_with_stats(ws, entry, Vec::new(), &mut host, limits);
    assert!(result.is_ok(), "{mode:?}: {result:?}");
    let trace = Trace {
        entry: "t.main".into(),
        program: "p".into(),
        entries: host.recorded.take().unwrap(),
        waiting: false,
        stopped: None,
        returned: None,
    };
    drop(host);
    (
        write_trace(&trace),
        String::from_utf8(out).unwrap(),
        stats.steps,
    )
}

#[test]
fn on_one_thread_fifty_runs_give_byte_equal_output_traces_and_steps_in_every_mode() {
    let src = program(&format!("{SAY}\n{MIXED_EFFECTS}"));
    let ws = workspace(&[("t.rift", &src)]);
    let first = recorded_run(&ws, Native::Off);
    // The entry waits for task 19 first, which waits for its second task first.
    assert!(
        first.1.starts_with("start\nb18\nb18!\na18\nb15\n"),
        "{}",
        first.1
    );
    assert!(
        first.1.contains("\nerror\n14\nend\nb1\nb1!\na1\n"),
        "{}",
        first.1
    );
    assert!(
        first.1.ends_with("\nb19\nb19!\na19\nnever waited\n"),
        "{}",
        first.1
    );
    for mode in MODES {
        for k in 0..50 {
            assert_eq!(recorded_run(&ws, mode), first, "{mode:?}, run {k}");
        }
    }
    // The tasks on 2 and 8 threads make the same effects, each in its own order.
    agree_in_every_mode(&src);
}

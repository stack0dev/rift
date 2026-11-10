//! Every function runs as machine code: each program runs in the interpreter only and
//! with every function as machine code, and the two runs must print the same output,
//! end the same way with the same error message and frames, and count the same steps.

mod common;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::process::Command;

use common::*;
use rift::host::{Host, LiveHost, ReplayHost, Trace};
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Limits, Native, Trap};

/// Where a run stopped: the message and each frame's function, line, and column.
#[derive(Debug, PartialEq)]
struct Failure {
    message: String,
    frames: Vec<(String, Option<(u32, u32)>)>,
    omitted: usize,
}

/// What a program printed, how it ended, and how many steps it counted.
#[derive(Debug, PartialEq)]
struct Outcome {
    output: String,
    result: Result<String, Failure>,
    steps: u64,
}

fn program(body: &str) -> String {
    format!("module t\n\n{body}")
}

fn workspace(files: &[(&str, &str)]) -> Workspace {
    let ws = build(files);
    let found: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(found.is_empty(), "the program has errors: {found:#?}");
    ws
}

fn failure(ws: &Workspace, trap: Trap) -> Failure {
    Failure {
        message: trap.message,
        frames: trap
            .frames
            .iter()
            .map(|&(id, span)| {
                let at = ws.locate_span(id, span).map(|at| (at.line, at.col));
                (ws.qualified_name(id), at)
            })
            .collect(),
        omitted: trap.omitted,
    }
}

fn limits(native: Native, max_steps: Option<u64>) -> Limits {
    Limits { max_steps, native }
}

/// Runs the program's `main` once with `host`, and returns how it ended and the steps.
fn run_with(
    ws: &Workspace,
    native: Native,
    max_steps: Option<u64>,
    host: &mut dyn Host,
) -> (Result<String, Failure>, u64) {
    let entry = vm::find_entry(ws, None).expect("the program has a main");
    let (result, stats) =
        vm::run_with_stats(ws, entry, Vec::new(), host, limits(native, max_steps));
    let result = match result {
        Ok(v) => Ok(format!("{v:?}")),
        Err(trap) => Err(failure(ws, trap)),
    };
    (result, stats.steps)
}

/// Runs the program's `main` once with printed output collected.
fn run_mode(ws: &Workspace, native: Native, max_steps: Option<u64>) -> Outcome {
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let (result, steps) = run_with(ws, native, max_steps, &mut host);
    drop(host);
    Outcome {
        output: String::from_utf8(out).unwrap(),
        result,
        steps,
    }
}

/// Runs `ws` in both modes, checks that the runs agree, and returns the outcome.
fn agree_ws(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let interpreted = run_mode(ws, Native::Off, max_steps);
    let compiled = run_mode(ws, Native::Functions, max_steps);
    assert_eq!(interpreted, compiled, "the runs differ: {what}");
    interpreted
}

fn agree(src: &str, max_steps: Option<u64>) -> Outcome {
    agree_ws(&workspace(&[("t.rift", src)]), max_steps, src)
}

fn message(o: &Outcome) -> &str {
    &o.result
        .as_ref()
        .expect_err("the run stops with an error")
        .message
}

fn manifest(rel: &str) -> String {
    format!("{}/{rel}", env!("CARGO_MANIFEST_DIR"))
}

/// The `.rift` files of a directory, or the one file, with their text.
fn sources(path: &str) -> Vec<(String, String)> {
    let p = Path::new(path);
    let files: Vec<_> = if p.is_dir() {
        let mut names: Vec<_> = std::fs::read_dir(p)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|f| f.extension().is_some_and(|x| x == "rift"))
            .collect();
        names.sort();
        names
    } else {
        vec![p.to_path_buf()]
    };
    files
        .into_iter()
        .map(|f| {
            let name = f.file_name().unwrap().to_str().unwrap().to_string();
            (name, std::fs::read_to_string(&f).unwrap())
        })
        .collect()
}

fn workspace_of(path: &str) -> Workspace {
    let files = sources(path);
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(n, t)| (n.as_str(), t.as_str()))
        .collect();
    workspace(&refs)
}

#[test]
fn every_benchmark_program_agrees() {
    for name in [
        "fib", "json", "loop", "nbody", "records", "sieve", "sort", "strings", "trees", "wordfreq",
    ] {
        let path = manifest(&format!("bench/lang/rift/{name}.rift"));
        let o = agree_ws(&workspace_of(&path), None, &path);
        assert_eq!(o.result, Ok("Unit".into()), "{name}");
        assert!(!o.output.is_empty(), "{name} printed nothing");
    }
}

/// Runs the program with real effects in the interpreter and records them, then
/// replays the trace in both modes. The replays must agree and match every entry.
fn agree_on_replay(ws: &Workspace, args: &[&str], input: &str, what: &str) -> Outcome {
    let entry = vm::find_entry(ws, None).unwrap();
    let mut host = LiveHost::new(std::io::sink(), true)
        .with_args(args.iter().map(|a| a.to_string()).collect())
        .with_input(input.to_string());
    let _ = run_with(ws, Native::Off, None, &mut host);
    let trace = Trace {
        returned: None,
        entry: ws.qualified_name(entry),
        program: String::new(),
        entries: host.recorded.take().expect("the host records"),
    };
    let replay = |native: Native| {
        let mut out = Vec::new();
        let mut host = ReplayHost::new(&mut out, trace.clone());
        let (result, steps) = run_with(ws, native, None, &mut host);
        assert_eq!(host.divergence, None, "{what} diverged in {native:?}");
        assert_eq!(host.matched(), trace.entries.len(), "{what} in {native:?}");
        drop(host);
        Outcome {
            output: String::from_utf8(out).unwrap(),
            result,
            steps,
        }
    };
    let interpreted = replay(Native::Off);
    let compiled = replay(Native::Functions);
    assert_eq!(interpreted, compiled, "the replays differ: {what}");
    interpreted
}

#[test]
fn every_example_agrees() {
    let dir = TestDir::new("rift-functions-examples");
    let words = dir.join("words.txt");
    std::fs::write(&words, "the cat and the hat\nthe end\n").unwrap();
    let todo = dir.join("todo.json");
    let todo = todo.to_str().unwrap();
    let orders = manifest("examples/orders/orders.json");
    let calc_input =
        "1 + 2 * 3\n(1 + 2) * -3\n10 / (5 - 5)\n2 *\n7 % 4 - -1\n\nx\n9223372036854775807 + 1\n";
    let runs: Vec<(&str, Vec<&str>, &str)> = vec![
        ("shop.rift", vec![], ""),
        ("calc", vec![], calc_input),
        ("dice", vec![], ""),
        ("orders", vec![&orders], ""),
        ("wordcount", vec![words.to_str().unwrap(), "--top", "2"], ""),
        ("wordcount", vec![], ""),
        ("todo", vec![todo, "add", "buy", "milk"], ""),
        ("todo", vec![todo, "add", "write", "tests"], ""),
        ("todo", vec![todo, "done", "1"], ""),
        ("todo", vec![todo, "list"], ""),
        ("todo", vec![todo, "done", "9"], ""),
    ];
    let mut printed = 0;
    for (name, args, input) in runs {
        let ws = workspace_of(&manifest(&format!("examples/{name}")));
        let what = format!("{name} {args:?}");
        let o = agree_on_replay(&ws, &args, input, &what);
        if !o.output.is_empty() {
            printed += 1;
        }
    }
    // The runs without output write only to stderr: a usage line and an unknown task.
    assert_eq!(printed, 9);
}

#[test]
fn generated_number_programs_agree() {
    let mut rng = numbers::Rng(numbers::SEED);
    let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
    for n in 0..2000 {
        let (src, next) = numbers::generated_program(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        let o = agree_ws(&ws, Some(5000), &format!("program {n}:\n{src}"));
        match &o.result {
            Ok(_) => normal += 1,
            Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
            Err(_) => by_error += 1,
        }
    }
    println!("ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}");
    assert!(normal >= 100 && by_limit >= 100 && by_error >= 100);
}

fn recursion(depth: u32) -> String {
    program(&format!(
        "function down(n: I64) -> I64
{{
  if n == 0 {{
    return 0
  }}
  return down(n - 1) + 1
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(down({depth})))
}}
"
    ))
}

#[test]
fn recursion_99_000_deep_agrees() {
    let o = agree(&recursion(99_000), None);
    assert_eq!(o.output, "99000\n");
    assert_eq!(o.steps, 99_003);
}

#[test]
fn recursion_200_000_deep_stops_with_the_same_forty_frames() {
    let o = agree(&recursion(200_000), None);
    assert_eq!(message(&o), "stack overflow: more than 100000 nested calls");
    let f = o.result.as_ref().unwrap_err();
    assert_eq!(f.frames.len(), 40);
    assert_eq!(f.omitted, 100_000 - 40);
}

/// Loops, direct calls, calls of function values, and a prelude function written in
/// Rift that calls a function value.
const CALLS_AND_LOOPS: &str = "function sum_to(x: I64) -> I64
{
  var s = 0
  var i = 0
  while i < x {
    s = s + i
    i = i + 1
  }
  return s
}

function twice(f: fn(I64) -> I64, x: I64) -> I64
{
  return f(f(x))
}

function main() -> Unit
effects { io }
{
  var t = 0
  var j = 0
  while j < 12 {
    const k = j
    t = t + sum_to(j) + twice(fn(y: I64) -> I64 { return y + k }, j)
    j = j + 1
  }
  const doubled = list_map<I64, I64>([t, j], fn(y: I64) -> I64 { return y * 2 })
  print(text_of_int(doubled[0] + doubled[1]))
}
";

#[test]
fn every_step_limit_from_1_to_300_agrees_on_calls_and_loops() {
    let ws = workspace(&[("t.rift", &program(CALLS_AND_LOOPS))]);
    let mut stopped = 0;
    for limit in 1..=300 {
        let o = agree_ws(&ws, Some(limit), &format!("step limit {limit}"));
        if o.result.is_err() {
            stopped += 1;
        }
    }
    let o = agree_ws(&ws, None, "no step limit");
    assert_eq!(o.result, Ok("Unit".into()));
    assert!(o.steps > 100 && o.steps < 300, "{} steps", o.steps);
    // A limit stops the run when the run counts more steps than the limit.
    assert_eq!(stopped, o.steps - 1);
}

#[test]
fn an_error_in_a_function_value_inside_list_map_agrees() {
    let src = program(
        "function divide_all(xs: List<I64>, d: I64) -> List<I64>
{
  return list_map<I64, I64>(xs, fn(x: I64) -> I64 { return 100 / (x - d) })
}

function main() -> Unit
effects { io }
{
  print(text_of_int(list_length<I64>(divide_all([1, 2, 3], 0))))
  print(text_of_int(list_length<I64>(divide_all([1, 2, 3], 2))))
}
",
    );
    let o = agree(&src, None);
    assert_eq!(o.output, "3\n");
    assert_eq!(message(&o), "division by zero");
    let frames: Vec<&str> = o
        .result
        .as_ref()
        .unwrap_err()
        .frames
        .iter()
        .map(|f| f.0.as_str())
        .collect();
    assert_eq!(frames.len(), 4, "{frames:?}");
    assert!(frames[1].ends_with("list_map"), "{frames:?}");
    assert_eq!(&frames[2..], ["t.divide_all", "t.main"]);
}

/// A program with effects whose results differ between runs.
const DICE: &str = "function roll(n: I64) -> I64
effects { random }
{
  var total = 0
  var i = 0
  while i < n {
    total = total + random_below(6) + 1
    i = i + 1
  }
  return total
}

function main() -> Unit
effects { io, random, clock }
{
  const t = now_ms()
  print(text_of_int(roll(5)) + \" \" + text_of_int(roll(3)))
  if now_ms() < t {
    print(\"the clock went back\")
  }
}
";

/// Records a run in `record` mode and replays it in `replay` mode.
fn record_and_replay(record: Native, replay: Native) {
    let ws = workspace(&[("t.rift", &program(DICE))]);
    let entry = vm::find_entry(&ws, None).unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    let (recorded, steps) = run_with(&ws, record, None, &mut host);
    let trace = Trace {
        returned: None,
        entry: ws.qualified_name(entry),
        program: String::new(),
        entries: host.recorded.take().unwrap(),
    };
    drop(host);
    let mut again = Vec::new();
    let mut host = ReplayHost::new(&mut again, trace.clone());
    let (replayed, replay_steps) = run_with(&ws, replay, None, &mut host);
    assert_eq!(host.divergence, None);
    assert_eq!(host.matched(), trace.entries.len());
    assert_eq!(trace.entries.len(), 11);
    drop(host);
    assert_eq!(recorded, replayed);
    assert_eq!(steps, replay_steps);
    assert_eq!(out, again);
}

#[test]
fn a_run_recorded_in_the_interpreter_replays_as_machine_code() {
    record_and_replay(Native::Off, Native::Functions);
}

#[test]
fn a_run_recorded_as_machine_code_replays_in_the_interpreter() {
    record_and_replay(Native::Functions, Native::Off);
}

#[test]
fn a_failing_question_mark_in_an_argument_list_agrees() {
    let src = program(
        "function g(x: I64) -> Result<I64, Text> {
  if x > 2 {
    return Err(\"too big\")
  }
  return Ok(x)
}

function f(xs: List<I64>, s: Text, n: I64) -> I64 {
  return list_length<I64>(xs) + text_length(s) + n
}

function h(x: I64) -> Result<I64, Text> {
  const xs = [x, x, x]
  return Ok(f(xs, \"ab\" + text_of_int(x), g(x)?))
}

function main() -> Unit
effects { io }
{
  match h(1) {
    Ok(v) => print(text_of_int(v))
    Err(e) => print(e)
  }
  match h(5) {
    Ok(v) => print(text_of_int(v))
    Err(e) => print(e)
  }
}
",
    );
    let o = agree(&src, None);
    assert_eq!(o.output, "7\ntoo big\n");
}

#[test]
fn a_failing_question_mark_on_the_path_to_ensures_checks_agrees() {
    let src = program(
        "function g(x: I64) -> Result<I64, Text> {
  if x > 2 {
    return Err(\"too big\")
  }
  return Ok(x)
}

function f(a: I64, b: I64) -> I64 {
  return a + b
}

function h(x: I64) -> Result<I64, Text>
ensures x < 4
{
  return Ok(f(x, g(x)?))
}

function main() -> Unit
effects { io }
{
  match h(1) {
    Ok(v) => print(text_of_int(v))
    Err(e) => print(e)
  }
  match h(3) {
    Ok(v) => print(text_of_int(v))
    Err(e) => print(e)
  }
  match h(4) {
    Ok(v) => print(text_of_int(v))
    Err(e) => print(e)
  }
}
",
    );
    let o = agree(&src, None);
    assert_eq!(o.output, "2\ntoo big\n");
    assert!(message(&o).contains("ensures"), "{}", message(&o));
}

/// The last `Err` of each program, as the run reports it.
fn last_error_report(src: &str, native: Native) -> (Result<String, Failure>, String) {
    let ws = workspace(&[("app.rift", src)]);
    let entry = vm::find_entry(&ws, None).unwrap();
    let mut host = LiveHost::new(std::io::sink(), false);
    let (result, path) =
        vm::run_with_error_path(&ws, entry, Vec::new(), &mut host, limits(native, None));
    let result = match result {
        Ok(v) => Ok(format!("{v:?}")),
        Err(trap) => Err(failure(&ws, trap)),
    };
    let report = path.map_or("none".to_string(), |p| {
        rift::report::last_error(&ws, &p).to_string()
    });
    (result, report)
}

#[test]
fn the_last_error_report_agrees() {
    let deep = "module app

function parse(n: I64) -> Result<I64, Text> {
  if n > 2 {
    return Err(\"too big\")
  }
  return Ok(n)
}

function load(n: I64) -> Result<I64, Text> {
  const v = parse(n)?
  return Ok(v)
}

function run(n: I64) -> Result<I64, Text> {
  const v = load(n)?
  return Ok(v)
}

function main() -> Unit {
  match run(5) {
    Ok(v) => {
    }
    Err(m) => {
      const z = 1 / (text_length(m) - 7)
    }
  }
}
";
    let mut chain = String::from(
        "module app

function f0(n: I64) -> Result<I64, Text> {
  if n > 0 {
    return Err(\"deep\")
  }
  return Ok(n)
}
",
    );
    for i in 1..=100 {
        chain.push_str(&format!(
            "\nfunction f{i}(n: I64) -> Result<I64, Text> {{\n  const v = f{}(n)?\n  return Ok(v)\n}}\n",
            i - 1
        ));
    }
    chain.push_str(
        "\nfunction main() -> Unit {\n  match f100(1) {\n    Ok(v) => {\n    }\n    Err(m) => {\n      const z = 1 / (text_length(m) - 4)\n    }\n  }\n}\n",
    );
    let built_in = "module app

function load() -> Result<I64, Text> {
  const j = json_parse(\"{\")?
  return Ok(1)
}

function main() -> Unit {
  match load() {
    Ok(v) => {
    }
    Err(m) => {
      const z = 1 / 0
    }
  }
}
";
    for src in [deep, chain.as_str(), built_in] {
        let interpreted = last_error_report(src, Native::Off);
        let compiled = last_error_report(src, Native::Functions);
        assert_eq!(interpreted, compiled, "{src}");
        assert!(interpreted.0.is_err());
        assert_ne!(interpreted.1, "none", "{src}");
    }
}

/// A host whose every effect panics.
struct Panics;

impl Host for Panics {
    fn effect(&mut self, name: &str, _args: &[Value]) -> Result<Value, String> {
        panic!("the host cannot perform {name}");
    }
}

/// Runs `src` with the `Panics` host and returns the panic's message.
fn panic_message(src: &str, native: Native) -> String {
    let ws = workspace(&[("t.rift", src)]);
    let entry = vm::find_entry(&ws, None).unwrap();
    let payload = catch_unwind(AssertUnwindSafe(|| {
        vm::run(&ws, entry, Vec::new(), &mut Panics, limits(native, None))
    }))
    .expect_err("the run panics");
    match payload.downcast::<String>() {
        Ok(m) => *m,
        Err(p) => p
            .downcast::<&str>()
            .map(|m| m.to_string())
            .unwrap_or_default(),
    }
}

#[test]
fn a_panic_in_an_instruction_reaches_the_caller_of_the_run() {
    let direct = program(
        "function say(n: I64) -> Unit
effects { io }
{
  if n == 0 {
    print(\"zero\")
    return
  }
  say(n - 1)
}

function main() -> Unit
effects { io }
{
  say(3)
}
",
    );
    let through_a_value = program(
        "function main() -> Unit
effects { io }
{
  const xs = list_map<I64, Unit>([1, 2], fn(x: I64) -> Unit effects { io } { print(text_of_int(x)) })
}
",
    );
    for src in [direct, through_a_value] {
        for native in [Native::Off, Native::Functions] {
            assert_eq!(
                panic_message(&src, native),
                "the host cannot perform print",
                "{native:?}"
            );
        }
    }
    // A run after the panic works.
    let o = agree(&recursion(10), None);
    assert_eq!(o.output, "10\n");
}

#[test]
fn rift_run_takes_the_native_mode_and_refuses_the_old_flag() {
    let path = manifest("bench/lang/rift/fib.rift");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .arg("run")
            .args(args)
            .arg(&path)
            .env_remove("RIFT_NATIVE")
            .output()
            .unwrap()
    };
    let outputs: Vec<_> = ["off", "loops", "functions", "tir", "typed"]
        .into_iter()
        .map(|mode| run(&["--native", mode]))
        .collect();
    for out in &outputs {
        assert!(out.status.success());
        assert_eq!(out.stdout, outputs[0].stdout);
    }
    let bad = run(&["--native", "fast"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&bad.stderr)
            .contains("--native takes off, loops, functions, tir, or typed"),
    );
    let old = run(&["--no-native"]);
    assert_eq!(old.status.code(), Some(2));
}

#[test]
fn a_run_builds_function_code_only_for_the_functions_it_calls() {
    let ws = workspace(&[(
        "t.rift",
        &program(
            "function used(n: I64) -> I64
{
  return n + 1
}

function unused(n: I64) -> I64
{
  return n - 1
}

function main() -> Unit
effects { io }
{
  print(text_of_int(used(1)))
}
",
        ),
    )]);
    let built = |name: &str| {
        let id = ws.lookup("t", name).unwrap();
        let chunk = ws.chunk_ref(id).unwrap();
        chunk.func_code.get().map(|code| code.is_some())
    };
    assert_eq!(run_mode(&ws, Native::Loops, None).output, "2\n");
    assert_eq!(built("main"), None);
    assert_eq!(run_mode(&ws, Native::Functions, None).output, "2\n");
    let expected = if cfg!(all(target_arch = "aarch64", target_os = "macos")) {
        Some(true)
    } else {
        None
    };
    assert_eq!(built("main"), expected);
    assert_eq!(built("used"), expected);
    assert_eq!(built("unused"), None);
}

// Plan 037: the typed number instructions run as inline machine code in function code.

/// Asserts that function `name` of module `t` has an instruction for which `test` holds.
fn has_op(ws: &Workspace, name: &str, what: &str, test: impl Fn(&rift::compile::Op) -> bool) {
    let id = ws
        .lookup("t", name)
        .expect("the program defines the function");
    let code = &ws.chunk_ref(id).expect("the function has a body").code;
    assert!(code.iter().any(test), "`{name}` has no {what}: {code:#?}");
}

/// `main` calls `h`, which calls `g`, which calls `f`, where `f` computes `expr` from
/// its parameters `a` and `b`. The first call gives a result; the second stops.
fn three_deep(expr: &str, normal: (&str, &str), failing: (&str, &str)) -> String {
    program(&format!(
        "function f(a: I64, b: I64) -> I64 {{
  const r = {expr}
  return r
}}

function g(a: I64, b: I64) -> I64 {{
  return f(a, b)
}}

function h(a: I64, b: I64) -> I64 {{
  return g(a, b)
}}

function main() -> Unit
effects {{ io }}
{{
  const min = 0 - 9223372036854775807 - 1
  print(text_of_int(h({}, {})))
  print(text_of_int(h({}, {})))
}}
",
        normal.0, normal.1, failing.0, failing.1
    ))
}

/// An expression of `f`, the arguments of a call that returns, the arguments of a call
/// that stops, the error, and the operator of the `I64Bin` (`None` for `I64Neg`).
type Case<'a> = (
    &'a str,
    (&'a str, &'a str),
    (&'a str, &'a str),
    String,
    Option<rift::compile::Arith>,
);

#[test]
fn each_failing_i64_instruction_stops_with_the_same_error_three_calls_deep() {
    use rift::compile::{Arith, Op};
    let overflow =
        |sym: &str| format!("integer overflow: the result of `{sym}` does not fit in I64");
    let zero = || "division by zero".to_string();
    let max = "9223372036854775807";
    let cases: Vec<Case> = vec![
        (
            "a + b",
            ("3", "4"),
            (max, "1"),
            overflow("+"),
            Some(Arith::Add),
        ),
        (
            "a + 1",
            ("3", "4"),
            (max, "0"),
            overflow("+"),
            Some(Arith::Add),
        ),
        (
            "1 + a",
            ("3", "4"),
            (max, "0"),
            overflow("+"),
            Some(Arith::Add),
        ),
        (
            "a - b",
            ("3", "4"),
            ("min", "1"),
            overflow("-"),
            Some(Arith::Sub),
        ),
        (
            "a - 1",
            ("3", "4"),
            ("min", "0"),
            overflow("-"),
            Some(Arith::Sub),
        ),
        (
            "0 - a",
            ("3", "4"),
            ("min", "0"),
            overflow("-"),
            Some(Arith::Sub),
        ),
        (
            "a * b",
            ("-3", "4"),
            ("min", "-1"),
            overflow("*"),
            Some(Arith::Mul),
        ),
        (
            "a * 2",
            ("-3", "4"),
            ("4611686018427387904", "0"),
            overflow("*"),
            Some(Arith::Mul),
        ),
        (
            "3 * a",
            ("-3", "4"),
            ("min", "0"),
            overflow("*"),
            Some(Arith::Mul),
        ),
        ("a / b", ("-7", "2"), ("5", "0"), zero(), Some(Arith::Div)),
        ("a / 0", ("0", "4"), ("5", "0"), zero(), Some(Arith::Div)),
        ("a % b", ("-7", "2"), ("5", "0"), zero(), Some(Arith::Rem)),
        ("a % 0", ("0", "4"), ("5", "0"), zero(), Some(Arith::Rem)),
        (
            "a / b",
            ("7", "-1"),
            ("min", "-1"),
            overflow("/"),
            Some(Arith::Div),
        ),
        (
            "a / -1",
            ("7", "0"),
            ("min", "0"),
            overflow("/"),
            Some(Arith::Div),
        ),
        (
            "a % b",
            ("7", "-1"),
            ("min", "-1"),
            overflow("%"),
            Some(Arith::Rem),
        ),
        (
            "a % -1",
            ("7", "0"),
            ("min", "0"),
            overflow("%"),
            Some(Arith::Rem),
        ),
        ("-a", ("3", "4"), ("min", "0"), overflow("-"), None),
        ("-(a + b)", ("3", "4"), ("min", "0"), overflow("-"), None),
    ];
    for (expr, normal, failing, error, arith) in cases {
        let src = three_deep(expr, normal, failing);
        let ws = workspace(&[("t.rift", &src)]);
        // The compiler keeps a division by a constant on the operand stack. A constant 0
        // stops the first call too.
        let by_constant = (expr.contains('/') || expr.contains('%')) && !expr.ends_with('b');
        let by_zero = expr.ends_with(" 0");
        match arith {
            _ if by_constant => {}
            Some(arith) => has_op(
                &ws,
                "f",
                "I64Bin",
                |op| matches!(*op, Op::I64Bin { op, .. } if op == arith),
            ),
            None => has_op(&ws, "f", "I64Neg", |op| matches!(op, Op::I64Neg { .. })),
        }
        let o = agree_ws(&ws, None, &src);
        assert_eq!(message(&o), error, "{expr}");
        let printed = if by_zero { 0 } else { 1 };
        assert_eq!(o.output.lines().count(), printed, "{expr}");
        let f = o.result.as_ref().unwrap_err();
        let names: Vec<&str> = f.frames.iter().map(|f| f.0.as_str()).collect();
        assert_eq!(names, ["t.f", "t.g", "t.h", "t.main"], "{expr}");
    }
}

#[test]
fn every_i64_instruction_gives_the_same_results_from_slots_and_constants() {
    use rift::compile::Op;
    let src = program(
        "function f(a: I64, b: I64) -> I64 {
  var s = a + b
  s = s * 3 - b
  var t = 7 - a
  t = t * b + s % 5
  var q = s / 2
  q = 100 / b + q
  var r = -a
  r = -r - t
  var m = a
  m = 12
  var n = m
  if a < b {
    n = n + 1
  }
  if a <= 3 {
    n = n + 10
  }
  if 3 > b {
    n = n + 100
  }
  if a >= b {
    n = n + 1000
  }
  if a == 5 {
    n = n + 10000
  }
  if b != a {
    n = n + 100000
  }
  return s + t + q + r + n
}

function main() -> Unit
effects { io }
{
  var i = 0 - 6
  while i < 7 {
    var j = 0 - 5
    while j < 6 {
      if j != 0 {
        print(text_of_int(f(i, j)))
      }
      j = j + 1
    }
    i = i + 1
  }
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    has_op(&ws, "f", "JumpUnlessI64L", |op| {
        matches!(op, Op::JumpUnlessI64L { .. })
    });
    has_op(&ws, "f", "MoveNum", |op| matches!(op, Op::MoveNum { .. }));
    let o = agree_ws(&ws, None, &src);
    assert_eq!(o.result, Ok("Unit".into()));
    assert_eq!(o.output.lines().count(), 13 * 10);
}

#[test]
fn every_f64_instruction_gives_the_same_results_with_nan_infinity_and_negative_zero() {
    use rift::compile::Op;
    let src = program(
        "function relations(x: F64, y: F64) -> I64 {
  var n = 0
  if x < y {
    n = n + 1
  }
  if x <= y {
    n = n + 2
  }
  if x > y {
    n = n + 4
  }
  if x >= y {
    n = n + 8
  }
  if x == y {
    n = n + 16
  }
  if x != y {
    n = n + 32
  }
  if x < 1.0 {
    n = n + 64
  }
  if 1.0 >= y {
    n = n + 128
  }
  return n
}

function arith(a: F64, b: F64) -> F64 {
  var s = a + b
  s = s * 2.5 - b
  var d = a / b
  d = 1.0 / d + d
  var r = a % b
  var m = -a
  m = -(m * b)
  var c = a
  c = 0.25
  var e = c
  return s + d + r + m + e
}

function main() -> Unit
effects { io }
{
  const nan = 0.0 / 0.0
  const inf = 1.0 / 0.0
  const values = [nan, inf, 0.0 - inf, 0.0, -0.0, 1.0, 2.0, -1.5]
  var i = 0
  while i < 8 {
    var j = 0
    while j < 8 {
      const x = values[i]
      const y = values[j]
      print(text_of_int(relations(x, y)) + \" \" + text_of_f64(arith(x, y)))
      j = j + 1
    }
    i = i + 1
  }
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    has_op(&ws, "relations", "JumpUnlessF64L", |op| {
        matches!(op, Op::JumpUnlessF64L { .. })
    });
    has_op(&ws, "arith", "F64Neg", |op| matches!(op, Op::F64Neg { .. }));
    has_op(&ws, "arith", "MoveNum", |op| {
        matches!(op, Op::MoveNum { .. })
    });
    let o = agree_ws(&ws, None, &src);
    assert_eq!(o.result, Ok("Unit".into()));
    assert_eq!(o.output.lines().count(), 64);
    // NaN on either side: every relation is false except `!=`.
    assert_eq!(o.output.lines().next().unwrap(), "32 NaN");
}

/// A function with `n` number locals that computes with the last ones.
fn many_locals(n: usize) -> String {
    let mut body = String::new();
    for i in 0..n {
        body.push_str(&format!("  var v{i} = x + {i}\n"));
    }
    let last = n - 1;
    let before = n - 2;
    format!(
        "function wide(x: I64) -> I64 {{
{body}  var s = v{last} * v{before} - v0
  s = s / 3 + v{last}
  if v{last} > v{before} {{
    s = s + 1
  }}
  var y = 0.5
  var z = y * 3.0
  if z > y {{
    s = s + 2
  }}
  return s
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(wide(5)))
  print(text_of_int(wide(9223372036854775807 - {n})))
}}
"
    )
}

#[test]
fn a_function_with_2_200_number_locals_agrees_on_its_last_ones() {
    use rift::compile::Op;
    let src = program(&many_locals(2200));
    let ws = workspace(&[("t.rift", &src)]);
    has_op(
        &ws,
        "wide",
        "I64Bin past slot 2100",
        |op| matches!(*op, Op::I64Bin { dst, .. } if dst > 2100),
    );
    let o = agree_ws(&ws, None, "2,200 locals");
    assert_eq!(o.output.lines().count(), 1);
    assert_eq!(
        message(&o),
        "integer overflow: the result of `*` does not fit in I64"
    );
}

/// `deep(n)` keeps 40 number locals live across a call of itself.
const DEEP_LOCALS: &str = "function deep(n: I64) -> I64 {
  if n == 0 {
    return 0
  }
  var a0 = n + 0
  var a1 = n + 1
  var a2 = n * 2
  var a3 = n - 3
  var a4 = a0 + a1
  var a5 = a1 + a2
  var a6 = a2 + a3
  var a7 = a3 + a4
  var a8 = a4 + a5
  var a9 = a5 + a6
  var a10 = a6 + a7
  var a11 = a7 + a8
  var a12 = a8 + a9
  var a13 = a9 + a10
  var a14 = a10 % 7
  var a15 = a11 / 3
  var a16 = -a12
  var a17 = a13 - a14
  var a18 = a14 * 2
  var a19 = a15 + a16
  var a20 = a16 + a17
  var a21 = a17 + a18
  var a22 = a18 + a19
  var a23 = a19 + a20
  var a24 = a20 + a21
  var a25 = a21 + a22
  var a26 = a22 + a23
  var a27 = a23 + a24
  var a28 = a24 + a25
  var a29 = a25 + a26
  var a30 = a26 + a27
  var a31 = a27 + a28
  var a32 = a28 + a29
  var a33 = a29 + a30
  var a34 = a30 + a31
  var a35 = a31 + a32
  var a36 = a32 + a33
  var a37 = a33 + a34
  var a38 = a34 + a35
  var a39 = a35 + a36
  var f = 0.5
  f = f * 3.0
  const below = deep(n - 1)
  var s = below % 1000003 + a0 + a1 + a2 + a3 + a4 + a5 + a6 + a7 + a8 + a9
  s = s + a10 + a11 + a12 + a13 + a14 + a15 + a16 + a17 + a18 + a19
  s = s + a20 + a21 + a22 + a23 + a24 + a25 + a26 + a27 + a28 + a29
  s = s + a30 + a31 + a32 + a33 + a34 + a35 + a36 + a37 + a38 + a39
  if f > 1.0 {
    s = s + 1
  }
  return s
}
";

#[test]
fn number_locals_live_across_50_000_nested_calls_agree() {
    let src = program(&format!(
        "{DEEP_LOCALS}
function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(deep(50000)))
  print(text_of_int(deep(10)))
}}
"
    ));
    let o = agree(&src, None);
    assert_eq!(o.result, Ok("Unit".into()));
    assert_eq!(o.output.lines().count(), 2);
}

/// `outer` calls `apply`, which calls a function value, which calls `list_map` with a
/// lambda that calls `deep`. The stack grows while the number locals of `outer` and
/// `apply` wait below.
const THROUGH_VALUES: &str = "function apply(f: fn(I64) -> I64, x: I64) -> I64 {
  var before = x * 3
  const r = f(x)
  var after = before + r
  after = after - x
  return after
}

function outer(n: I64) -> I64 {
  var x = n * 2
  var y = x + 7
  const r = apply(fn(v: I64) -> I64 {
    var w = v + 1
    const ys = list_map<I64, I64>([w, v], fn(u: I64) -> I64 {
      var z = u * 5
      z = z + deep(u)
      return z
    })
    return ys[0] + ys[1] + w
  }, x)
  var t = x + y
  t = t + r
  return t
}
";

#[test]
fn number_locals_around_function_values_and_a_prelude_function_agree() {
    use rift::compile::Op;
    let src = program(&format!(
        "{DEEP_LOCALS}
{THROUGH_VALUES}
function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(outer(2000)))
  print(text_of_int(outer(3)))
  print(text_of_int(outer(9223372036854775807 / 2)))
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    has_op(&ws, "apply", "CallValue", |op| {
        matches!(op, Op::CallValue(_))
    });
    let o = agree_ws(&ws, None, &src);
    assert_eq!(o.output.lines().count(), 2);
    assert_eq!(
        message(&o),
        "integer overflow: the result of `+` does not fit in I64"
    );
}

/// A number loop between inline arithmetic before and after it.
const AROUND_A_LOOP: &str = "function looped(n: I64) -> I64 {
  var a = n * 2
  var b = a - 1
  var i = 0
  var s = 0
  while i < n {
    s = s + i * b
    i = i + 1
  }
  var c = s % 1000 + a
  c = c - b
  return c
}
";

#[test]
fn a_number_loop_between_inline_instructions_agrees() {
    use rift::compile::Op;
    let src = program(&format!(
        "{AROUND_A_LOOP}
function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(looped(1000)))
  print(text_of_int(looped(0)))
  print(text_of_int(looped(4611686018427387904)))
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    has_op(&ws, "looped", "JumpNative", |op| {
        matches!(op, Op::JumpNative(_))
    });
    let o = agree_ws(&ws, None, &src);
    assert_eq!(o.output.lines().count(), 2);
    assert_eq!(
        message(&o),
        "integer overflow: the result of `*` does not fit in I64"
    );
}

#[test]
fn every_step_limit_from_1_to_300_agrees_on_inline_number_instructions() {
    let src = program(&format!(
        "{DEEP_LOCALS}
{THROUGH_VALUES}
{AROUND_A_LOOP}
function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(deep(150)))
  print(text_of_int(outer(4)))
  print(text_of_int(looped(30)))
  const x = 0.0 / 0.0
  if x < 1.0 {{
    print(\"less\")
  }}
  print(text_of_int(looped(9223372036854775807)))
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    let mut stopped = 0;
    for limit in 1..=300 {
        let o = agree_ws(&ws, Some(limit), &format!("step limit {limit}"));
        if message(&o).starts_with("the program ran more than") {
            stopped += 1;
        }
    }
    let o = agree_ws(&ws, None, "no step limit");
    assert_eq!(
        message(&o),
        "integer overflow: the result of `*` does not fit in I64"
    );
    assert!(o.steps > 200 && o.steps < 300, "{} steps", o.steps);
    // A limit stops the run when the run counts more steps than the limit.
    assert_eq!(stopped, o.steps - 1);
}

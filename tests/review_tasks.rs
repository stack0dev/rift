//! Review of tasks (plan 075): the checker's rules for `spawn`, `Task<T>`, and `wait`,
//! with their diagnostics and repairs; the step limit and the depth limit in and around
//! tasks in the `off`, `tir`, and `typed` modes, which must agree on output, result, and
//! steps at every limit; the steps a `spawn` and a `wait` cost; live allocations at
//! every step limit and the references a `spawn` adds; and 2,000 generated programs that
//! spawn the functions of `common::numbers::generated_owned_program` and wait for them
//! in a random order.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::*;
use common::numbers::{Rng, SEED};
use common::owned::qualifies;
use common::{codes, diags, repair_fixes};
use counting::live;
use rift::host::LiveHost;
use rift::store::Workspace;
use rift::value::{Fields, Value};
use rift::vm::{self, Native};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

/// Runs `main` of `ws` in every mode with `max_steps`, checks that the runs agree and
/// that runs on 2 and 8 threads agree with them (`assert_parallel_agrees`), and returns
/// the outcome.
fn agree_in_every_mode(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let main = vm::find_entry(ws, None).expect("the program has a main");
    let (off, _) = run_entry(ws, main, Vec::new(), Native::Off, max_steps);
    for mode in [Native::Tir, Native::Typed] {
        let (o, stats) = run_entry(ws, main, Vec::new(), mode, max_steps);
        assert_eq!(off, o, "{mode:?} differs from off at {max_steps:?}: {what}");
        assert!(
            stats.entry_typed,
            "{mode:?} did not run `main` typed: {what}"
        );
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

/// Runs `main` of `ws` in `mode` with `max_steps` twice, then twice more, and checks that
/// the live allocations after the first two runs are those after the last two.
fn no_leak(ws: &Workspace, mode: Native, max_steps: Option<u64>, what: &str) {
    let main = vm::find_entry(ws, None).unwrap();
    let run = || {
        run_entry(ws, main, Vec::new(), mode, max_steps);
    };
    run();
    run();
    let before = live();
    run();
    run();
    assert_eq!(
        live(),
        before,
        "{what}: {mode:?} with limit {max_steps:?} leaks"
    );
}

/// A program that spawns, waits, fails in a task, loops in a task, and holds owned values
/// in the frames of a task that fails.
const MIXED: &str = "type P = record {
  n: I64
  t: Text
}

function count(n: I64) -> I64 {
  var i = 0
  var s = 0
  while i < n {
    s = s + i
    i = i + 1
  }
  return s
}

function holder(p: P, items: List<Text>) -> I64 {
  const q = P { ..p, t: p.t + \"!\" }
  const more = list_push<Text>(items, q.t)
  return list_length<Text>(more) / (q.n - q.n)
}

function label(p: P) -> Text {
  return p.t + text_of_int(count(p.n))
}

function main() -> Unit
effects { io }
{
  const p = P { n: 6, t: \"p\" }
  const items = [\"a\", \"b\"]
  const a = spawn count(10)
  const b = spawn holder(p, items)
  const c = spawn label(p)
  print(text_of_int(wait<I64>(a)))
  print(wait<Text>(c) + items[0] + p.t)
  const d = spawn holder(P { n: 1, t: \"q\" }, [])
  var tasks: List<Task<I64>> = []
  for n in list_range(0, 4) {
    tasks = list_push<Task<I64>>(tasks, spawn count(n))
  }
  var s = 0
  for t in tasks {
    s = s + wait<I64>(t)
  }
  print(text_of_int(s))
  print(text_of_int(wait<I64>(b)))
}
";

#[test]
fn every_step_limit_from_1_to_400_agrees_on_spawns_waits_failures_and_loops_in_tasks() {
    let ws = workspace(&[("t.rift", &program(MIXED))]);
    assert_eq!(qualifies(&ws, "main"), Ok(()));
    let o = agree_in_every_mode(&ws, None, "no limit");
    assert_eq!(o.output, "45\np15ap\n4\n");
    assert_eq!(message(&o), "division by zero");
    assert!(o.steps < 400, "{} steps", o.steps);
    let mut stopped_by_limit = 0;
    for limit in 1..=400 {
        let o = agree_in_every_mode(&ws, Some(limit), &format!("limit {limit}"));
        if let Err(f) = &o.result
            && f.message.starts_with("the program ran more than")
        {
            stopped_by_limit += 1;
        }
    }
    // The step limit stops the run inside the tasks too: it is not held in a task.
    assert_eq!(stopped_by_limit, o.steps - 1);
}

#[test]
fn no_run_of_the_mixed_program_leaks_at_any_step_limit() {
    let ws = workspace(&[("t.rift", &program(MIXED))]);
    for mode in MODES {
        no_leak(&ws, mode, None, "no limit");
        for limit in (1..=300).step_by(7) {
            no_leak(&ws, mode, Some(limit), &format!("limit {limit}"));
        }
    }
}

#[test]
fn tasks_dropped_unwaited_finished_and_failed_free_what_they_hold() {
    let src = program(
        "type Node = record {
  label: Text
  next: List<Node>
}

function chain(n: I64) -> Node {
  var node = Node { label: \"end\", next: [] }
  var i = 0
  while i < n {
    node = Node { label: \"n\" + text_of_int(i), next: [node] }
    i = i + 1
  }
  return node
}

function fail_holding(n: I64) -> Node {
  const node = chain(n)
  const z = n - n
  if 1 / z == 0 {
    return node
  }
  return node
}

function main() -> Unit
effects { io }
{
  const a = spawn chain(50)
  const b = spawn fail_holding(30)
  const c = spawn chain(3)
  print(wait<Node>(c).label)
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let o = agree_in_every_mode(&ws, None, "unwaited");
    assert_eq!(o.output, "n2\n");
    assert_eq!(o.result, Ok("Unit".into()));
    for mode in MODES {
        no_leak(&ws, mode, None, "unwaited tasks");
    }
}

#[test]
fn the_depth_limit_inside_a_task_is_held_in_the_task_and_shows_at_wait() {
    let src = program(
        "function down(n: I64) -> I64 {
  if n == 0 {
    return 0
  }
  return down(n - 1) + 1
}

function main() -> Unit
effects { io }
{
  const t = spawn down(200000)
  print(\"spawned\")
  const u = spawn down(10)
  print(text_of_int(wait<I64>(u)))
  print(text_of_int(wait<I64>(t)))
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let o = agree_in_every_mode(&ws, None, "depth");
    assert_eq!(o.output, "spawned\n10\n");
    let f = o.result.as_ref().expect_err("the run stops at the wait");
    assert!(f.message.starts_with("stack overflow"), "{}", f.message);
    // The innermost frames, the frames left out, and the outermost: the task's last
    // frames, the `spawn`, and `main` at the `wait`.
    assert_eq!(f.frames.len(), 40);
    assert!(f.omitted > 0);
    let last: Vec<&str> = f.frames[36..].iter().map(|f| f.0.as_str()).collect();
    assert_eq!(last, ["t.down", "t.down", "t.main", "t.main"]);
    assert_eq!(spawn_lines(&ws, None, "depth"), Some(vec![38]));
}

#[test]
fn a_spawn_and_its_wait_cost_the_steps_of_the_call_and_one_step() {
    let call = program(
        "function add(a: I64, b: I64) -> I64 {
  return a + b
}

function main() -> Unit {
  const n = add(1, 2)
}
",
    );
    let spawned = program(
        "function add(a: I64, b: I64) -> I64 {
  return a + b
}

function main() -> Unit {
  const n = wait<I64>(spawn add(1, 2))
}
",
    );
    let steps = |src: &str| {
        let ws = workspace(&[("t.rift", src)]);
        agree_in_every_mode(&ws, None, src).steps
    };
    assert_eq!(steps(&spawned), steps(&call) + 1);
}

#[test]
fn a_spawn_of_a_parameter_used_again_adds_one_reference_and_the_counts_come_back() {
    let src = program(
        "type P = record {
  n: I64
  t: Text
}

function size(p: P) -> I64 {
  return p.n + text_length(p.t)
}

function twice(p: P) -> I64 {
  const t = spawn size(p)
  return wait<I64>(t) + size(p)
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let id = ws.lookup("t", "twice").unwrap();
    let form = format!("{}", ws.typed(id).unwrap());
    assert_eq!(form.matches("dup").count(), 1, "{form}");
    let p = Value::Record(Fields::from(vec![Value::Int(2), Value::text("ab")]));
    let start = p.count();
    for mode in MODES {
        let (o, _) = run_entry(&ws, id, vec![p.clone()], mode, None);
        assert_eq!(o.result, Ok("Int(8)".into()), "{mode:?}");
        assert_eq!(p.count(), start, "{mode:?}");
    }
}

/// The code of each diagnostic of `src`, in order, with the lints.
fn all_codes(src: &str) -> Vec<&'static str> {
    codes(&program(src))
}

const DIVIDE: &str = "function divide(a: I64, b: I64) -> I64 {
  return a / b
}
";

#[test]
fn a_task_type_is_allowed_wherever_a_value_may_be() {
    // Plan 092: these were `TSK001` before.
    let allowed_types = [
        // A function's result.
        "function f() -> Task<I64> {\n  return spawn divide(1, 1)\n}\n",
        // A record field, a case's value, and a nominal type.
        "type R = record {\n  t: Task<I64>\n}\n",
        "type U = union {\n  Has(Task<I64>)\n}\n",
        "type N = nominal Task<I64>\n",
        // A map's key and value.
        "function f(m: Map<Text, Task<I64>>) -> I64 {\n  return 0\n}\n",
        // A type argument other than a list's.
        "function f(o: Option<Task<I64>>) -> I64 {\n  return 0\n}\n",
        "function f(l: List<List<Task<I64>>>) -> I64 {\n  return 0\n}\n",
        "function id<T>(x: T) -> T {\n  return x\n}\n\nfunction f() -> I64 {\n  const t = id<Task<I64>>(spawn divide(1, 1))\n  return 0\n}\n",
        "function f() -> I64 {\n  const o = Some(spawn divide(1, 1))\n  return 0\n}\n",
        // A captured variable of a function value, and a function value's parameter.
        "function f() -> I64 {\n  const t = spawn divide(1, 1)\n  const g = fn() -> I64 {\n    return wait<I64>(t)\n  }\n  return g()\n}\n",
        "function f() -> I64 {\n  const g = fn(t: Task<I64>) -> I64 {\n    return wait<I64>(t)\n  }\n  return 0\n}\n",
        // A local's written type that nests a task.
        "function f() -> I64 {\n  const t: Option<Task<I64>> = None\n  return 0\n}\n",
    ];
    for body in allowed_types {
        let found = all_codes(&format!("{DIVIDE}{body}"));
        let errors: Vec<&str> = found
            .into_iter()
            .filter(|c| !c.starts_with("LNT"))
            .collect();
        assert_eq!(errors, Vec::<&str>::new(), "{body}");
    }
    let allowed = "function f(t: Task<I64>, ts: List<Task<I64>>) -> I64 {
  var all: List<Task<I64>> = list_push<Task<I64>>(ts, t)
  all = list_concat<Task<I64>>(all, [spawn divide(4, 2)])
  var s = 0
  for x in list_reverse<Task<I64>>(all) {
    s = s + wait<I64>(x)
  }
  return s + wait<I64>(all[0])
}
";
    assert_eq!(all_codes(&format!("{DIVIDE}{allowed}")), Vec::<&str>::new());
}

#[test]
fn a_task_cannot_be_compared_ordered_a_map_key_or_printed() {
    let compared = "function f(a: Task<I64>, b: Task<I64>) -> Bool {\n  return a == b\n}\n";
    assert_eq!(all_codes(compared), ["TYP008"]);
    let sorted = "function f(ts: List<Task<I64>>) -> List<Task<I64>> {\n  return list_sort<Task<I64>>(ts)\n}\n";
    assert!(all_codes(sorted).contains(&"TYP014"));
    let contains = "function f(ts: List<Task<I64>>, t: Task<I64>) -> Bool {\n  return list_contains<Task<I64>>(ts, t)\n}\n";
    assert!(all_codes(contains).contains(&"TYP014"));
    let key = "function f(m: Map<Task<I64>, I64>) -> I64 {\n  return 0\n}\n";
    assert!(all_codes(key).contains(&"TYP013"));
}

#[test]
fn spawn_refuses_a_function_value_a_constructor_a_prelude_extern_and_a_spread_function() {
    let cases = [
        (
            "function f(g: fn(I64) -> I64) -> I64 {\n  const t = spawn g(1)\n  return wait<I64>(t)\n}\n",
            "TSK002",
        ),
        (
            "function f() -> I64 {\n  const t = spawn Some(1)\n  return 0\n}\n",
            "TSK002",
        ),
        (
            "function f() -> I64 {\n  const t = spawn text_length(\"ab\")\n  return wait<I64>(t)\n}\n",
            "TSK003",
        ),
        (
            "function each(xs: List<I64>, g: fn(I64) -> I64) -> I64\neffects { ..g }\n{\n  return g(xs[0])\n}\n\nfunction f() -> I64 {\n  const t = spawn each([1], fn(x: I64) -> I64 { return x })\n  return wait<I64>(t)\n}\n",
            "TSK004",
        ),
    ];
    for (body, code) in cases {
        let found = all_codes(body);
        assert!(found.contains(&code), "{body}: {found:?}");
    }
    assert_eq!(
        all_codes("function f() -> I64 {\n  const t = spawn 1\n  return 0\n}\n"),
        ["SYN001"]
    );
}

#[test]
fn spawn_needs_the_effects_of_the_function_and_the_repair_adds_them() {
    let src = program(
        "function say(t: Text) -> I64
effects { io }
{
  print(t)
  return 1
}

function f() -> I64 {
  const t = spawn say(\"x\")
  return wait<I64>(t)
}
",
    );
    let fixed = repair_fixes(&[("t.rift", &src)], "EFF001");
    assert!(
        fixed[0].1.contains("function f() -> I64\neffects { io }"),
        "{}",
        fixed[0].1
    );
    // A function that spawns only pure functions is pure.
    let pure =
        format!("{DIVIDE}function f() -> I64 {{\n  return wait<I64>(spawn divide(4, 2))\n}}\n");
    assert_eq!(all_codes(&pure), Vec::<&str>::new());
}

#[test]
fn a_task_that_is_never_waited_is_a_lint_whose_repair_adds_the_wait() {
    for body in [
        "function f() -> I64 {\n  const _ = spawn divide(1, 1)\n  return 0\n}\n",
        "function f() -> I64 {\n  const t = spawn divide(1, 1)\n  return 0\n}\n",
    ] {
        let src = program(&format!("{DIVIDE}{body}"));
        let found = diags(&src);
        let codes: Vec<&str> = found.iter().map(|d| d.code).collect();
        assert_eq!(codes, ["LNT006"], "{body}");
        let fixed = repair_fixes(&[("t.rift", &src)], "LNT006");
        assert!(fixed[0].1.contains("wait<I64>("), "{}", fixed[0].1);
        assert!(!codes_of(&fixed[0].1).contains(&"LNT006"), "{}", fixed[0].1);
    }
    // A `spawn` that stands alone is not a call: the statement keeps nothing.
    let alone = "function f() -> I64 {\n  spawn divide(1, 1)\n  return 0\n}\n";
    let src = program(&format!("{DIVIDE}{alone}"));
    let fixed = repair_fixes(&[("t.rift", &src)], "TYP011");
    assert!(
        fixed[0].1.contains("wait<I64>(spawn divide(1, 1))"),
        "{}",
        fixed[0].1
    );
}

fn codes_of(src: &str) -> Vec<&'static str> {
    codes(src)
}

#[test]
fn a_law_cannot_take_a_task_and_a_function_value_can() {
    let law =
        format!("{DIVIDE}law l(t: Task<I64>) {{\n  return wait<I64>(t) == wait<I64>(t)\n}}\n");
    assert!(all_codes(&law).contains(&"LAW004"), "{:?}", all_codes(&law));
    let value = format!(
        "{DIVIDE}function g(t: Task<I64>) -> I64 {{\n  return wait<I64>(t)\n}}\n\nfunction f() -> I64 {{\n  const h = g\n  return h(spawn divide(1, 1))\n}}\n"
    );
    assert_eq!(all_codes(&value), Vec::<&str>::new());
    // An example can spawn a pure function.
    let example = format!(
        "{DIVIDE}function g(t: Task<I64>) -> I64\nexample g(spawn divide(6, 2)) == 3\n{{\n  return wait<I64>(t)\n}}\n"
    );
    assert_eq!(all_codes(&example), Vec::<&str>::new());
}

/// A program that spawns the functions of `common::numbers::generated_owned_program`
/// from `main` and waits for them in a random order: some twice, some never, some
/// straight from the `spawn`.
fn generated_task_program(rng: Rng) -> (String, Rng) {
    let (src, mut rng) = common::numbers::generated_owned_program(rng);
    let main_at = src.find("function main()").expect("the program has a main");
    let mut out = src[..main_at].to_string();
    let mut finals = Vec::new();
    for line in src.lines() {
        if let Some(rest) = line.strip_prefix("function final_") {
            let name = &rest[..rest.find('(').unwrap()];
            let ty = rest[rest.find("-> ").unwrap() + 3..rest.rfind(" {").unwrap()].to_string();
            finals.push((name.to_string(), ty));
        }
    }
    let show = |ty: &str, e: &str| match ty {
        "I64" => format!("text_of_int({e})"),
        "F64" => format!("text_of_f64({e})"),
        "Text" => e.to_string(),
        _ => format!("text_of_int(list_length<I64>({e}))"),
    };
    let mut body = String::from("  const seed = [1, 2, 3]\n");
    for (name, ty) in &finals {
        body.push_str(&format!(
            "  const t_{name}: Task<{ty}> = spawn final_{name}(seed, \"s\")\n"
        ));
    }
    let mut order: Vec<usize> = (0..finals.len()).collect();
    for i in (1..order.len()).rev() {
        order.swap(i, rng.below(i as u64 + 1) as usize);
    }
    for i in order {
        let (name, ty) = &finals[i];
        let waited = format!("wait<{ty}>(t_{name})");
        match rng.below(6) {
            0 => body.push_str(&format!(
                "  const _ = list_length<Task<{ty}>>([t_{name}])\n"
            )),
            1 => body.push_str(&format!(
                "  print({} + \" \" + {})\n",
                show(ty, &waited),
                show(ty, &waited)
            )),
            2 => body.push_str(&format!(
                "  print({})\n",
                show(ty, &format!("wait<{ty}>(spawn final_{name}(seed, \"x\"))"))
            )),
            _ => body.push_str(&format!("  print({})\n", show(ty, &waited))),
        }
    }
    out.push_str(&format!(
        "function main() -> Unit\neffects {{ io }}\n{{\n{body}}}\n"
    ));
    (out, rng)
}

#[test]
fn generated_programs_that_spawn_and_wait_agree_in_every_mode() {
    let mut rng = Rng(SEED ^ 0x75);
    let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
    for n in 0..2000 {
        let (src, next) = generated_task_program(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        // A limit, as in `common::owned`: some loops build long texts.
        let o = agree_in_every_mode(&ws, Some(5000), &format!("program {n}:\n{src}"));
        match &o.result {
            Ok(_) => normal += 1,
            Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
            Err(_) => by_error += 1,
        }
        if n % 10 == 0 {
            let limit = o.steps / 2 + 1;
            agree_in_every_mode(&ws, Some(limit), &format!("program {n} at {limit}:\n{src}"));
        }
    }
    println!("ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}");
    assert!(normal >= 100 && by_limit >= 100 && by_error >= 100);
}

#[test]
fn a_task_whose_result_is_100_000_records_deep_drops_on_a_128_kb_stack() {
    // The counts of live allocations are per thread, so the whole test runs on the small
    // stack.
    let freed = std::thread::Builder::new()
        .stack_size(128 << 10)
        .spawn(|| {
            let before = live();
            let mut chain = Value::Unit;
            for i in 0..100_000 {
                chain = Value::Record(Fields::from(vec![Value::Int(i), chain]));
            }
            let task = Value::handle(rift::value::Task::done(chain));
            let shared = task.clone();
            assert_eq!(task.count(), Some(2));
            drop(shared);
            drop(task);
            live() == before
        })
        .unwrap()
        .join()
        .unwrap();
    assert!(freed, "the task's result was not freed");
}

/// A program whose tasks print: a task waited for, a task never waited, and a task that
/// a function spawns and leaves before it returns normally. A replay of a version whose
/// text in one task changed diverges in that task.
const PRINTS: &str = "function say(text: Text) -> I64
effects { io }
{
  print(text)
  return 1
}

function leave(text: Text) -> I64
effects { io }
{
  const t = spawn say(text)
  return 2
}

function main() -> Unit
effects { io }
{
  print(\"start\")
  const a = spawn say(\"A\")
  const b = spawn say(\"B\")
  print(text_of_int(leave(\"C\")))
  print(text_of_int(wait<I64>(a)))
  print(\"end\")
  if list_length<Task<I64>>([b]) == 1 {
    print(\"after\")
  }
}
";

/// Records a run of `ws` in `typed` mode and returns its trace.
fn recorded(ws: &Workspace) -> rift::host::Trace {
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    let main = vm::find_entry(ws, None).unwrap();
    let limits = vm::Limits {
        max_steps: None,
        native: Native::Typed,
        tasks: 1,
    };
    vm::run(ws, main, Vec::new(), &mut host, limits).unwrap();
    rift::host::Trace {
        entry: "t.main".into(),
        program: "p".into(),
        entries: host.recorded.take().unwrap(),
        waiting: false,
        stopped: None,
        returned: None,
    }
}

/// What a replay of `trace` against `ws` in `mode` gives: the output, the error with its
/// frames and lines of a spawn, and the effect at which the replay diverged.
type Replayed = (String, Option<(Failure, Vec<usize>)>, Option<usize>);

fn replayed(ws: &Workspace, trace: &rift::host::Trace, mode: Native) -> Replayed {
    let mut out = Vec::new();
    let mut host = rift::host::ReplayHost::new(&mut out, trace.clone());
    let main = vm::find_entry(ws, None).unwrap();
    let limits = vm::Limits {
        max_steps: None,
        native: mode,
        tasks: 1,
    };
    let r = vm::run(ws, main, Vec::new(), &mut host, limits);
    let at = host.divergence.as_ref().map(|d| d.at);
    drop(host);
    let r = r.err().map(|t| {
        let spawns = t.spawns.clone();
        (failure(ws, t), spawns)
    });
    (String::from_utf8(out).unwrap(), r, at)
}

#[test]
fn a_replay_that_diverges_inside_a_task_stops_the_run_at_the_effect_in_every_mode() {
    let ws = workspace(&[("t.rift", &program(PRINTS))]);
    let trace = recorded(&ws);
    for mode in MODES {
        let (out, r, at) = replayed(&ws, &trace, mode);
        assert_eq!((r.is_none(), at), (true, None), "{mode:?}");
        // Task 1 runs at its `wait`; tasks 2 and 3, which nobody waits for, run after the
        // entry returns, the oldest first.
        assert_eq!(out, "start\n2\nA\n1\nend\nafter\nB\nC\n", "{mode:?}");
    }
    // In a task waited for, a task never waited, and a task that a function leaves before
    // it returns normally, the divergence stops the run at the effect: a task does not
    // hold it, and nothing runs after it. The error has the frames of the task, the line
    // of its spawn, and, for the task a `wait` runs, the frames of the task that waits.
    let at = |name: &str, needle: &str| {
        let src = program(PRINTS);
        let start = src.find(needle).unwrap();
        let before = &src[..start];
        let line = before.matches('\n').count() as u32 + 1;
        let col = (before.len() - before.rfind('\n').map_or(0, |i| i + 1)) as u32 + 1;
        (name.to_string(), Some((line, col)))
    };
    let print = at("t.say", "print(text)");
    let cases = [
        (
            "\"A\"",
            3,
            "start\n2\n",
            vec![
                print.clone(),
                at("t.main", "spawn say(\"A\")"),
                at("t.main", "wait<I64>(a)"),
            ],
        ),
        (
            "\"B\"",
            7,
            "start\n2\nA\n1\nend\nafter\n",
            vec![print.clone(), at("t.main", "spawn say(\"B\")")],
        ),
        (
            "\"C\"",
            8,
            "start\n2\nA\n1\nend\nafter\nB\n",
            vec![print.clone(), at("t.leave", "spawn say(text)")],
        ),
    ];
    for (changed, at, printed, frames) in cases {
        let src = program(&PRINTS.replace(changed, "\"X\""));
        let other = workspace(&[("t.rift", &src)]);
        let runs: Vec<Replayed> = MODES.iter().map(|&m| replayed(&other, &trace, m)).collect();
        for r in &runs[1..] {
            assert_eq!(*r, runs[0], "{changed}");
        }
        let (out, r, diverged) = &runs[0];
        assert_eq!(out, printed, "{changed}");
        assert_eq!(*diverged, Some(at), "{changed}");
        let (f, spawns) = r.as_ref().expect("the run stops");
        assert!(
            f.message.starts_with("replay diverged at effect"),
            "{}",
            f.message
        );
        assert_eq!(f.frames, frames, "{changed}");
        assert_eq!(*spawns, [1], "{changed}");
    }
}

#[test]
fn set_exit_status_in_a_task_sets_the_status_and_its_error_is_held_in_the_task() {
    let src = program(
        "function status(n: I64) -> Unit
effects { io }
{
  set_exit_status(n)
}

function main() -> Unit
effects { io }
{
  const a = spawn status(3)
  const b = spawn status(300)
  wait<Unit>(a)
  print(\"after\")
  if list_length<Task<Unit>>([b]) == 1 {
    wait<Unit>(b)
  }
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    let runs: Vec<_> = (MODES.iter())
        .map(|&native| {
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, false);
            let limits = vm::Limits {
                max_steps: None,
                native,
                tasks: 1,
            };
            let r = vm::run(&ws, main, Vec::new(), &mut host, limits);
            let status = rift::host::Host::exit_status(&host);
            drop(host);
            let r = r.map_err(|t| (t.message, t.spawns));
            (r.err(), status, String::from_utf8(out).unwrap())
        })
        .collect();
    assert!(runs.iter().all(|r| *r == runs[0]), "{runs:?}");
    let message = "`set_exit_status` needs a status from 0 to 255, but got 300".to_string();
    assert_eq!(
        runs[0],
        (Some((message, vec![1])), 3, "after\n".to_string())
    );
}

/// A host that panics at every effect.
struct Panics;

impl rift::host::Host for Panics {
    fn effect(
        &mut self,
        _task: &rift::tasks::TaskId,
        name: &str,
        _args: &[Value],
    ) -> Result<Value, String> {
        panic!("the host cannot perform {name}");
    }
}

#[test]
fn a_host_that_panics_in_a_task_reaches_the_caller_leaks_nothing_and_the_next_run_works() {
    let src = program(
        "type P = record {
  n: I64
  t: Text
}

function say(p: P, items: List<Text>) -> I64
effects { io }
{
  const q = P { ..p, t: p.t + \"!\" }
  const more = list_push<Text>(items, q.t)
  print(q.t)
  return list_length<Text>(more)
}

function main() -> Unit
effects { io }
{
  const p = P { n: 1, t: \"p\" }
  const t = spawn say(p, [\"a\"])
  print(text_of_int(wait<I64>(t)))
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        let limits = vm::Limits {
            max_steps: None,
            native: mode,
            tasks: 1,
        };
        let panic_once = || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                vm::run(&ws, main, Vec::new(), &mut Panics, limits)
            }));
            let payload = r.expect_err("the run panics");
            let message = payload.downcast::<String>().map(|m| *m).unwrap_or_default();
            assert_eq!(message, "the host cannot perform print", "{mode:?}");
        };
        panic_once();
        panic_once();
        let before = live();
        panic_once();
        panic_once();
        assert_eq!(live(), before, "{mode:?} leaks after a panic in a task");
        // The stack and the context of machine code serve the next run on this thread.
        let (o, _) = run_entry(&ws, main, Vec::new(), mode, None);
        assert_eq!(o.output, "p!\n2\n", "{mode:?}");
    }
}

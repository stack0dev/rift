//! Tasks on worker threads (plan 076): a run with `tasks` above 1 runs tasks on up to that
//! many threads and gives the result of the run on one thread. Each program runs in the
//! `off`, `tir`, and `typed` modes on 1, 2, and 8 threads. A run that ends normally
//! counts the same steps and prints the same lines; a run that stops (by the step limit,
//! an error of the entry, a panic of the host, or a host that ended) leaves no thread and
//! no allocation behind, and the thread that called it runs the next run. A recording
//! made on 8 threads replays on one thread to the output of the live run, in every mode,
//! and the effects of each task are those of a recording on one thread.
//!
//! The tests count the threads and the live allocations of the whole process, so each
//! takes `SERIAL` for its whole run.

mod common;
#[path = "common/counting.rs"]
mod counting;

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Mutex, MutexGuard, PoisonError};

use common::modes::*;
use common::owned::qualifies;
use counting::{all_allocated, all_live};
use rift::host::{Host, LiveHost, ReplayHost, Trace, read_trace, write_trace};
use rift::json::{self, Json};
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Limits, Native};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];
const TASKS: [usize; 3] = [1, 2, 8];

static SERIAL: Mutex<()> = Mutex::new(());

/// Holds the other tests of this file back while it lives. Every test of the file takes it:
/// `no_growth` and `no_thread_left` count the live allocations and the threads of the
/// whole process, and a test that builds a workspace or runs a program meanwhile, on any
/// thread, moves those counts.
///
/// The process ends when a test does not (`common::Bound`).
fn serial() -> (MutexGuard<'static, ()>, common::Bound) {
    let turn = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let bound = common::Bound::new("the end of the test", common::TEST_BOUND);
    (turn, bound)
}

/// How many threads of a run's pool the process has: the threads named `rift-task`. Other
/// tests of this file wait on `SERIAL` in threads of their own, which the test harness
/// starts at any time, so the count of all the process's threads says nothing.
fn threads() -> i32 {
    common::threads(Some("rift-task"))
}

/// Checks that the process has no more threads of a run's pool than `before`, waiting up
/// to 20 seconds for threads that were joined to leave the system's list.
fn no_thread_left(before: i32, what: &str) {
    for _ in 0..2000 {
        if threads() <= before {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("{what}: {} threads remain of {before}", threads());
}

fn limits(native: Native, max_steps: Option<u64>, tasks: usize) -> Limits {
    Limits {
        max_steps,
        native,
        tasks,
    }
}

/// Runs `main` of `ws` in every mode on one thread, checks that the runs agree, checks
/// that the runs on 2 and 8 threads agree with them, and returns the outcome.
fn agree(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let main = vm::find_entry(ws, None).expect("the program has a main");
    let (one, _) = run_entry(ws, main, Vec::new(), Native::Off, max_steps);
    for mode in MODES {
        let (o, _) = run_entry(ws, main, Vec::new(), mode, max_steps);
        assert_eq!(one, o, "{mode:?} differs from off: {what}");
        agree_on_threads(ws, main, mode, max_steps, &one, what);
    }
    one
}

/// Runs `main` of `ws` in `mode` on `tasks` threads twice, then twice more, and checks
/// that the process has the same live allocations after the first two runs as after the
/// last two, and no more threads than before.
fn no_leak(ws: &Workspace, mode: Native, max_steps: Option<u64>, tasks: usize, what: &str) {
    let main = vm::find_entry(ws, None).unwrap();
    let before = threads();
    let run = || {
        run_entry_tasks(ws, main, Vec::new(), mode, max_steps, tasks);
    };
    no_growth(run, &format!("{what}: {mode:?} on {tasks} threads"));
    no_thread_left(before, what);
}

/// Checks that `run` leaves no allocation behind: after two runs, two runs more leave
/// the process with no more live allocations than before them. The counts are the whole
/// process's, and the test harness allocates on its own threads at any time, so a pair
/// that ends with more is run again, up to five times; a leak grows every pair.
fn no_growth(run: impl Fn(), what: &str) {
    run();
    run();
    let mut last = all_live();
    for _ in 0..5 {
        run();
        run();
        let now = all_live();
        if now <= last {
            return;
        }
        last = now;
    }
    panic!("{what} leaks: the live allocations grew after each of five pairs of runs");
}

const TREE: &str = "function tree(depth: I64, at: I64) -> I64 {
  if depth == 0 {
    return at
  }
  const left = spawn tree(depth - 1, at * 2)
  const right = tree(depth - 1, at * 2 + 1)
  return wait<I64>(left) + right
}

function main() -> Unit
effects { io }
{
  print(text_of_int(tree(16, 1)))
}
";

#[test]
fn a_tree_sum_that_spawns_sixteen_deep_gives_the_result_of_one_thread() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(TREE))]);
    assert_eq!(qualifies(&ws, "main"), Ok(()));
    let o = agree(&ws, None, "tree");
    // The leaves are numbered 65536 to 131071.
    assert_eq!(o.output, "6442418176\n");
}

const MANY: &str = "function square(n: I64) -> I64 {
  return n * n
}

function main() -> Unit
effects { io }
{
  var tasks: List<Task<I64>> = []
  for n in list_range(0, 100000) {
    tasks = list_push<Task<I64>>(tasks, spawn square(n))
  }
  var s = 0
  for t in tasks {
    s = s + wait<I64>(t)
  }
  print(text_of_int(s))
}
";

#[test]
fn a_hundred_thousand_tasks_in_one_list_give_the_result_of_one_thread() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(MANY))]);
    let o = agree(&ws, None, "many");
    assert_eq!(o.output, "333328333350000\n");
}

const NESTED: &str = "function leaf(n: I64) -> I64 {
  return n + 1
}

function middle(n: I64) -> I64 {
  var tasks: List<Task<I64>> = []
  for k in list_range(0, 10) {
    tasks = list_push<Task<I64>>(tasks, spawn leaf(n * 10 + k))
  }
  var s = 0
  for t in tasks {
    s = s + wait<I64>(t)
  }
  return s
}

function top() -> I64 {
  var tasks: List<Task<I64>> = []
  for n in list_range(0, 900) {
    tasks = list_push<Task<I64>>(tasks, spawn middle(n))
  }
  var s = 0
  for t in tasks {
    s = s + wait<I64>(t)
  }
  return s
}

function main() -> Unit
effects { io }
{
  const t = spawn top()
  print(text_of_int(wait<I64>(t)))
}
";

/// 900 tasks that each spawn ten, not the 1,000 of plan 076: with `top` and `main` they
/// could be 1,002 tasks alive at once. The count is held under 1,000 live tasks until plan 090: each task that waits holds a mapping of
/// its own, and 10,000 of them made the kernel of macOS panic on 2026-11-15.
#[test]
fn a_task_that_spawns_nine_hundred_tasks_that_each_spawn_ten_gives_the_result_of_one_thread() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(NESTED))]);
    let o = agree(&ws, None, "nested");
    assert_eq!(o.output, "40504500\n");
    for mode in MODES {
        for tasks in TASKS {
            no_leak(&ws, mode, None, tasks, "nested");
        }
    }
}

const SPIN: &str = "function spin(n: I64) -> I64 {
  var i = 0
  while i < n {
    i = i + 1
  }
  return i
}

function divide(a: I64, b: I64) -> I64 {
  return a / b
}
";

#[test]
fn the_entry_failing_while_a_hundred_tasks_run_lets_them_end_and_leaves_no_thread_and_no_leak() {
    let _s = serial();
    let src = program(&format!(
        "{SPIN}
function say(n: I64) -> I64
effects {{ io }}
{{
  const s = spin(20000 + n)
  print(text_of_int(s))
  return s
}}

function main() -> Unit
effects {{ io }}
{{
  var tasks: List<Task<I64>> = []
  for k in list_range(0, 100) {{
    tasks = list_push<Task<I64>>(tasks, spawn say(k))
  }}
  print(text_of_int(divide(1, list_length<Task<I64>>(tasks) - 100)))
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    // On every thread count the tasks print each line, the run counts the same steps,
    // and the entry's error is the result (`agree`).
    let o = agree(&ws, None, "the entry fails");
    assert_eq!(message(&o), "division by zero");
    assert_eq!(o.output.lines().count(), 100);
    for mode in MODES {
        for tasks in TASKS {
            no_leak(&ws, mode, None, tasks, "the entry fails");
        }
    }
}

#[test]
fn a_task_that_fails_while_the_tasks_it_spawned_run_holds_its_error_and_they_end() {
    let _s = serial();
    let src = program(&format!(
        "{SPIN}
function child(n: I64) -> I64
effects {{ io }}
{{
  const s = spin(30000 + n)
  print(\"child \" + text_of_int(n))
  return s
}}

function parent() -> I64
effects {{ io }}
{{
  var tasks: List<Task<I64>> = []
  for k in list_range(0, 8) {{
    tasks = list_push<Task<I64>>(tasks, spawn child(k))
  }}
  return divide(1, list_length<Task<I64>>(tasks) - 8)
}}

function main() -> Unit
effects {{ io }}
{{
  const p = spawn parent()
  const q = spawn parent()
  print(\"spawned\")
  if list_length<Task<I64>>([q]) == 1 {{
    print(text_of_int(wait<I64>(p)))
  }}
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    // The error is held in each `parent`; the children both spawned run to their end and
    // print, on every thread count, and the wait for `p` fails with its error.
    let o = agree(&ws, None, "a task fails");
    assert_eq!(message(&o), "division by zero");
    assert_eq!(
        o.output.lines().filter(|l| l.starts_with("child")).count(),
        16
    );
    for mode in MODES {
        for tasks in TASKS {
            no_leak(&ws, mode, None, tasks, "a task fails");
        }
    }
}

/// A program whose eight tasks loop far past any limit a test sets.
fn looping() -> String {
    program(&format!(
        "{SPIN}
function main() -> Unit
effects {{ io }}
{{
  var tasks: List<Task<I64>> = []
  for k in list_range(0, 8) {{
    tasks = list_push<Task<I64>>(tasks, spawn spin(1000000000 + k))
  }}
  var s = 0
  for t in tasks {{
    s = s + wait<I64>(t)
  }}
  print(text_of_int(s))
}}
"
    ))
}

/// A program that ends quickly, which a test runs after a run that stopped.
const SMALL: &str = "function main() -> Unit
effects { io }
{
  const t = spawn add(2, 3)
  print(text_of_int(wait<I64>(t)))
}

function add(a: I64, b: I64) -> I64 {
  return a + b
}
";

/// Checks that a run of `SMALL` in `mode` on `tasks` threads works on this thread.
fn the_next_run_works(mode: Native, tasks: usize, what: &str) {
    let ws = workspace(&[("t.rift", &program(SMALL))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, None, tasks);
    assert_eq!(o.output, "5\n", "{what}: {mode:?} on {tasks} threads");
    assert_eq!(o.result, Ok("Unit".into()), "{what}");
}

#[test]
fn the_step_limit_reached_while_eight_tasks_loop_stops_the_run_and_leaves_nothing_behind() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &looping())]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let before = threads();
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, Some(2_000_000), tasks);
            assert!(by_step_limit(&o), "{mode:?} on {tasks}: {:?}", o.result);
            no_thread_left(before, "the step limit");
            no_leak(&ws, mode, Some(2_000_000), tasks, "the step limit");
            the_next_run_works(mode, tasks, "after the step limit");
        }
    }
}

/// A host that panics at every effect.
struct Panics;

impl Host for Panics {
    fn effect(
        &mut self,
        _task: &rift::tasks::TaskId,
        name: &str,
        _args: &[Value],
    ) -> Result<Value, String> {
        panic!("the host cannot perform {name}");
    }
}

/// A host whose first effect fails and ends the run (`Host::ended`).
struct Ends(bool);

impl Host for Ends {
    fn effect(
        &mut self,
        _task: &rift::tasks::TaskId,
        name: &str,
        _args: &[Value],
    ) -> Result<Value, String> {
        self.0 = true;
        Err(format!("the host has ended at `{name}`"))
    }

    fn ended(&self) -> bool {
        self.0
    }
}

/// Seven tasks that loop and one that prints after a while.
fn one_task_prints() -> String {
    program(&format!(
        "{SPIN}
function say(n: I64) -> I64
effects {{ io }}
{{
  const s = spin(n)
  print(text_of_int(s))
  return s
}}

function main() -> Unit
effects {{ io }}
{{
  var tasks: List<Task<I64>> = []
  for k in list_range(0, 7) {{
    tasks = list_push<Task<I64>>(tasks, spawn spin(3000000 + k))
  }}
  const said = spawn say(1000)
  var s = wait<I64>(said)
  for t in tasks {{
    s = s + wait<I64>(t)
  }}
  print(text_of_int(s))
}}
"
    ))
}

#[test]
fn a_host_that_panics_inside_one_task_while_others_run_reaches_the_caller_and_leaves_nothing() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &one_task_prints())]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let before = threads();
            let panic_once = || {
                let limits = limits(mode, None, tasks);
                let r = catch_unwind(AssertUnwindSafe(|| {
                    vm::run(&ws, main, Vec::new(), &mut Panics, limits)
                }));
                let payload = r.expect_err("the run panics");
                let message = payload.downcast::<String>().map(|m| *m).unwrap_or_default();
                assert_eq!(
                    message, "the host cannot perform print",
                    "{mode:?} on {tasks}"
                );
            };
            no_growth(panic_once, &format!("{mode:?} on {tasks} after a panic"));
            no_thread_left(before, "a panic");
            the_next_run_works(mode, tasks, "after a panic");
        }
    }
}

#[test]
fn a_host_that_ends_inside_a_task_stops_the_run_and_leaves_nothing() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &one_task_prints())]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let before = threads();
            let end_once = || {
                let mut host = Ends(false);
                let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks));
                let trap = r.expect_err("the run stops");
                assert_eq!(trap.message, "the host has ended at `print`", "{mode:?}");
                // The host ended, so the task does not hold the error: the run stops with
                // the task's frames and the line of its spawn, on every thread count.
                assert_eq!(trap.spawns, [1], "{mode:?} on {tasks}");
                let names: Vec<String> = (trap.frames.iter().take(2))
                    .map(|f| ws.qualified_name(f.0))
                    .collect();
                assert_eq!(names, ["t.say", "t.main"], "{mode:?} on {tasks}");
            };
            no_growth(
                end_once,
                &format!("{mode:?} on {tasks} after the host ended"),
            );
            no_thread_left(before, "the host ended");
            the_next_run_works(mode, tasks, "after the host ended");
        }
    }
}

/// Tasks that print, read a file, and draw a random number. The tasks do not depend on
/// each other's effects.
const EFFECTS: &str = "function say(text: Text) -> I64
effects { io }
{
  print(text)
  return 1
}

function roll(label: Text) -> I64
effects { io, random }
{
  const n = random_below(6)
  print(label + \" rolled\")
  return n
}

function load(path: Text) -> Text
effects { fs }
{
  match file_read(path) {
    Ok(text) => {
      return text
    }
    Err(e) => {
      return \"no file\"
    }
  }
}

function main() -> Unit
effects { io, random, fs }
{
  var tasks: List<Task<I64>> = []
  for k in list_range(0, 8) {
    tasks = list_push<Task<I64>>(tasks, spawn say(\"task \" + text_of_int(k)))
  }
  const a = spawn roll(\"a\")
  const f = spawn load(\"/no/such/file/for/rift\")
  print(\"spawned\")
  var s = 0
  for t in tasks {
    s = s + wait<I64>(t)
  }
  print(text_of_int(s + wait<I64>(a) * 0))
  print(wait<Text>(f))
}
";

/// Records a run of `main` of `ws` in `mode` on `tasks` threads, and returns the trace
/// text and the output.
fn record(ws: &Workspace, mode: Native, tasks: usize) -> (String, String) {
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    let main = vm::find_entry(ws, None).unwrap();
    let r = vm::run(ws, main, Vec::new(), &mut host, limits(mode, None, tasks));
    assert!(r.is_ok(), "{mode:?} on {tasks}: {r:?}");
    let trace = Trace {
        entry: "t.main".into(),
        program: "p".into(),
        entries: host.recorded.take().unwrap(),
        waiting: false,
        stopped: None,
        returned: None,
    };
    drop(host);
    (write_trace(&trace), String::from_utf8(out).unwrap())
}

/// Replays the trace `text` against `ws` in `mode` on one thread, and returns the output
/// and the error that stopped the replay, if one did.
fn replay(ws: &Workspace, mode: Native, text: &str) -> (String, Option<String>) {
    let mut out = Vec::new();
    let mut host = ReplayHost::new(&mut out, read_trace(text).unwrap());
    let main = vm::find_entry(ws, None).unwrap();
    let r = vm::run(ws, main, Vec::new(), &mut host, limits(mode, None, 1));
    drop(host);
    (String::from_utf8(out).unwrap(), r.err().map(|t| t.message))
}

/// The lines of the trace `text` after its header, by the task that made them (`""` for
/// the entry), each as its effect and its arguments, and its result but for a random
/// number.
fn lines_by_task(text: &str) -> BTreeMap<String, Vec<String>> {
    let mut by_task: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in text.lines().skip(1) {
        let j = json::parse(line).unwrap();
        let task = match j.get("task") {
            Some(Json::Str(t)) => t.clone(),
            None => String::new(),
            Some(other) => panic!("a task id is text: {other}"),
        };
        let effect = j.get("effect").unwrap().to_string();
        let mut shown = format!("{effect} {}", j.get("args").unwrap());
        if effect != "\"random_below\"" {
            let result = j.get("result").or_else(|| j.get("error")).unwrap();
            shown.push_str(&format!(" {result}"));
        }
        by_task.entry(task).or_default().push(shown);
    }
    by_task
}

fn sorted_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.lines().collect();
    lines.sort_unstable();
    lines
}

#[test]
fn tasks_with_effects_print_the_same_lines_and_a_recording_on_eight_threads_replays_on_one() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(EFFECTS))]);
    let (one_trace, one_out) = record(&ws, Native::Off, 1);
    let one_lines = lines_by_task(&one_trace);
    assert_eq!(one_lines.len(), 11, "{one_trace}");
    for mode in MODES {
        for tasks in TASKS {
            let (trace, out) = record(&ws, mode, tasks);
            let what = format!("{mode:?} on {tasks} threads");
            assert_eq!(sorted_lines(&out), sorted_lines(&one_out), "{what}");
            // The effects of each task are those on one thread.
            assert_eq!(lines_by_task(&trace), one_lines, "{what}");
            // The recording replays on one thread, in every mode, to the bytes the live
            // run wrote.
            for to in MODES {
                assert_eq!(
                    replay(&ws, to, &trace),
                    (out.clone(), None),
                    "{what} replayed in {to:?}"
                );
            }
        }
    }
}

#[test]
fn a_replay_that_diverges_in_a_task_names_the_task() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(EFFECTS))]);
    let (trace, _) = record(&ws, Native::Typed, 8);
    // Task 3, the third `say`, prints "task 4" instead of "task 2".
    let changed = program(&EFFECTS.replace("text_of_int(k))", "text_of_int(k * k))"));
    assert_ne!(changed, program(EFFECTS));
    let other = workspace(&[("t.rift", &changed)]);
    for mode in MODES {
        let (_, error) = replay(&other, mode, &trace);
        let error = error.expect("the replay diverges");
        assert!(error.starts_with("replay diverged at effect #"), "{error}");
        assert!(error.contains("of task 3:"), "{mode:?}: {error}");
    }
}

#[test]
fn a_record_that_eight_tasks_each_read_a_million_times_ends_with_the_count_it_started_with() {
    let _s = serial();
    let src = program(
        "type Pair = record {
  x: I64
  y: I64
}

function reads(p: Pair, n: I64) -> I64 {
  var s = 0
  var i = 0
  while i < n {
    s = s + p.x + p.y
    i = i + 1
  }
  return s
}

function fan(p: Pair) -> I64 {
  var tasks: List<Task<I64>> = []
  for k in list_range(0, 8) {
    tasks = list_push<Task<I64>>(tasks, spawn reads(p, 1000000))
  }
  var s = 0
  for t in tasks {
    s = s + wait<I64>(t)
  }
  return s
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let fan = ws.lookup("t", "fan").unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let pair = Value::Record(vec![Value::Int(2), Value::Int(3)].into());
            let count = pair.count();
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, false);
            let r = vm::run(
                &ws,
                fan,
                vec![pair.clone()],
                &mut host,
                limits(mode, None, tasks),
            );
            assert_eq!(r, Ok(Value::Int(40_000_000)), "{mode:?} on {tasks}");
            assert_eq!(pair.count(), count, "{mode:?} on {tasks}");
        }
    }
}

#[test]
fn a_list_given_to_a_task_changes_in_place_unless_the_spawner_keeps_it() {
    let _s = serial();
    let src = program(
        "function fill(items: List<I64>) -> I64 {
  var l = items
  var k = 0
  while k < 100000 {
    l = list_set<I64>(l, k, k + 1)
    k = k + 1
  }
  return list_length<I64>(l)
}

function fresh() -> Unit
effects { io }
{
  const t = spawn fill(list_range(0, 100000))
  print(text_of_int(wait<I64>(t)))
}

function kept() -> Unit
effects { io }
{
  const items = list_range(0, 100000)
  const t = spawn fill(items)
  print(text_of_int(wait<I64>(t) + items[1]))
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    // The list holds 800,000 bytes of elements.
    let list = 800_000;
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let bytes = |name: &str| {
                let entry = ws.lookup("t", name).unwrap();
                let before = all_allocated();
                let (o, _) = run_entry_tasks(&ws, entry, Vec::new(), mode, None, tasks);
                assert_eq!(o.result, Ok("Unit".into()), "{what}");
                all_allocated() - before
            };
            let fresh = bytes("fresh");
            let kept = bytes("kept");
            assert!(fresh < list + list / 2, "{what}: {fresh} bytes in place");
            assert!(kept >= 2 * list, "{what}: {kept} bytes with a copy");
        }
    }
}

/// `rift run` with `args` on the project in `dir`.
fn rift_run(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("run")
        .args(args)
        .arg(dir)
        .output()
        .unwrap()
}

#[test]
fn rift_run_takes_the_threads_of_tasks_and_a_replay_runs_on_one() {
    let _s = serial();
    let dir = common::TestDir::new("rift-parallel-tasks-run");
    std::fs::write(dir.join("t.rift"), program(EFFECTS)).unwrap();
    let one = rift_run(&dir, &["--tasks", "1"]);
    assert!(one.status.success(), "{one:?}");
    let trace = dir.join("run.trace");
    let trace_arg = trace.to_str().unwrap();
    for n in ["2", "8"] {
        let many = rift_run(&dir, &["--tasks", n, "--record", trace_arg]);
        assert!(many.status.success(), "{many:?}");
        let (a, b) = (
            String::from_utf8_lossy(&one.stdout),
            String::from_utf8_lossy(&many.stdout),
        );
        assert_eq!(sorted_lines(&a), sorted_lines(&b), "--tasks {n}");
        // The replay writes the output of the run it replays, in its order.
        let replayed = rift_run(&dir, &["--tasks", n, "--replay", trace_arg]);
        assert!(replayed.status.success(), "{replayed:?}");
        assert_eq!(replayed.stdout, many.stdout, "--tasks {n}");
    }
    let zero = rift_run(&dir, &["--tasks", "0"]);
    assert!(!zero.status.success());
    assert!(
        String::from_utf8_lossy(&zero.stderr).contains("--tasks needs at least 1 thread"),
        "{zero:?}"
    );
}

/// A host that counts the threads of the run's pool at each effect.
struct CountsThreads(i32);

impl Host for CountsThreads {
    fn effect(&mut self, _: &rift::tasks::TaskId, _: &str, _: &[Value]) -> Result<Value, String> {
        self.0 = self.0.max(threads());
        Ok(Value::Unit)
    }
}

#[test]
fn the_threads_of_a_run_on_eight_threads_run_while_it_runs_and_none_is_left_after() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &one_task_prints())]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        // Each of the 7 long tasks that finds no thread asleep starts one. On a busy
        // machine one can end before the next is spawned, which its thread then takes.
        let mut most = 0;
        for _ in 0..50 {
            let mut host = CountsThreads(0);
            let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, 8));
            assert!(r.is_ok(), "{mode:?}: {r:?}");
            most = most.max(host.0);
            if most >= 7 {
                break;
            }
        }
        assert_eq!(most, 7, "{mode:?}");
        no_thread_left(0, "after a run on eight threads");
    }
}

#[test]
fn a_run_with_two_tasks_starts_few_of_the_threads_it_may_have() {
    let _s = serial();
    let text = program(&format!(
        "{SPIN}
function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(wait<I64>(spawn spin(1000))))
  const a = spawn spin(3000000)
  const b = spawn spin(3000001)
  print(text_of_int(wait<I64>(a) + wait<I64>(b)))
}}
"
    ));
    let ws = workspace(&[("t.rift", &text)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        let mut host = CountsThreads(0);
        let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, 32));
        assert!(r.is_ok(), "{mode:?}: {r:?}");
        // One for each task, and one or two when a task is ready again before the thread
        // that is to take it sleeps.
        assert!(host.0 <= 6, "{mode:?}: {} threads", host.0);
        no_thread_left(0, "after a run with two tasks");
    }
}

/// A chain of tasks that each wait for the next at once.
fn chain(depth: u32) -> String {
    program(&format!(
        "function f(n: I64) -> I64 {{
  if n == 0 {{
    return 0
  }}
  return wait<I64>(spawn f(n - 1)) + 1
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(f({depth})))
}}
"
    ))
}

#[test]
fn a_chain_of_tasks_that_each_wait_for_the_next_gives_the_result_of_one_thread_at_any_depth() {
    let _s = serial();
    for depth in [1_000, 50_000] {
        let ws = workspace(&[("t.rift", &chain(depth))]);
        let o = agree(&ws, None, &format!("a chain {depth} deep"));
        assert_eq!(o.output, format!("{depth}\n"));
    }
    // In typed mode each job a `wait` runs here runs below the waiter's frame on the
    // stack it runs on: a chain maps no stack for each level.
    let ws = workspace(&[("t.rift", &chain(50_000))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for tasks in TASKS {
        let before = rift::native::Stack::mapped();
        run_entry_tasks(&ws, main, Vec::new(), Native::Typed, None, tasks);
        let mapped = rift::native::Stack::mapped() - before;
        assert!(
            mapped <= 2 * tasks,
            "{mapped} stacks for a chain on {tasks} threads"
        );
    }
    // Past the nesting limit the run stops with the same error and frames.
    let ws = workspace(&[("t.rift", &chain(100_001))]);
    let o = agree(&ws, None, "a chain past the nesting limit");
    assert_eq!(message(&o), "stack overflow: more than 100000 nested calls");
    for mode in MODES {
        for tasks in TASKS {
            no_leak(&ws, mode, None, tasks, "a chain past the nesting limit");
        }
    }
}

/// A chain of tasks that each spawn the next and wait for it, `depth` deep below the
/// entry's own task.
fn spawned_chain(depth: u32) -> String {
    program(&format!(
        "function chain(n: I64) -> I64 {{
  if n == 0 {{
    return 0
  }}
  const next = spawn chain(n - 1)
  return wait<I64>(next) + 1
}}

function main() -> Unit
effects {{ io }}
{{
  const t = spawn chain({depth})
  print(text_of_int(wait<I64>(t)))
}}
"
    ))
}

#[test]
fn a_chain_of_waits_reaches_the_nesting_limit_at_one_depth_in_every_mode_and_thread_count() {
    let _s = serial();
    // A job counts its calls from its `spawn`, wherever a `wait` runs it: 99,998 levels
    // fit under the limit of 100,000 nested calls with `main` and the first `chain`.
    let ws = workspace(&[("t.rift", &spawned_chain(99_998))]);
    let o = agree(&ws, None, "a chain at the nesting limit");
    assert_eq!(o.output, "99998\n");
    // One level more stops every mode on every thread count with the same error and the
    // same frames (`agree` compares them).
    let ws = workspace(&[("t.rift", &spawned_chain(99_999))]);
    let o = agree(&ws, None, "a chain one past the nesting limit");
    assert_eq!(message(&o), "stack overflow: more than 100000 nested calls");
    let Err(f) = &o.result else {
        unreachable!("the run stops")
    };
    assert_eq!(f.frames[0].0, "t.chain");
    assert_eq!(f.frames.last().unwrap().0, "t.main");
}

/// A chain like `chain`, whose function keeps `locals` texts across its `wait`: each
/// frame holds that many owned values, several KB for a few hundred.
fn wide_chain(depth: u32, locals: u32) -> String {
    let made: String = (0..locals)
        .map(|k| format!("  const t{k} = text_of_int(n + {k})\n"))
        .collect();
    let used: String = (0..locals)
        .map(|k| format!(" + text_length(t{k})"))
        .collect();
    program(&format!(
        "function f(n: I64) -> I64 {{
  if n == 0 {{
    return 0
  }}
{made}  const r = wait<I64>(spawn f(n - 1))
  return r{used}
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(f({depth})))
}}
"
    ))
}

#[test]
fn a_chain_of_tasks_whose_frames_hold_hundreds_of_values_across_the_wait_agrees_with_one_thread() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &wide_chain(2_000, 300))]);
    agree(&ws, None, "a chain of wide frames");
    for tasks in TASKS {
        no_leak(&ws, Native::Typed, None, tasks, "a chain of wide frames");
    }
}

// Plan 080: a task that waits for a task running on another thread leaves its thread
// (typed mode). The tests below make such waits happen and check that a run gives the
// output and the step count of one thread, that a stop or a panic while stack runs wait
// leaves no stack mapped, and that a waiting task does not hold its thread.

/// Checks that every stack the process mapped is unmapped but for the spares this thread
/// keeps, waiting up to 20 seconds for the threads of an earlier test to free theirs.
fn every_stack_unmapped(what: &str) {
    let live = || rift::native::Stack::mapped() - rift::native::Stack::unmapped();
    for _ in 0..2000 {
        if live() == rift::native::spare_stacks() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!(
        "{what}: {} stacks mapped, {} of them spares of this thread",
        live(),
        rift::native::spare_stacks()
    );
}

/// Runs `entry` of `ws` with `args` in typed mode on one thread, then `times` times on 2
/// and on 8 threads, and checks that each run prints the same lines, ends the same way,
/// and counts the same steps.
fn typed_agrees_many_times(ws: &Workspace, entry: &str, args: &[Value], times: usize) -> Outcome {
    let name = entry;
    let entry = ws.lookup("t", entry).unwrap();
    let typed = |tasks| run_entry_tasks(ws, entry, args.to_vec(), Native::Typed, None, tasks).0;
    let one = typed(1);
    let (off, _) = run_entry(ws, entry, args.to_vec(), Native::Off, None);
    assert_eq!(one, off, "typed on one thread differs from off");
    for k in 0..times {
        for tasks in [2, 8] {
            let many = typed(tasks);
            assert_parallel_agrees(&one, &many, &format!("run {k} on {tasks} threads"));
        }
    }
    every_stack_unmapped(&format!("t.{name}"));
    one
}

/// Work of uneven length: `work(seed, n)` counts `n` steps of a loop.
const WORK: &str = "function work(seed: I64, n: I64) -> I64 {
  var total = seed
  var i = 0
  while i < n {
    total = (total + i * 7) % 1000000007
    i = i + 1
  }
  return total
}
";

#[test]
fn sixty_four_tasks_of_uneven_length_waited_for_last_to_first_agree_with_one_thread_many_times() {
    let _s = serial();
    let src = program(&format!(
        "{WORK}
function main() -> Unit
effects {{ io }}
{{
  var tasks: List<Task<I64>> = []
  for k in list_range(0, 64) {{
    tasks = list_push<Task<I64>>(tasks, spawn work(k, 2000 + (k * 7919) % 30000))
  }}
  var total = 0
  var k = 63
  while k >= 0 {{
    total = (total + wait<I64>(tasks[k])) % 1000000007
    k = k - 1
  }}
  print(text_of_int(total))
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    typed_agrees_many_times(&ws, "main", &[], 200);
}

/// `bench/lang/rift/tree.rift` at a small size: each node spawns its two halves and waits
/// for both.
fn small_tree(depth: u32, n: u32) -> String {
    program(&format!(
        "{WORK}
function sum(seed: I64, depth: I64, n: I64) -> I64 {{
  if depth == 0 {{
    return work(seed, n)
  }}
  const left = spawn sum(seed * 2, depth - 1, n)
  const right = spawn sum(seed * 2 + 1, depth - 1, n)
  return (wait<I64>(left) + wait<I64>(right)) % 1000000007
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(sum(1, {depth}, {n})))
}}
"
    ))
}

#[test]
fn the_tree_of_the_benchmark_at_a_small_size_agrees_with_one_thread_two_hundred_times() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &small_tree(6, 3000))]);
    typed_agrees_many_times(&ws, "main", &[], 200);
}

/// A task that fails after `n` steps of work, and a task that waits for a task.
const FAILS: &str = "function fails(n: I64) -> I64 {
  const w = work(1, n)
  return w / (w - w)
}

function waiter(t: Task<I64>) -> I64 {
  return wait<I64>(t)
}
";

#[test]
fn a_task_that_fails_while_its_waiter_waits_on_another_thread_gives_the_error_of_one_thread() {
    let _s = serial();
    let src = program(&format!(
        "{WORK}
{FAILS}
function main() -> Unit
effects {{ io }}
{{
  const t = spawn fails(60000)
  const w = spawn waiter(t)
  print(text_of_int(work(2, 20000)))
  print(text_of_int(wait<I64>(w)))
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    let one = typed_agrees_many_times(&ws, "main", &[], 50);
    assert_eq!(message(&one), "division by zero");
    let names = frame_names(&one);
    assert!(
        names.contains(&"t.fails") && names.contains(&"t.waiter"),
        "{names:?}"
    );
}

#[test]
fn a_task_copied_and_waited_for_by_two_tasks_agrees_with_one_thread_two_hundred_times() {
    let _s = serial();
    let src = program(&format!(
        "{WORK}
{FAILS}
function main() -> Unit
effects {{ io }}
{{
  const t = spawn work(3, 40000)
  const u = t
  const a = spawn waiter(t)
  const b = spawn waiter(u)
  print(text_of_int(wait<I64>(a) + wait<I64>(b)))
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    typed_agrees_many_times(&ws, "main", &[], 200);
}

/// Sixteen tasks that wait for one long task, `long`, of which the entry `check(k)` waits
/// for the `k`-th, or for every one when `k` is below 0.
fn sixteen_waiters(long: &str) -> String {
    program(&format!(
        "{WORK}
{FAILS}
function check(k: I64) -> I64 {{
  const t = spawn {long}
  var waiters: List<Task<I64>> = []
  for i in list_range(0, 16) {{
    waiters = list_push<Task<I64>>(waiters, spawn waiter(t))
  }}
  var total = 0
  var i = 0
  while i < 16 {{
    if i == k || k < 0 {{
      total = total + wait<I64>(waiters[i])
    }}
    i = i + 1
  }}
  return total
}}
"
    ))
}

#[test]
fn sixteen_tasks_that_wait_for_one_long_task_agree_with_one_thread_two_hundred_times() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &sixteen_waiters("work(5, 60000)"))]);
    typed_agrees_many_times(&ws, "check", &[Value::Int(-1)], 200);
}

#[test]
fn every_one_of_sixteen_waiters_of_a_task_that_fails_reports_its_error() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &sixteen_waiters("fails(60000)"))]);
    for k in 0..16 {
        let one = typed_agrees_many_times(&ws, "check", &[Value::Int(k)], 10);
        assert_eq!(message(&one), "division by zero", "waiter {k}");
        let names = frame_names(&one);
        assert!(
            names.contains(&"t.fails") && names.contains(&"t.waiter"),
            "{names:?}"
        );
    }
}

/// Checks that a run of the `main` of `ws` in typed mode on 2 and 8 threads stops with the
/// step limit `limit` and leaves no thread, no allocation, and no stack behind.
fn stops_at_the_limit_and_leaves_nothing(ws: &Workspace, limit: u64, what: &str) {
    let main = vm::find_entry(ws, None).unwrap();
    for tasks in [2, 8] {
        let before = threads();
        let (o, _) = run_entry_tasks(ws, main, Vec::new(), Native::Typed, Some(limit), tasks);
        assert!(by_step_limit(&o), "{what} on {tasks}: {:?}", o.result);
        no_thread_left(before, what);
        no_leak(ws, Native::Typed, Some(limit), tasks, what);
        every_stack_unmapped(what);
        the_next_run_works(Native::Typed, tasks, what);
    }
}

#[test]
fn the_step_limit_reached_while_tasks_wait_on_other_threads_leaves_no_stack_and_no_leak() {
    let _s = serial();
    // The leaves loop far past the limit while the nodes above them wait.
    let ws = workspace(&[("t.rift", &small_tree(5, 1_000_000_000))]);
    stops_at_the_limit_and_leaves_nothing(&ws, 5_000_000, "a tree past the step limit");
}

#[test]
fn the_step_limit_reached_while_sixteen_tasks_wait_for_one_leaves_no_stack_and_no_leak() {
    let _s = serial();
    let src = sixteen_waiters("work(5, 1000000000)").replace(
        "function check(k: I64) -> I64 {",
        "function main() -> Unit
effects { io }
{
  print(text_of_int(check(-1)))
}

function check(k: I64) -> I64 {",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let what = "sixteen waiters past the step limit";
    stops_at_the_limit_and_leaves_nothing(&ws, 5_000_000, what);
}

#[test]
fn a_host_that_panics_while_tasks_wait_on_other_threads_reaches_the_caller_and_leaves_no_stack() {
    let _s = serial();
    // Each leaf prints after its work, so the host panics while the nodes above wait.
    let src = small_tree(5, 200_000).replace(
        "    return work(seed, n)\n",
        "    const w = work(seed, n)\n    print(text_of_int(w))\n    return w\n",
    );
    let src = src.replace(
        "function sum(seed: I64, depth: I64, n: I64) -> I64 {",
        "function sum(seed: I64, depth: I64, n: I64) -> I64\neffects { io }\n{",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for tasks in [2, 8] {
        let before = threads();
        let panic_once = || {
            let limits = limits(Native::Typed, None, tasks);
            let r = catch_unwind(AssertUnwindSafe(|| {
                vm::run(&ws, main, Vec::new(), &mut Panics, limits)
            }));
            let payload = r.expect_err("the run panics");
            let message = payload.downcast::<String>().map(|m| *m).unwrap_or_default();
            assert_eq!(message, "the host cannot perform print", "on {tasks}");
        };
        no_growth(panic_once, &format!("on {tasks} after a panic"));
        no_thread_left(before, "a panic");
        every_stack_unmapped("a panic while tasks wait");
        the_next_run_works(Native::Typed, tasks, "after a panic");
    }
}

#[test]
fn a_task_that_waits_for_a_task_on_another_thread_lets_its_thread_run_the_jobs_queued_meanwhile() {
    let _s = serial();
    // On 2 threads: the pool's thread takes `long`, the entry runs `waits` nested in its
    // own `wait`, and `waits` waits for `long`. The six short jobs are queued behind them.
    // A waiting task that holds its thread leaves them until `long` ends; one that leaves
    // its thread runs them meanwhile, so they print before `long` does.
    let src = program(&format!(
        "{WORK}
function long() -> I64
effects {{ io }}
{{
  const w = work(1, 200000000)
  print(\"long\")
  return w
}}

function short(k: I64) -> I64
effects {{ io }}
{{
  print(\"short \" + text_of_int(k))
  return k
}}

function waits(t: Task<I64>) -> I64 {{
  return wait<I64>(t)
}}

function main() -> Unit
effects {{ io }}
{{
  const l = spawn long()
  print(text_of_int(work(2, 100000)))
  const a = spawn waits(l)
  var shorts: List<Task<I64>> = []
  for k in list_range(0, 6) {{
    shorts = list_push<Task<I64>>(shorts, spawn short(k))
  }}
  var total = wait<I64>(a)
  for s in shorts {{
    total = total + wait<I64>(s)
  }}
  print(text_of_int(total))
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    let (one, _) = run_entry(&ws, main, Vec::new(), Native::Typed, None);
    for k in 0..5 {
        let (two, _) = run_entry_tasks(&ws, main, Vec::new(), Native::Typed, None, 2);
        assert_parallel_agrees(&one, &two, &format!("run {k}"));
        let lines: Vec<&str> = two.output.lines().collect();
        let long = lines.iter().position(|l| *l == "long").unwrap();
        let shorts = lines.iter().filter(|l| l.starts_with("short")).count();
        let before = (lines[..long].iter())
            .filter(|l| l.starts_with("short"))
            .count();
        assert_eq!((before, shorts), (6, 6), "run {k}: {lines:?}");
    }
}

/// 900 levels, not the 2,000 of plan 080: every level waits on a stack of its own. The
/// count is held under 1,000 live tasks until plan 090: each task that waits holds a mapping of
/// its own, and 10,000 of them made the kernel of macOS panic on 2026-11-15.
#[test]
fn a_chain_nine_hundred_deep_whose_every_level_waits_on_another_thread_agrees_with_one_thread() {
    let _s = serial();
    // Each level spawns the next and works for some chunks of steps, in which a thread of
    // the pool takes the next level's job, then waits for it.
    let src = program(&format!(
        "{WORK}
function f(n: I64) -> I64 {{
  if n == 0 {{
    return 0
  }}
  const next = spawn f(n - 1)
  const w = work(n, 20000)
  return (wait<I64>(next) + w) % 1000000007
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(f(900)))
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    let (one, _) = run_entry(&ws, main, Vec::new(), Native::Typed, None);
    rift::native::Stack::reset_peak();
    let (eight, _) = run_entry_tasks(&ws, main, Vec::new(), Native::Typed, None, 8);
    assert_parallel_agrees(&one, &eight, "a chain on 8 threads");
    eprintln!(
        "a chain 900 deep on 8 threads: {} stacks mapped at once",
        rift::native::Stack::peak()
    );
    every_stack_unmapped("a chain on 8 threads");
}

/// A measure for plan 080, not a check: the stacks the benchmark's tree maps at once on 8
/// threads, 12 and 16 levels deep. Run it alone with `--ignored --nocapture`.
#[test]
#[ignore = "a measure; prints the stacks mapped at once"]
fn the_tree_of_the_benchmark_twelve_and_sixteen_deep_reports_the_stacks_it_maps_at_once() {
    let _s = serial();
    for depth in [12, 16] {
        let ws = workspace(&[("t.rift", &small_tree(depth, 250_000))]);
        let main = vm::find_entry(&ws, None).unwrap();
        rift::native::Stack::reset_peak();
        let (o, _) = run_entry_tasks(&ws, main, Vec::new(), Native::Typed, None, 8);
        assert!(o.result.is_ok(), "{:?}", o.result);
        eprintln!(
            "tree {depth} deep on 8 threads: {} stacks mapped at once",
            rift::native::Stack::peak()
        );
        every_stack_unmapped("the tree");
    }
}

/// A program that spawns `waited` pairs of tasks and waits for them, so that tasks whose
/// job a `wait` ran are among the jobs on the queue, then spawns tasks that print and polls
/// them with a `select` that has an `otherwise` arm.
fn polls_after(waited: u32) -> String {
    format!(
        "function one(k: I64) -> I64 {{ return k }}
function says(k: I64, done: Channel<I64>) -> Unit
effects {{ io }}
{{
  print(\"job \" + text_of_int(k))
  send<I64>(done, k)
}}

function main() -> Unit
effects {{ io }}
{{
  const done = channel<I64>(100)
  var i = 0
  while i < {waited} {{
    const a = spawn one(i)
    const b = spawn one(i)
    const _ = wait<I64>(a) + wait<I64>(b)
    i = i + 1
  }}
  for k in list_range(0, 50) {{ const _ = spawn says(k, done) }}
  var got = 0
  while got < 40 {{
    select {{
      receive<I64>(done) as v => {{ got = got + 1 }}
      otherwise => {{ print(\"poll\") }}
    }}
  }}
  print(\"entry ends\")
}}
"
    )
}

#[test]
fn tasks_a_wait_ran_do_not_change_the_order_of_the_jobs_left_on_one_thread() {
    let _turn = serial();
    let mut first = None;
    for waited in [0, 1, 5, 31, 32, 33, 200] {
        let ws = workspace(&[("t.rift", &program(&polls_after(waited)))]);
        for mode in MODES {
            let (trace, out) = record(&ws, mode, 1);
            let jobs: Vec<&str> = out.lines().filter(|l| l.starts_with("job")).collect();
            let oldest_first: Vec<String> = (0..50).map(|k| format!("job {k}")).collect();
            assert_eq!(jobs, oldest_first, "{mode:?} after {waited} pairs");
            let expected = first.get_or_insert_with(|| out.clone());
            assert_eq!(&out, expected, "{mode:?} after {waited} pairs");
            for replayed in MODES {
                let (again, error) = replay(&ws, replayed, &trace);
                assert_eq!(
                    (again, error),
                    (out.clone(), None),
                    "{mode:?} in {replayed:?}"
                );
            }
        }
    }
}

/// Eight tasks that each copy, change, keep, and drop the parts of one value: every kind of
/// allocation that has a count (a text, a record, a case, a list, a map, a function value).
const SHARED: &str = "type Row = record {
  n: I64
  name: Text
}

type All = record {
  row: Row
  rows: List<Row>
  table: Map<Text, Row>
  doc: Json
  add: fn(I64) -> I64
}

function made() -> All {
  const extra = Row { n: 2, name: \"extra\" }
  var rows: List<Row> = []
  var table = map_empty<Text, Row>()
  for i in list_range(0, 16) {
    const r = Row { n: i, name: \"row \" + text_of_int(i) }
    rows = list_push<Row>(rows, r)
    table = map_set<Text, Row>(table, r.name, r)
  }
  const inner = map_set<Text, Json>(map_empty<Text, Json>(), \"b\", Json.Int(5))
  return All {
    row: extra,
    rows: rows,
    table: table,
    doc: Json.Object(inner),
    add: fn(x: I64) -> I64 { return x + extra.n }
  }
}

function field(j: Json) -> Json {
  return match j {
    Json.Object(m) => map_get_or<Text, Json>(m, \"b\", Json.Null)
    _ => Json.Null
  }
}

function pick(a: All, i: I64) -> Row {
  if i < 0 {
    return a.rows[0]
  }
  return a.row
}

function work(a: All, passes: I64) -> I64 {
  var total = 0
  var kept: List<Row> = []
  var i = 0
  while i < passes {
    const one = [a.row]
    const changed = Row { ..a.row, n: i }
    const big = list_filter<Row>(a.rows, fn(r: Row) -> Bool { return r.n > 7 })
    const maps = [a.table]
    const fns = [a.add]
    const add = fns[0]
    const docs = [field(a.doc)]
    total = total + one[0].n + changed.n + list_length<Row>(big) + pick(a, i).n
    total = total + map_size<Text, Row>(maps[0]) + add(i) + list_length<Json>(docs)
    kept = list_push<Row>(kept, a.rows[i % 16])
    if list_length<Row>(kept) > 8 {
      kept = [changed]
    }
    i = i + 1
  }
  return total + map_size<Text, Row>(map_set<Text, Row>(a.table, \"new\", a.row))
}

function main() -> Unit
effects { io }
{
  const a = made()
  var tasks: List<Task<I64>> = []
  for t in list_range(0, 8) {
    tasks = list_push<Task<I64>>(tasks, spawn work(a, 3000))
  }
  for t in tasks {
    print(text_of_int(wait<I64>(t)))
  }
  print(text_of_int(map_size<Text, Row>(a.table) + list_length<Row>(a.rows) + list_length<Text>(map_keys<Text, Row>(a.table))))
}
";

#[test]
fn eight_tasks_that_copy_and_change_the_parts_of_one_value_agree_with_one_thread_and_leak_nothing()
{
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(SHARED))]);
    let one = agree(&ws, None, "shared parts");
    assert_eq!(one.result, Ok("Unit".into()));
    for mode in MODES {
        no_leak(&ws, mode, None, 8, "shared parts");
        // Stopped while every task holds parts of the value.
        no_leak(&ws, mode, Some(200_000), 8, "shared parts at a step limit");
    }
}

#[test]
fn parts_of_a_shared_value_have_the_count_they_started_with_after_the_run() {
    let _s = serial();
    let src = "type Row = record {
  n: I64
  name: Text
}

function keeps(r: Row, m: Map<Text, Row>, f: fn(I64) -> I64, n: I64) -> I64 {
  var s = 0
  var i = 0
  while i < n {
    const k = [r]
    const ms = [m]
    const fs = [f]
    const g = fs[0]
    s = s + k[0].n + map_size<Text, Row>(ms[0]) + g(1)
    i = i + 1
  }
  return s
}

function fan(r: Row) -> I64 {
  const m = map_set<Text, Row>(map_empty<Text, Row>(), r.name, r)
  const f = fn(x: I64) -> I64 { return x + r.n }
  var tasks: List<Task<I64>> = []
  for k in list_range(0, 8) {
    tasks = list_push<Task<I64>>(tasks, spawn keeps(r, m, f, 20000))
  }
  var s = 0
  for t in tasks {
    s = s + wait<I64>(t)
  }
  return s
}
";
    let ws = workspace(&[("t.rift", &program(src))]);
    let fan = ws.lookup("t", "fan").unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let name = Value::text("name");
            let row = Value::Record(vec![Value::Int(2), name.clone()].into());
            let counts = (row.count(), name.count());
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, false);
            let limits = limits(mode, None, tasks);
            let r = vm::run(&ws, fan, vec![row.clone()], &mut host, limits);
            assert_eq!(r, Ok(Value::Int(8 * 20_000 * 6)), "{mode:?} on {tasks}");
            assert_eq!((row.count(), name.count()), counts, "{mode:?} on {tasks}");
        }
    }
}

/// Each task takes and gives up references to one text constant, which the threads have
/// loans of, while others do. Machine code adds such a reference inline, or in the runtime
/// for a constant with a loan.
#[test]
fn a_text_constant_that_eight_tasks_keep_has_the_count_it_started_with_after_the_run() {
    let _s = serial();
    let src = "function named(kept: List<Text>, i: I64) -> Text {
  return if i % 3 == 0 { \"the constant of every task\" } else { kept[0] }
}

function keeps(n: I64) -> I64 {
  var kept = [\"the constant of every task\"]
  var total = 0
  var i = 0
  while i < n {
    const one = named(kept, i)
    kept = list_push(kept, one)
    if list_length(kept) > 16 { kept = [\"the constant of every task\", one + \"!\"] }
    if kept[list_length(kept) - 1] == \"the constant of every task\" { total = total + 1 }
    i = i + 1
  }
  return total
}

function main() -> Unit
effects { io }
{
  var tasks: List<Task<I64>> = []
  for k in list_range(0, 8) {
    tasks = list_push(tasks, spawn keeps(20000))
  }
  for t in tasks { print(text_of_int(wait(t))) }
}
";
    let ws = workspace(&[("t.rift", &program(src))]);
    let one = agree(&ws, None, "a shared constant");
    assert_eq!(one.result, Ok("Unit".into()));
    let counts = || {
        ["named", "keeps"].map(|f| {
            let form = ws.typed(ws.lookup("t", f).unwrap()).unwrap();
            form.values.iter().map(Value::count).collect::<Vec<_>>()
        })
    };
    let before = counts();
    for mode in MODES {
        no_leak(&ws, mode, None, 8, "a shared constant");
        no_leak(
            &ws,
            mode,
            Some(100_000),
            8,
            "a shared constant at a step limit",
        );
        assert_eq!(counts(), before, "{mode:?}");
    }
}

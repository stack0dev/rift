//! Timers (plan 094): `sleep_ms`. A task that sleeps holds no thread: one poller thread
//! serves every timer of the process. A stop ends every sleep at once, a run whose entry
//! returned goes on until the sleeps end, and a replay does not sleep.
//!
//! Each program runs in the `off`, `tir`, and `typed` modes on 1, 2, and 8 threads. No
//! test passes or fails by the speed of the machine: a sleep is checked to last at least
//! its time, and a bound above is a guard against a hang only. The tests count the timers
//! and the threads of the whole process, so each takes `serial()` for its whole run.

mod common;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use common::TestDir;
use common::modes::*;

use rift::host::{Begun, Host, LiveHost, ReplayHost, Sockets, Trace, read_trace, write_trace};
use rift::store::Workspace;
use rift::tasks::TaskId;
use rift::value::Value;
use rift::vm::{self, Limits, Native, Trap};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];
const TASKS: [usize; 3] = [1, 2, 8];

/// The longest a run that must end at once, or a replay, may take: a guard against a
/// hang, far above what a loaded machine needs and far below the sleeps it would wait for.
const GUARD: Duration = Duration::from_secs(30);

static SERIAL: Mutex<()> = Mutex::new(());

/// Holds the other tests of this file back while it lives. When it is dropped at the end
/// of a test that passed, no timer is left set, and no thread for blocking calls and no
/// poller thread panicked.
struct Serial(#[allow(dead_code)] MutexGuard<'static, ()>);

fn serial() -> Serial {
    let s = Serial(SERIAL.lock().unwrap_or_else(PoisonError::into_inner));
    rift::poller::start().unwrap();
    s
}

impl Drop for Serial {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        assert_eq!(rift::poller::timers_set(), 0, "a timer is left set");
        assert_eq!(
            rift::blocking::panics(),
            0,
            "a thread for blocking calls panicked"
        );
        assert_eq!(rift::net::poller_panics(), 0, "the poller thread panicked");
    }
}

fn limits(native: Native, max_steps: Option<u64>, tasks: usize) -> Limits {
    Limits {
        max_steps,
        native,
        tasks,
    }
}

/// Checks that every stack the process mapped is unmapped but for the spares this thread
/// keeps.
fn every_stack_unmapped(what: &str) {
    let live = || rift::native::Stack::mapped() - rift::native::Stack::unmapped();
    for _ in 0..2000 {
        if live() == rift::native::spare_stacks() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{what}: {} stacks mapped", live());
}

/// The trace of a run of `t.main` that ended with `r`, made of `entries`.
fn trace_of(entries: Vec<rift::host::TraceEntry>, r: &Result<Value, Trap>) -> String {
    let trace = Trace {
        entry: "t.main".into(),
        program: "p".into(),
        entries,
        returned: r.as_ref().ok().map(rift::host::Returned::of_value),
        waiting: r.as_ref().is_err_and(|t| !t.waiting.is_empty()),
    };
    write_trace(&trace)
}

/// Runs `main` of `ws` in `mode` on `tasks` threads with a recording host: the output,
/// how the run ended, and the trace.
fn record(
    ws: &Workspace,
    mode: Native,
    max_steps: Option<u64>,
    tasks: usize,
) -> (String, Result<Value, Trap>, String) {
    let main = vm::find_entry(ws, None).unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    let r = vm::run(
        ws,
        main,
        Vec::new(),
        &mut host,
        limits(mode, max_steps, tasks),
    );
    let trace = trace_of(host.recorded.take().unwrap(), &r);
    drop(host);
    (String::from_utf8(out).unwrap(), r, trace)
}

/// Replays `trace` of `ws` in `mode` on `tasks` threads: the output and the error, or
/// that it diverged. The replay sets no timer.
fn replay_on(
    ws: &Workspace,
    mode: Native,
    max_steps: Option<u64>,
    tasks: usize,
    trace: &str,
) -> Result<(String, Option<String>), String> {
    let main = vm::find_entry(ws, None).unwrap();
    let trace = read_trace(trace).unwrap();
    let mut out = Vec::new();
    let timers = rift::poller::timers_ever_set();
    let mut host = ReplayHost::new(&mut out, trace);
    let r = vm::run(
        ws,
        main,
        Vec::new(),
        &mut host,
        limits(mode, max_steps, tasks),
    );
    let diverged = host.divergence.is_some();
    drop(host);
    assert_eq!(
        rift::poller::timers_ever_set(),
        timers,
        "the replay set a timer"
    );
    if diverged {
        return Err(format!(
            "the replay diverged: {:?}",
            r.err().map(|t| t.message)
        ));
    }
    Ok((String::from_utf8(out).unwrap(), r.err().map(|t| t.message)))
}

/// `n` tasks that each sleep 1 to 50 ms and say whether at least that time passed, by
/// `now_ms` before and after; `main` prints how many did.
fn sleepers(n: usize) -> String {
    program(&format!(
        "function nap(ms: I64) -> I64
effects {{ clock }}
{{
  const before = now_ms()
  sleep_ms(ms)
  if now_ms() - before < ms {{
    return 0
  }}
  return 1
}}

function main() -> Unit
effects {{ io, clock }}
{{
  var ts: List<Task<I64>> = []
  var i = 0
  while i < {n} {{
    ts = list_push<Task<I64>>(ts, spawn nap(1 + i % 50))
    i = i + 1
  }}
  var slept = 0
  for t in ts {{
    slept = slept + wait<I64>(t)
  }}
  print(text_of_int(slept))
}}
"
    ))
}

#[test]
fn ten_thousand_tasks_that_sleep_each_sleep_at_least_their_time_and_a_replay_does_not_sleep() {
    let _s = serial();
    const N: usize = 10_000;
    let ws = workspace(&[("t.rift", &sleepers(N))]);
    let want = format!("{N}\n");
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let start = Instant::now();
            let (out, r, trace) = record(&ws, mode, None, tasks);
            let took = start.elapsed();
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            assert_eq!(out, want, "{what}: a task slept less than its time");
            // The longest sleep is 50 ms, and the tasks sleep at the same time.
            assert!(took >= Duration::from_millis(50), "{what}: {took:?}");
            // A replay that slept as the tasks did, one after the other on one thread,
            // would take the shortest sleep, 1 ms, times the number of tasks.
            let by_sleeping = Duration::from_millis(N as u64);
            for on in [1, 8] {
                let start = Instant::now();
                let replayed = replay_on(&ws, mode, None, on, &trace);
                let took = start.elapsed();
                assert_eq!(
                    replayed,
                    Ok((want.clone(), None)),
                    "{what}, replayed on {on}"
                );
                assert!(took < by_sleeping, "{what}, replayed on {on}: {took:?}");
            }
            every_stack_unmapped(&what);
        }
    }
}

/// Two tasks sleep 200 and 10 ms and send their numbers; `main` prints them as they come.
const TWO_SLEEPS: &str = "function nap(ms: I64, out: Channel<I64>) -> Unit
effects { clock }
{
  sleep_ms(ms)
  send<I64>(out, ms)
}

function main() -> Unit
effects { io, clock }
{
  const out = channel<I64>(2)
  const a = spawn nap(200, out)
  const b = spawn nap(10, out)
  var i = 0
  while i < 2 {
    match receive<I64>(out) {
      Some(ms) => {
        print(text_of_int(ms))
      }
      None => {
        print(\"closed\")
      }
    }
    i = i + 1
  }
  wait<Unit>(a)
  wait<Unit>(b)
}
";

#[test]
fn two_sleeps_of_10_and_200_ms_end_in_that_order() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(TWO_SLEEPS))]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let start = Instant::now();
            let (out, r, trace) = record(&ws, mode, None, tasks);
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            assert_eq!(out, "10\n200\n", "{what}");
            assert!(start.elapsed() >= Duration::from_millis(200), "{what}");
            for on in [1, 8] {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok(("10\n200\n".into(), None)),
                    "{what}, replayed on {on}"
                );
            }
        }
    }
}

/// 1,000 tasks sleep 60 seconds each; `main` sleeps 50 ms, so that they sleep on one
/// thread too, and then does `last`.
fn sleeping(ret: &str, last: &str) -> String {
    program(&format!(
        "function nap(ms: I64) -> Unit
effects {{ clock }}
{{
  sleep_ms(ms)
}}

function spin() -> I64 {{
  var i = 0
  while i >= 0 {{
    i = i + 1
  }}
  return i
}}

function main() -> {ret}
effects {{ io, clock }}
{{
  var ts: List<Task<Unit>> = []
  var i = 0
  while i < 1000 {{
    ts = list_push<Task<Unit>>(ts, spawn nap(60000))
    i = i + 1
  }}
  sleep_ms(50)
  {last}
}}
"
    ))
}

/// How many threads of the process are named `name`.
fn threads(name: &str) -> i32 {
    common::threads(Some(name))
}

/// Checks that the process has no more threads named `name` than `before`, waiting up to
/// 20 seconds for threads that ended to leave the system's list.
fn no_thread_left(name: &str, before: i32, what: &str) {
    for _ in 0..2000 {
        if threads(name) <= before {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!(
        "{what}: {} threads named {name} remain of {before}",
        threads(name)
    );
}

#[test]
fn the_step_limit_while_a_thousand_tasks_sleep_a_minute_ends_the_run_at_once() {
    let _s = serial();
    let src = sleeping("Unit", "print(text_of_int(spin()))");
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let pool = threads("rift-task");
            let start = Instant::now();
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, Some(2_000_000), tasks);
            assert!(by_step_limit(&o), "{what}: {:?}", o.result);
            let took = start.elapsed();
            assert!(took < GUARD, "{what}: {took:?}");
            assert_eq!(rift::poller::timers_set(), 0, "{what}: a timer is left set");
            no_thread_left("rift-task", pool, &what);
            every_stack_unmapped(&what);
        }
    }
}

/// A host that performs effects as `LiveHost` does, and panics at `print("boom")`.
struct PanicsAtBoom<'a>(LiveHost<&'a mut Vec<u8>>);

impl Host for PanicsAtBoom<'_> {
    fn effect(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Result<Value, String> {
        self.0.effect(task, name, args)
    }

    fn begin(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Begun {
        if name == "print" && args[0].as_text() == "boom" {
            panic!("boom");
        }
        self.0.begin(task, name, args)
    }

    fn end(&mut self, task: &TaskId, name: &str, args: &[Value], result: &Result<Value, String>) {
        self.0.end(task, name, args, result)
    }

    fn sockets(&self) -> Sockets {
        self.0.sockets()
    }
}

#[test]
fn a_panic_while_a_thousand_tasks_sleep_a_minute_reaches_the_caller_at_once() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &sleeping("Unit", "print(\"boom\")"))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let pool = threads("rift-task");
            let start = Instant::now();
            let mut out = Vec::new();
            let r = catch_unwind(AssertUnwindSafe(|| {
                let mut host = PanicsAtBoom(LiveHost::new(&mut out, false));
                vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks))
            }));
            let payload = r.expect_err("the run panics");
            assert_eq!(payload.downcast_ref::<&str>(), Some(&"boom"), "{what}");
            let took = start.elapsed();
            assert!(took < GUARD, "{what}: {took:?}");
            assert_eq!(rift::poller::timers_set(), 0, "{what}: a timer is left set");
            no_thread_left("rift-task", pool, &what);
            every_stack_unmapped(&what);
        }
    }
}

#[test]
fn an_entry_that_returns_err_while_a_thousand_tasks_sleep_a_minute_ends_the_run_at_once() {
    let _s = serial();
    let src = sleeping("Result<Unit, Text>", "return Err(\"the entry failed\")");
    let ws = workspace(&[("t.rift", &src)]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let pool = threads("rift-task");
            let start = Instant::now();
            let (out, r, trace) = record(&ws, mode, None, tasks);
            let took = start.elapsed();
            let v = r.unwrap_or_else(|t| panic!("{what}: {}", t.message));
            assert_eq!(
                rift::host::Returned::of_value(&v),
                rift::host::Returned::Err("the entry failed".into()),
                "{what}"
            );
            assert_eq!(out, "", "{what}");
            assert!(took < GUARD, "{what}: {took:?}");
            assert_eq!(rift::poller::timers_set(), 0, "{what}: a timer is left set");
            no_thread_left("rift-task", pool, &what);
            every_stack_unmapped(&what);
            // The sleeps that had not ended have no line: in a replay they wait until the
            // run stops as the recorded run did.
            for on in [1, 8] {
                let start = Instant::now();
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok((String::new(), None)),
                    "{what}, replayed on {on}"
                );
                assert!(start.elapsed() < GUARD, "{what}, replayed on {on}");
            }
        }
    }
}

/// `main` returns while 100 tasks sleep 100 ms and then print.
const RETURNS_WHILE_SLEEPING: &str = "function late(k: I64) -> Unit
effects { io, clock }
{
  sleep_ms(100)
  print(text_of_int(k))
}

function main() -> Unit
effects { io, clock }
{
  var i = 0
  while i < 100 {
    const t = spawn late(i)
    i = i + 1
  }
  print(\"main returns\")
}
";

#[test]
fn a_run_whose_entry_returned_while_tasks_sleep_ends_when_they_do() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(RETURNS_WHILE_SLEEPING))]);
    let mut want: Vec<String> = (0..100).map(|k| k.to_string()).collect();
    want.push("main returns".into());
    want.sort();
    let sorted = |out: &str| {
        let mut lines: Vec<String> = out.lines().map(str::to_string).collect();
        lines.sort();
        lines
    };
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let start = Instant::now();
            let (out, r, trace) = record(&ws, mode, None, tasks);
            let took = start.elapsed();
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            assert_eq!(sorted(&out), want, "{what}");
            assert!(out.starts_with("main returns\n"), "{what}: {out}");
            assert!(took >= Duration::from_millis(100), "{what}: {took:?}");
            for on in [1, 8] {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok((out.clone(), None)),
                    "{what}, replayed on {on}"
                );
            }
        }
    }
}

/// Four tasks that each give up their thread 500 times and count; `main` waits for them
/// and gives up its thread before and after any other task can run.
const GIVES_UP: &str = "function turns(n: I64) -> I64
effects { clock }
{
  var i = 0
  while i < n {
    sleep_ms(0)
    i = i + 1
  }
  return i
}

function main() -> Unit
effects { io, clock }
{
  sleep_ms(0)
  sleep_ms(-1)
  var ts: List<Task<I64>> = []
  var i = 0
  while i < 4 {
    ts = list_push<Task<I64>>(ts, spawn turns(500))
    i = i + 1
  }
  sleep_ms(1)
  sleep_ms(0)
  var sum = 0
  for t in ts {
    sum = sum + wait<I64>(t)
  }
  print(text_of_int(sum))
}
";

#[test]
fn a_sleep_of_zero_or_less_gives_up_the_thread_once_and_goes_on() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(GIVES_UP))]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let (out, r, trace) = record(&ws, mode, None, tasks);
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            assert_eq!(out, "2000\n", "{what}");
            for on in [1, 8] {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok(("2000\n".into(), None)),
                    "{what}, replayed on {on}"
                );
            }
        }
    }
}

/// Tasks that give up their thread for ever, and a `main` that sleeps and then spins.
const GIVES_UP_FOR_EVER: &str = "function turns() -> Unit
effects { clock }
{
  var i = 0
  while i >= 0 {
    sleep_ms(0)
    i = i + 1
  }
}

function main() -> Unit
effects { io, clock }
{
  var i = 0
  while i < 20 {
    const t = spawn turns()
    i = i + 1
  }
  sleep_ms(20)
  var k = 0
  while k >= 0 {
    k = k + 1
  }
}
";

#[test]
fn the_step_limit_ends_a_run_whose_tasks_give_up_their_threads_for_ever() {
    // A task that gave up its thread holds no steps: a task that finds the budget empty
    // does not wait for one that is on a queue.
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(GIVES_UP_FOR_EVER))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let start = Instant::now();
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, Some(300_000), tasks);
            assert!(by_step_limit(&o), "{what}: {:?}", o.result);
            assert!(start.elapsed() < GUARD, "{what}");
            every_stack_unmapped(&what);
        }
    }
}

/// `main` sleeps for `ms` after it spawned a task that prints and then spins.
fn sleeps_for(ms: &str) -> String {
    program(&format!(
        "function busy() -> Unit
effects {{ io }}
{{
  print(\"busy\")
  var i = 0
  while i >= 0 {{
    i = i + 1
  }}
}}

function main() -> Unit
effects {{ io, clock }}
{{
  const t = spawn busy()
  sleep_ms({ms})
  print(\"woke\")
}}
"
    ))
}

#[test]
fn the_largest_and_the_smallest_number_of_milliseconds_have_a_defined_result() {
    let _s = serial();
    // The largest: the deadline does not overflow, the sleep lasts until the run stops.
    let ws = workspace(&[("t.rift", &sleeps_for("9223372036854775807"))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let start = Instant::now();
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, Some(300_000), tasks);
            assert!(by_step_limit(&o), "{what}: {:?}", o.result);
            assert_eq!(o.output, "busy\n", "{what}");
            assert!(start.elapsed() < GUARD, "{what}");
            assert_eq!(rift::poller::timers_set(), 0, "{what}: a timer is left set");
        }
    }
    // The smallest: the task gives up its thread once and goes on.
    let ws = workspace(&[("t.rift", &sleeps_for("-9223372036854775807 - 1"))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, Some(300_000), tasks);
            assert!(by_step_limit(&o), "{what}: {:?}", o.result);
            assert!(o.output.contains("woke\n"), "{what}: {}", o.output);
        }
    }
}

#[test]
fn a_recording_of_a_run_that_stopped_while_tasks_slept_replays_with_the_same_error() {
    let _s = serial();
    let src = sleeping("Unit", "print(text_of_int(spin()))");
    let ws = workspace(&[("t.rift", &src)]);
    for mode in MODES {
        for tasks in [1, 8] {
            let what = format!("{mode:?} on {tasks}");
            let (out, r, trace) = record(&ws, mode, Some(2_000_000), tasks);
            let trap = r.expect_err("the run stops");
            assert!(
                trap.message.starts_with("the program ran more than"),
                "{what}"
            );
            for on in [1, 8] {
                let start = Instant::now();
                let replayed = replay_on(&ws, mode, Some(2_000_000), on, &trace);
                let (replayed_out, error) = replayed.unwrap_or_else(|e| panic!("{what}: {e}"));
                assert_eq!(replayed_out, out, "{what}, replayed on {on}");
                assert!(
                    error.is_some_and(|e| e.starts_with("the program ran more than")),
                    "{what}, replayed on {on}"
                );
                assert!(start.elapsed() < GUARD, "{what}, replayed on {on}");
            }
        }
    }
}

#[test]
fn a_trace_of_another_program_diverges_at_the_sleep() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(TWO_SLEEPS))]);
    let other = TWO_SLEEPS.replace("nap(10, out)", "nap(11, out)");
    let changed = workspace(&[("t.rift", &program(&other))]);
    for mode in MODES {
        let (_, _, trace) = record(&ws, mode, None, 8);
        for on in [1, 8] {
            let r = replay_on(&changed, mode, None, on, &trace);
            let e = r.expect_err("the replay diverges");
            assert!(
                e.contains("the trace has sleep_ms(10), but the program called sleep_ms(11)"),
                "{mode:?} on {on}: {e}"
            );
        }
    }
}

#[test]
fn a_trace_keeps_a_sleep_as_a_line_of_its_task_written_when_the_sleep_ended() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(TWO_SLEEPS))]);
    let (_, _, trace) = record(&ws, Native::Typed, None, 8);
    let lines: Vec<&str> = trace.lines().skip(1).collect();
    let at = |line: &str| {
        (lines.iter().position(|l| *l == line)).unwrap_or_else(|| panic!("no {line} in {trace}"))
    };
    let short = at(r#"{"effect":"sleep_ms","args":[10],"result":null,"task":"2"}"#);
    let long = at(r#"{"effect":"sleep_ms","args":[200],"result":null,"task":"1"}"#);
    assert!(short < long, "the lines are in the order the sleeps ended");
}

#[test]
fn rift_run_writes_the_output_before_a_sleep_while_the_program_sleeps() {
    use std::io::{BufRead, BufReader};
    let _s = serial();
    let dir = TestDir::new("p094-sleep-output");
    let src = program(
        "function main() -> Unit
effects { io, clock }
{
  print(\"before the sleep\")
  sleep_ms(600000)
  print(\"after\")
}
",
    )
    .replace("module t", "module nap");
    std::fs::write(dir.join("nap.rift"), src).unwrap();
    for mode in ["off", "tir", "typed"] {
        for tasks in ["1", "8"] {
            let what = format!("{mode} on {tasks}");
            let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_rift"))
                .args(["run", "nap.rift", "--tasks", tasks])
                .current_dir(&*dir)
                .env("RIFT_NATIVE", mode)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let output = BufReader::new(child.stdout.take().unwrap());
            let (lines, read) = mpsc::channel();
            let reader = std::thread::spawn(move || {
                for line in output.lines() {
                    if lines.send(line.unwrap()).is_err() {
                        return;
                    }
                }
            });
            // The line comes while the program sleeps ten minutes: the run writes its
            // output before it sleeps. The bound is a guard against a hang.
            let line = read.recv_timeout(Duration::from_secs(120));
            child.kill().unwrap();
            child.wait().unwrap();
            reader.join().unwrap();
            assert_eq!(line.as_deref(), Ok("before the sleep"), "{what}");
            let rest: Vec<String> = read.try_iter().collect();
            assert!(rest.is_empty(), "{what}: {rest:?}");
        }
    }
}

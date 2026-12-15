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
struct Serial(
    #[allow(dead_code)] MutexGuard<'static, ()>,
    #[allow(dead_code)] common::Bound,
);

fn serial() -> Serial {
    let s = Serial(
        SERIAL.lock().unwrap_or_else(PoisonError::into_inner),
        common::Bound::new("the end of the test", common::TEST_BOUND),
    );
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
    // Up to 60 seconds: a guard against a hang.
    for _ in 0..6000 {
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
        stopped: None,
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
fn a_thousand_tasks_that_sleep_each_sleep_at_least_their_time_and_a_replay_does_not_sleep() {
    let _s = serial();
    // No more than 1,000 tasks live at once on this machine: each waiting task has a
    // mapping of its own, and 10,000 of them made the kernel of macOS panic (the limit
    // of plan 094; plan 090 is to take the mapping away). `main` is one of them.
    const N: usize = 999;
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
            // A replay does not sleep: `replay_on` checks that it set no timer, and no
            // task waits on its thread for a time in a replay (`Here::sleep` runs only
            // with live sockets). No bound on the replay's time, which would be the
            // machine's speed.
            for on in [1, 8] {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok((want.clone(), None)),
                    "{what}, replayed on {on}"
                );
            }
            every_stack_unmapped(&what);
        }
    }
}

/// Two tasks sleep a minute and 10 ms and send their numbers. `main` prints the first that
/// comes and returns `Err`, which stops the run and ends the other sleep.
const TWO_SLEEPS: &str = "function nap(ms: I64, out: Channel<I64>) -> Unit
effects { clock }
{
  sleep_ms(ms)
  send<I64>(out, ms)
}

function main() -> Result<Unit, Text>
effects { io, clock }
{
  const out = channel<I64>(2)
  const a = spawn nap(60000, out)
  const b = spawn nap(10, out)
  match receive<I64>(out) {
    Some(ms) => {
      print(text_of_int(ms))
    }
    None => {
      print(\"closed\")
    }
  }
  return Err(\"done\")
}
";

#[test]
fn a_sleep_of_10_ms_ends_while_a_sleep_of_a_minute_goes_on() {
    let _s = serial();
    // The order of the two wakes does not hang on the machine's speed: the short sleep
    // would have to start most of a minute after the long one to end second.
    let ws = workspace(&[("t.rift", &program(TWO_SLEEPS))]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let start = Instant::now();
            let (out, r, trace) = record(&ws, mode, None, tasks);
            let took = start.elapsed();
            let v = r.unwrap_or_else(|t| panic!("{what}: {}", t.message));
            assert_eq!(
                rift::host::Returned::of_value(&v),
                rift::host::Returned::Err("done".into()),
                "{what}"
            );
            assert_eq!(out, "10\n", "{what}");
            assert!(took >= Duration::from_millis(10), "{what}: {took:?}");
            // The return ended the long sleep: a guard against a hang.
            assert!(took < GUARD, "{what}: {took:?}");
            for on in [1, 8] {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok(("10\n".into(), None)),
                    "{what}, replayed on {on}"
                );
            }
        }
    }
}

/// 900 tasks sleep 60 seconds each; `main` sleeps 50 ms, so that they sleep on one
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
  while i < 900 {{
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
/// 60 seconds for threads that ended to leave the system's list.
fn no_thread_left(name: &str, before: i32, what: &str) {
    for _ in 0..6000 {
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
fn the_step_limit_while_nine_hundred_tasks_sleep_a_minute_ends_the_run_at_once() {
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
fn a_panic_while_nine_hundred_tasks_sleep_a_minute_reaches_the_caller_at_once() {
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
fn an_entry_that_returns_err_while_nine_hundred_tasks_sleep_a_minute_ends_the_run_at_once() {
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
    // The smallest: the task gives up its thread once and goes on without hanging or overflowing.
    let smallest_src = program(
        "function sibling() -> I64
effects { clock }
{
  sleep_ms(-9223372036854775807 - 1)
  return 1
}

function main() -> Unit
effects { io, clock }
{
  const t = spawn sibling()
  sleep_ms(-9223372036854775807 - 1)
  const _ = wait<I64>(t)
  print(\"woke\")
}
",
    );
    let ws = workspace(&[("t.rift", &smallest_src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let start = Instant::now();
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, Some(300_000), tasks);
            assert!(o.result.is_ok(), "{what}: {:?}", o.result);
            assert_eq!(o.output, "woke\n", "{what}: {}", o.output);
            assert!(start.elapsed() < GUARD, "{what}");
            assert_eq!(rift::poller::timers_set(), 0, "{what}: a timer is left set");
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
    // The sleep of 10 ms ended, and has its line; the sleep of a minute had not ended
    // when the run did, and has none.
    let ws = workspace(&[("t.rift", &program(TWO_SLEEPS))]);
    let (_, _, trace) = record(&ws, Native::Typed, None, 8);
    let lines: Vec<&str> = trace.lines().skip(1).collect();
    let short = r#"{"effect":"sleep_ms","args":[10],"result":null,"task":"2"}"#;
    assert!(lines.contains(&short), "{trace}");
    assert!(!trace.contains(r#""args":[60000]"#), "{trace}");
    // The line of the sleep comes before the send that followed it in its task.
    let at = |part: &str| lines.iter().position(|l| l.contains(part)).unwrap();
    assert!(at("sleep_ms") < at(r#""op":"send""#), "{trace}");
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
            common::bounded("the end of the `rift` process", || child.wait()).unwrap();
            common::bounded("the thread that reads the output", || reader.join()).unwrap();
            assert_eq!(line.as_deref(), Ok("before the sleep"), "{what}");
            let rest: Vec<String> = read.try_iter().collect();
            assert!(rest.is_empty(), "{what}: {rest:?}");
        }
    }
}

// A time limit on a wait (plan 094, part 2): `receive_within` and the four calls of the
// network.

/// Runs `src` in every mode on every thread count, recording, and checks the output; then
/// replays each recording on 1 and 8 threads and checks that the output is the same.
fn each_way_prints(src: &str, want: &str) {
    let ws = workspace(&[("t.rift", &program(src))]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let (out, r, trace) = record(&ws, mode, None, tasks);
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            assert_eq!(out, want, "{what}");
            for on in [1, 8] {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok((want.to_string(), None)),
                    "{what}, replayed on {on}"
                );
            }
            every_stack_unmapped(&what);
        }
    }
}

/// `show` prints what a `receive_within` gave.
const SHOW: &str = "function show(r: Result<Option<I64>, Text>) -> Unit
effects { io }
{
  match r {
    Ok(Some(v)) => {
      print(text_of_int(v))
    }
    Ok(None) => {
      print(\"closed\")
    }
    Err(e) => {
      if e == timed_out() {
        print(\"the time ended\")
      } else {
        print(e)
      }
    }
  }
}
";

#[test]
fn receive_within_gives_the_value_the_close_or_timed_out_and_does_not_wait_with_zero_or_less() {
    let _s = serial();
    let src = format!(
        "{SHOW}
function late(c: Channel<I64>, done: Channel<I64>) -> Unit
effects {{ clock }}
{{
  sleep_ms(30)
  send<I64>(c, 7)
  const _ = receive<I64>(done)
  close<I64>(c)
}}

function main() -> Unit
effects {{ io, clock }}
{{
  const c = channel<I64>(4)
  const done = channel<I64>(1)
  // Nothing is ready: no wait with 0 or less, and the time ends first with 20.
  show(receive_within<I64>(c, 0))
  show(receive_within<I64>(c, -1))
  show(receive_within<I64>(c, 20))
  // Something is ready: it comes with any number of milliseconds.
  send<I64>(c, 1)
  send<I64>(c, 2)
  send<I64>(c, 3)
  show(receive_within<I64>(c, 0))
  show(receive_within<I64>(c, -1))
  show(receive_within<I64>(c, 60000))
  // The value comes first, then the close.
  const t = spawn late(c, done)
  show(receive_within<I64>(c, 60000))
  send<I64>(done, 0)
  show(receive_within<I64>(c, 60000))
  show(receive_within<I64>(c, 0))
  wait<Unit>(t)
}}
"
    );
    let want = "the time ended\nthe time ended\nthe time ended\n1\n2\n3\n7\nclosed\nclosed\n";
    each_way_prints(&src, want);
}

#[test]
fn a_send_after_a_receive_within_that_timed_out_reaches_the_next_receive() {
    let _s = serial();
    let src = format!(
        "{SHOW}
function later(c: Channel<I64>, go: Channel<I64>) -> Unit {{
  const _ = receive<I64>(go)
  send<I64>(c, 41)
  send<I64>(c, 42)
}}

function main() -> Unit
effects {{ io, clock }}
{{
  const c = channel<I64>(1)
  const go = channel<I64>(1)
  const t = spawn later(c, go)
  show(receive_within<I64>(c, 20))
  send<I64>(go, 0)
  match receive<I64>(c) {{
    Some(v) => {{
      print(text_of_int(v))
    }}
    None => {{
      print(\"closed\")
    }}
  }}
  show(receive_within<I64>(c, 60000))
  show(receive_within<I64>(c, 20))
  wait<Unit>(t)
}}
"
    );
    each_way_prints(&src, "the time ended\n41\n42\nthe time ended\n");
}

/// `said` prints the bytes a read with a time limit gave, or its error.
const SAID: &str = "function said(r: Result<Bytes, Text>) -> Unit
effects { io }
{
  match r {
    Ok(b) => {
      print(text_of_bytes_lossy(b))
    }
    Err(e) => {
      if e == timed_out() {
        print(\"the time ended\")
      } else {
        print(e)
      }
    }
  }
}
";

#[test]
fn the_calls_of_the_network_with_a_time_limit_give_the_event_or_timed_out() {
    let _s = serial();
    // The client sends `one` when the server says so, so the server's first reads find
    // nothing, and closes when told again.
    let src = format!(
        "{SAID}
function client(address: Text, go: Channel<I64>) -> Unit
effects {{ io, net, clock }}
{{
  match net_connect_within(address, 60000) {{
    Ok(c) => {{
      const _ = receive<I64>(go)
      match net_write_within(c, b\"one\", 60000) {{
        Ok(_) => {{}}
        Err(e) => {{
          print(e)
        }}
      }}
      const _ = receive<I64>(go)
      net_close(c)
    }}
    Err(e) => {{
      print(e)
    }}
  }}
}}

function accepted(r: Result<Conn, Text>) -> Unit
effects {{ io }}
{{
  match r {{
    Ok(_) => {{
      print(\"a connection\")
    }}
    Err(e) => {{
      if e == timed_out() {{
        print(\"the time ended\")
      }} else {{
        print(e)
      }}
    }}
  }}
}}

function main() -> Unit
effects {{ io, net, clock }}
{{
  match net_listen(\"127.0.0.1:0\") {{
    Ok(l) => {{
      // Nobody connects: no wait with 0 or less, and the time ends first with 20.
      accepted(net_accept_within(l, 0))
      accepted(net_accept_within(l, -1))
      accepted(net_accept_within(l, 20))
      const go = channel<I64>(1)
      const t = spawn client(net_listener_address(l), go)
      match net_accept_within(l, 60000) {{
        Ok(c) => {{
          // Nothing was sent.
          said(net_read_within(c, 100, 0))
          said(net_read_within(c, 100, -1))
          said(net_read_within(c, 100, 20))
          send<I64>(go, 0)
          // The bytes come first; then they are there for a read that does not wait.
          said(net_read_within(c, 2, 60000))
          said(net_read_within(c, 100, 0))
          said(net_read_within(c, 100, 20))
          send<I64>(go, 0)
          // The end of the stream comes first.
          said(net_read_within(c, 100, 60000))
          said(net_read_within(c, 100, 0))
          net_close(c)
          said(net_read_within(c, 100, 60000))
        }}
        Err(e) => {{
          print(e)
        }}
      }}
      wait<Unit>(t)
      net_close_listener(l)
      accepted(net_accept_within(l, 60000))
    }}
    Err(e) => {{
      print(e)
    }}
  }}
}}
"
    );
    let want = "the time ended\nthe time ended\nthe time ended\n\
        the time ended\nthe time ended\nthe time ended\n\
        on\ne\nthe time ended\n\n\nthe connection is closed\nthe listener is closed\n";
    each_way_prints(&src, want);
}

#[test]
fn a_write_with_a_time_limit_to_a_side_that_does_not_read_times_out_and_a_connect_to_a_name_with_no_time_does()
 {
    let _s = serial();
    // The reader never reads, so a write of 64 MB cannot end. A name is searched for on
    // another thread, which a call with no time does not wait for.
    let src = "function holder(l: Listener, done: Channel<I64>) -> Unit
effects { net }
{
  match net_accept(l) {
    Ok(c) => {
      const _ = receive<I64>(done)
      net_close(c)
    }
    Err(_) => {}
  }
}

function big() -> Bytes {
  var b = b\"0123456789abcdef\"
  var i = 0
  while i < 22 {
    b = bytes_concat(b, b)
    i = i + 1
  }
  return b
}

function main() -> Unit
effects { io, net, clock }
{
  match net_connect_within(\"localhost:1\", 0) {
    Ok(_) => {
      print(\"connected\")
    }
    Err(e) => {
      print(e)
    }
  }
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      const done = channel<I64>(1)
      const t = spawn holder(l, done)
      match net_connect_within(net_listener_address(l), 60000) {
        Ok(c) => {
          match net_write_within(c, big(), 50) {
            Ok(_) => {
              print(\"written\")
            }
            Err(e) => {
              print(e)
            }
          }
          net_close(c)
        }
        Err(e) => {
          print(e)
        }
      }
      send<I64>(done, 0)
      wait<Unit>(t)
    }
    Err(e) => {
      print(e)
    }
  }
}
";
    each_way_prints(src, "timed out\ntimed out\n");
}

#[test]
fn two_tasks_that_read_one_connection_with_a_time_limit_both_time_out_and_the_bytes_stay() {
    let _s = serial();
    // One reader holds the direction and waits for bytes, the other waits its turn: the
    // time counts both waits. The bytes written after are read by `main`.
    let src = format!(
        "{SAID}
function reader(c: Conn) -> Text
effects {{ net, clock }}
{{
  match net_read_within(c, 100, 50) {{
    Ok(_) => {{
      return \"bytes\"
    }}
    Err(e) => {{
      return e
    }}
  }}
}}

function client(address: Text, go: Channel<I64>) -> Unit
effects {{ net }}
{{
  match net_connect(address) {{
    Ok(c) => {{
      const _ = receive<I64>(go)
      const _ = net_write(c, b\"late\")
      const _ = receive<I64>(go)
      net_close(c)
    }}
    Err(_) => {{}}
  }}
}}

function main() -> Unit
effects {{ io, net, clock }}
{{
  match net_listen(\"127.0.0.1:0\") {{
    Ok(l) => {{
      const go = channel<I64>(1)
      const t = spawn client(net_listener_address(l), go)
      match net_accept(l) {{
        Ok(c) => {{
          const a = spawn reader(c)
          const b = spawn reader(c)
          print(wait<Text>(a))
          print(wait<Text>(b))
          send<I64>(go, 0)
          said(net_read_within(c, 100, 60000))
          send<I64>(go, 0)
          said(net_read_within(c, 100, 60000))
        }}
        Err(e) => {{
          print(e)
        }}
      }}
      wait<Unit>(t)
    }}
    Err(e) => {{
      print(e)
    }}
  }}
}}
"
    );
    each_way_prints(&src, "timed out\ntimed out\nlate\n\n");
}

/// `PAIRS` pairs of tasks. In each, one task sends 100 numbers on a channel of capacity
/// 1, each after a sleep of 1 ms, and the other receives them with a time limit of 1 ms,
/// so the time of a receive and the send it waits for come at the same moment. Each
/// receiver says whether it got every number once, in order.
fn channel_race(pairs: usize) -> String {
    format!(
        "function sender(c: Channel<I64>, go: Channel<I64>, n: I64) -> Unit
effects {{ clock }}
{{
  const _ = receive<I64>(go)
  var i = 0
  while i < n {{
    sleep_ms(1)
    send<I64>(c, i)
    i = i + 1
  }}
}}

function receiver(c: Channel<I64>, go: Channel<I64>, n: I64) -> I64
effects {{ clock }}
{{
  // The sender has not started: this call times out.
  match receive_within<I64>(c, 1) {{
    Ok(_) => {{
      return 0
    }}
    Err(e) => {{
      if e != timed_out() {{
        return 0
      }}
    }}
  }}
  send<I64>(go, 0)
  var next = 0
  while next < n {{
    match receive_within<I64>(c, 1) {{
      Ok(Some(v)) => {{
        if v != next {{
          return 0
        }}
        next = next + 1
      }}
      Ok(None) => {{
        return 0
      }}
      Err(e) => {{
        if e != timed_out() {{
          return 0
        }}
      }}
    }}
  }}
  // No number is left, and none comes twice.
  match receive_within<I64>(c, 0) {{
    Err(_) => {{
      return 1
    }}
    Ok(_) => {{
      return 0
    }}
  }}
}}

function main() -> Unit
effects {{ io, clock }}
{{
  var rs: List<Task<I64>> = []
  var ss: List<Task<Unit>> = []
  var i = 0
  while i < {pairs} {{
    const c = channel<I64>(1)
    const go = channel<I64>(1)
    ss = list_push<Task<Unit>>(ss, spawn sender(c, go, 100))
    rs = list_push<Task<I64>>(rs, spawn receiver(c, go, 100))
    i = i + 1
  }}
  var right = 0
  for r in rs {{
    right = right + wait<I64>(r)
  }}
  for s in ss {{
    wait<Unit>(s)
  }}
  print(text_of_int(right))
}}
"
    )
}

/// The same with a connection: the writer sends byte `i % 251` after each sleep of 1 ms,
/// and the reader reads with a time limit of 1 ms until it has 100 bytes.
fn socket_race(pairs: usize) -> String {
    format!(
        "function writer(address: Text, go: Channel<I64>, n: I64) -> Unit
effects {{ net, clock }}
{{
  match net_connect(address) {{
    Ok(c) => {{
      const _ = receive<I64>(go)
      var i = 0
      while i < n {{
        sleep_ms(1)
        const _ = net_write(c, bytes_push(b\"\", u8_wrap(i % 251)))
        i = i + 1
      }}
      net_close(c)
    }}
    Err(_) => {{}}
  }}
}}

function reader(c: Conn, go: Channel<I64>, n: I64) -> I64
effects {{ net, clock }}
{{
  // The writer has not started: this call times out.
  match net_read_within(c, 16, 1) {{
    Ok(_) => {{
      return 0
    }}
    Err(e) => {{
      if e != timed_out() {{
        return 0
      }}
    }}
  }}
  send<I64>(go, 0)
  var next = 0
  while next < n {{
    match net_read_within(c, 16, 1) {{
      Ok(b) => {{
        if bytes_length(b) == 0 {{
          return 0
        }}
        var k = 0
        while k < bytes_length(b) {{
          if int_of_u8(b[k]) != next % 251 {{
            return 0
          }}
          next = next + 1
          k = k + 1
        }}
      }}
      Err(e) => {{
        if e != timed_out() {{
          return 0
        }}
      }}
    }}
  }}
  // Then the end of the stream, and no byte more.
  match net_read_within(c, 16, 60000) {{
    Ok(b) => {{
      if bytes_length(b) == 0 {{
        return 1
      }}
      return 0
    }}
    Err(_) => {{
      return 0
    }}
  }}
}}

function main() -> Unit
effects {{ io, net, clock }}
{{
  match net_listen(\"127.0.0.1:0\") {{
    Ok(l) => {{
      var rs: List<Task<I64>> = []
      var ws: List<Task<Unit>> = []
      var i = 0
      while i < {pairs} {{
        const go = channel<I64>(1)
        ws = list_push<Task<Unit>>(ws, spawn writer(net_listener_address(l), go, 100))
        match net_accept(l) {{
          Ok(c) => {{
            rs = list_push<Task<I64>>(rs, spawn reader(c, go, 100))
          }}
          Err(e) => {{
            print(e)
          }}
        }}
        i = i + 1
      }}
      var right = 0
      for r in rs {{
        right = right + wait<I64>(r)
      }}
      for w in ws {{
        wait<Unit>(w)
      }}
      print(text_of_int(right))
    }}
    Err(e) => {{
      print(e)
    }}
  }}
}}
"
    )
}

/// Ends the pause of the poller when it is dropped, also when the test fails.
struct Paused;

impl Paused {
    /// Makes the poller sleep `ms` milliseconds after it woke and before it tells the
    /// sockets and the timers, so the events and the timers that came due meanwhile are
    /// told in one pass: a time and the event it races with come at the same moment.
    fn for_ms(ms: u64) -> Paused {
        rift::poller::pause_before_ready(ms);
        Paused
    }
}

impl Drop for Paused {
    fn drop(&mut self) {
        rift::poller::pause_before_ready(0);
    }
}

#[test]
fn ten_thousand_rounds_of_a_time_that_ends_as_the_message_comes_lose_and_repeat_no_message() {
    let _s = serial();
    const PAIRS: usize = 100;
    let ws = workspace(&[("t.rift", &program(&channel_race(PAIRS)))]);
    let want = format!("{PAIRS}\n");
    let _p = Paused::for_ms(1);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let (out, r, trace) = record(&ws, mode, None, tasks);
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            assert_eq!(out, want, "{what}: a receiver lost or repeated a message");
            // Both ways happened: each receiver's first call timed out, before its
            // sender started, and each got 100 values.
            assert!(trace.contains(r#""op":"timed_out""#), "{what}");
            for on in [1, 8] {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok((want.clone(), None)),
                    "{what}, replayed on {on}"
                );
            }
            every_stack_unmapped(&what);
        }
    }
}

#[test]
fn ten_thousand_rounds_of_a_time_that_ends_as_the_byte_comes_lose_and_repeat_no_byte() {
    let _s = serial();
    const PAIRS: usize = 100;
    let ws = workspace(&[("t.rift", &program(&socket_race(PAIRS)))]);
    let want = format!("{PAIRS}\n");
    let _p = Paused::for_ms(1);
    // Every thread count in the default mode, and one in each other mode: each run
    // makes 100 connections, and the machine holds each closed port for 30 seconds.
    for (mode, tasks) in [
        (Native::Typed, 1),
        (Native::Typed, 2),
        (Native::Typed, 8),
        (Native::Tir, 8),
        (Native::Off, 8),
    ] {
        let what = format!("{mode:?} on {tasks}");
        let (out, r, trace) = record(&ws, mode, None, tasks);
        assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
        assert_eq!(out, want, "{what}: a reader lost or repeated a byte");
        assert!(trace.contains(r#""values":["timed out"]"#), "{what}");
        for on in [1, 8] {
            assert_eq!(
                replay_on(&ws, mode, None, on, &trace),
                Ok((want.clone(), None)),
                "{what}, replayed on {on}"
            );
        }
        every_stack_unmapped(&what);
    }
}

/// 300 tasks wait a minute for a message nobody sends, 300 for a connection nobody
/// makes, and one reads a connection whose other side is silent; then `main` does `last`.
fn waiting_with_limits(ret: &str, last: &str) -> String {
    program(&format!(
        "function on_channel(c: Channel<I64>) -> Unit
effects {{ clock }}
{{
  const _ = receive_within<I64>(c, 60000)
}}

function on_listener(l: Listener) -> Unit
effects {{ net, clock }}
{{
  const _ = net_accept_within(l, 60000)
}}

function on_conn(l: Listener) -> Unit
effects {{ net, clock }}
{{
  match net_connect(net_listener_address(l)) {{
    Ok(c) => {{
      const _ = net_read_within(c, 100, 60000)
    }}
    Err(_) => {{}}
  }}
}}

function spin() -> I64 {{
  var i = 0
  while i >= 0 {{
    i = i + 1
  }}
  return i
}}

function main() -> {ret}
effects {{ io, net, clock }}
{{
  const c = channel<I64>(1)
  match net_listen(\"127.0.0.1:0\") {{
    Ok(l) => {{
      const r = spawn on_conn(l)
      var i = 0
      while i < 300 {{
        const a = spawn on_channel(c)
        const b = spawn on_listener(l)
        i = i + 1
      }}
    }}
    Err(e) => {{
      print(e)
    }}
  }}
  sleep_ms(50)
  {last}
}}
"
    ))
}

#[test]
fn a_stop_while_tasks_wait_a_minute_with_a_time_limit_ends_the_run_at_once() {
    let _s = serial();
    // The step limit.
    let src = waiting_with_limits("Unit", "print(text_of_int(spin()))");
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}, the step limit");
            let pool = threads("rift-task");
            let start = Instant::now();
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, Some(2_000_000), tasks);
            assert!(by_step_limit(&o), "{what}: {:?}", o.result);
            assert!(start.elapsed() < GUARD, "{what}");
            assert_eq!(rift::poller::timers_set(), 0, "{what}: a timer is left set");
            no_thread_left("rift-task", pool, &what);
            every_stack_unmapped(&what);
        }
    }
    // An entry that returns `Err`.
    let src = waiting_with_limits("Result<Unit, Text>", "return Err(\"the entry failed\")");
    let ws = workspace(&[("t.rift", &src)]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}, an entry that returns Err");
            let start = Instant::now();
            let (_, r, _) = record(&ws, mode, None, tasks);
            let v = r.unwrap_or_else(|t| panic!("{what}: {}", t.message));
            assert_eq!(
                rift::host::Returned::of_value(&v),
                rift::host::Returned::Err("the entry failed".into()),
                "{what}"
            );
            assert!(start.elapsed() < GUARD, "{what}");
            assert_eq!(rift::poller::timers_set(), 0, "{what}: a timer is left set");
            every_stack_unmapped(&what);
        }
    }
}

#[test]
fn a_run_whose_entry_returned_while_tasks_wait_with_a_time_limit_ends_when_their_time_does() {
    let _s = serial();
    // After an entry that ended well the run waits for a time limit as for a sleep: no
    // task is stopped as one that waits on the network without a limit is.
    let src = "function on_channel(c: Channel<I64>) -> Unit
effects { io, clock }
{
  match receive_within<I64>(c, 100) {
    Ok(_) => {
      print(\"a message\")
    }
    Err(e) => {
      print(e)
    }
  }
}

function on_listener(l: Listener) -> Unit
effects { io, net, clock }
{
  match net_accept_within(l, 100) {
    Ok(_) => {
      print(\"a connection\")
    }
    Err(e) => {
      print(e)
    }
  }
}

function main() -> Unit
effects { io, net, clock }
{
  const c = channel<I64>(1)
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      const a = spawn on_channel(c)
      const b = spawn on_listener(l)
    }
    Err(e) => {
      print(e)
    }
  }
}
";
    let ws = workspace(&[("t.rift", &program(src))]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let start = Instant::now();
            let (out, r, trace) = record(&ws, mode, None, tasks);
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            assert_eq!(out, "timed out\ntimed out\n", "{what}");
            assert!(start.elapsed() >= Duration::from_millis(100), "{what}");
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

#[test]
fn every_task_waiting_is_not_reported_while_a_time_limit_runs_and_is_after() {
    let _s = serial();
    // A task waits 50 ms for a message nobody sends; `main` waits for one for good. The
    // run reports that every task waits only when the time of the task ended.
    let src = "function limited(c: Channel<I64>) -> Unit
effects { io, clock }
{
  match receive_within<I64>(c, 50) {
    Ok(_) => {
      print(\"a message\")
    }
    Err(e) => {
      print(e)
    }
  }
}

function main() -> Unit
effects { io, clock }
{
  const c = channel<I64>(1)
  const never = channel<I64>(1)
  const t = spawn limited(c)
  const _ = receive<I64>(never)
}
";
    let ws = workspace(&[("t.rift", &program(src))]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let start = Instant::now();
            let (out, r, trace) = record(&ws, mode, None, tasks);
            let trap = r.expect_err("every task waits");
            assert_eq!(trap.message, rift::tasks::EVERY_TASK_WAITS, "{what}");
            assert_eq!(out, "timed out\n", "{what}");
            assert!(start.elapsed() >= Duration::from_millis(50), "{what}");
            let waiting: Vec<String> = (trap.waiting.iter())
                .map(|w| format!("{} {}", w.task, w.waits))
                .collect();
            assert_eq!(waiting, [" receive"], "{what}");
            for on in [1, 8] {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok((out.clone(), Some(rift::tasks::EVERY_TASK_WAITS.into()))),
                    "{what}, replayed on {on}"
                );
            }
        }
    }
}

#[test]
fn the_largest_and_the_smallest_time_limit_have_a_defined_result() {
    let _s = serial();
    // The largest number of milliseconds is no limit: the call is a `receive`, and the
    // value comes. The smallest does not wait.
    let src = format!(
        "{SHOW}
function late(c: Channel<I64>) -> Unit
effects {{ clock }}
{{
  sleep_ms(20)
  send<I64>(c, 5)
}}

function main() -> Unit
effects {{ io, clock }}
{{
  const c = channel<I64>(1)
  show(receive_within<I64>(c, -9223372036854775807 - 1))
  const t = spawn late(c)
  show(receive_within<I64>(c, 9223372036854775807))
  wait<Unit>(t)
}}
"
    );
    each_way_prints(&src, "the time ended\n5\n");
    assert_eq!(rift::poller::timers_set(), 0);
}

#[test]
fn a_trace_of_another_program_diverges_at_the_call_with_a_time_limit() {
    let _s = serial();
    let src = format!(
        "{SHOW}
function main() -> Unit
effects {{ io, clock }}
{{
  const c = channel<I64>(1)
  show(receive_within<I64>(c, 10))
  send<I64>(c, 1)
  show(receive_within<I64>(c, 10))
}}
"
    );
    let ws = workspace(&[("t.rift", &program(&src))]);
    // The other program sends first, so its first call would get a value.
    let other = src.replace(
        "  show(receive_within<I64>(c, 10))\n  send<I64>(c, 1)",
        "  send<I64>(c, 1)\n  show(receive_within<I64>(c, 10))",
    );
    assert_ne!(other, src);
    let changed = workspace(&[("t.rift", &program(&other))]);
    for mode in MODES {
        let (out, _, trace) = record(&ws, mode, None, 8);
        assert_eq!(out, "the time ended\n1\n", "{mode:?}");
        let lines: Vec<&str> = trace.lines().skip(1).collect();
        assert_eq!(
            lines[0], r##"{"channel":"#1","op":"timed_out"}"##,
            "{mode:?}"
        );
        assert!(
            lines.contains(&r##"{"channel":"#1","op":"receive","n":1}"##),
            "{mode:?}: {trace}"
        );
        for on in [1, 8] {
            let e = (replay_on(&changed, mode, None, on, &trace)).expect_err("the replay diverges");
            assert!(
                e.contains(
                    "the trace has receive_within timed out on channel #1, but the program \
                     called send on channel #1"
                ),
                "{mode:?} on {on}: {e}"
            );
        }
    }
}

/// The resident memory of this process, in KB, as `ps` reports it.
fn resident_kb() -> u64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

#[test]
fn a_hundred_thousand_timers_set_and_cancelled_by_their_events_leave_no_timer_and_no_memory() {
    let _s = serial();
    // On one thread each `receive_within` finds its channel empty, sets a timer for a
    // minute, and waits; the other task then sends, which ends the wait, and the
    // receiver takes its timer out. 900 tasks first wait at once, so the table of
    // timers grows, and gives its memory back when the last of them is gone.
    let src = "function answer(asks: Channel<I64>, answers: Channel<I64>) -> Unit {
  var going = true
  while going {
    match receive<I64>(asks) {
      Some(v) => {
        send<I64>(answers, v)
      }
      None => {
        going = false
      }
    }
  }
}

function one(c: Channel<I64>, ready: Channel<I64>) -> I64
effects { clock }
{
  send<I64>(ready, 1)
  match receive_within<I64>(c, 60000) {
    Ok(Some(v)) => {
      return v
    }
    Ok(None) => {
      return 0
    }
    Err(_) => {
      return 0
    }
  }
}

function main() -> Unit
effects { io, clock }
{
  const c = channel<I64>(1)
  var ts: List<Task<I64>> = []
  var i = 0
  const ready = channel<I64>(900)
  while i < 900 {
    ts = list_push<Task<I64>>(ts, spawn one(c, ready))
    i = i + 1
  }
  // On one thread a task that said it is ready goes on to its wait before `main` runs
  // again: every one of them waits with a timer when the last said so.
  i = 0
  while i < 900 {
    const _ = receive<I64>(ready)
    i = i + 1
  }
  i = 0
  while i < 900 {
    send<I64>(c, 1)
    i = i + 1
  }
  var got = 0
  for t in ts {
    got = got + wait<I64>(t)
  }
  const asks = channel<I64>(1)
  const answers = channel<I64>(1)
  const a = spawn answer(asks, answers)
  i = 0
  while i < 100000 {
    send<I64>(asks, 1)
    match receive_within<I64>(answers, 60000) {
      Ok(Some(v)) => {
        got = got + v
      }
      Ok(None) => {}
      Err(_) => {}
    }
    i = i + 1
  }
  close<I64>(asks)
  wait<Unit>(a)
  print(text_of_int(got))
}
";
    let ws = workspace(&[("t.rift", &program(src))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let run = |what: &str| {
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        let limits = limits(Native::Typed, None, 1);
        let r = vm::run(&ws, main, Vec::new(), &mut host, limits);
        assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
        drop(host);
        assert_eq!(String::from_utf8(out).unwrap(), "100900\n", "{what}");
    };
    // Once before the measure, so the stacks and the tables of the run are there.
    run("the first run");
    every_stack_unmapped("the first run");
    let (before, timers) = (resident_kb(), rift::poller::timers_ever_set());
    let slots = rift::poller::timer_slots();
    run("the second run");
    every_stack_unmapped("the second run");
    let after = resident_kb();
    let set = rift::poller::timers_ever_set() - timers;
    // The 900 tasks and the 100,000 calls each set at least one timer.
    assert!(set >= 100_900, "{set} timers were set");
    assert_eq!(rift::poller::timers_set(), 0, "a timer is left set");
    // The table did not grow: a timer that its event cancelled gave its slot back. It
    // holds the slots of the most timers ever set at once in this process, which an
    // earlier test of this file may have made 999, and this run sets 900 at once.
    let slots_after = rift::poller::timer_slots();
    assert!(
        slots_after <= slots.max(900),
        "the table of timers grew from {slots} to {slots_after} slots"
    );
    println!("resident memory: {before} KB before, {after} KB after {set} timers");
    // A timer left behind would hold its slot, 48 bytes, and its place in the heap, 16:
    // 6.5 MB for these. The bound is above what the allocator keeps of a run's own
    // memory from one run to the next.
    assert!(
        after < before + 4 * 1024,
        "the resident memory grew from {before} KB to {after} KB"
    );
}

#[test]
fn rift_trace_lists_a_receive_whose_time_ended_as_an_event_of_its_own() {
    let _s = serial();
    let src = format!(
        "{SHOW}
function main() -> Unit
effects {{ io, clock }}
{{
  const c = channel<I64>(1)
  show(receive_within<I64>(c, 10))
  send<I64>(c, 4)
  show(receive_within<I64>(c, 10))
}}
"
    );
    let ws = workspace(&[("t.rift", &program(&src))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let (_, _, trace) = record(&ws, Native::Typed, None, 1);
    for mode in MODES {
        for tasks in [1, 8] {
            let trace = read_trace(&trace).unwrap();
            let listing = rift::observe::replay(
                &ws,
                main,
                trace,
                limits(mode, None, tasks),
                rift::observe::VALUE_BYTES,
            );
            let query = rift::observe::Query::default();
            let lines = rift::observe::lines(&listing, &query, rift::observe::Format::Text);
            let kinds: Vec<&str> = (lines.iter())
                .map(|l| l.split_whitespace().nth(3).unwrap_or(""))
                .collect();
            assert_eq!(
                kinds,
                ["timed_out", "effect", "send", "receive", "effect", "return"],
                "{mode:?} on {tasks}: {lines:#?}"
            );
            assert!(lines[0].contains("timed_out #1"), "{}", lines[0]);
            assert!(lines[3].contains("#1 n=1"), "{}", lines[3]);
        }
    }
}

/// Plan 094, review: a limit too far for the clock is no limit, so the run reports a
/// task that waits with one as it reports a task in the call without a limit.
#[test]
fn a_limit_too_far_for_the_clock_is_no_limit_when_every_task_waits_or_the_entry_returned() {
    let _s = serial();
    // Nobody sends: every task waits, and the entry is listed in `receive`.
    let src = "function main() -> Unit
effects { io, clock }
{
  const c = channel<I64>(1)
  match receive_within<I64>(c, 9223372036854775807) {
    Ok(_) => {
      print(\"a message\")
    }
    Err(e) => {
      print(e)
    }
  }
}
";
    let ws = workspace(&[("t.rift", &program(src))]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let (out, r, trace) = record(&ws, mode, None, tasks);
            let trap = r.expect_err("every task waits");
            assert_eq!(trap.message, rift::tasks::EVERY_TASK_WAITS, "{what}");
            assert_eq!(out, "", "{what}");
            let waiting: Vec<String> = (trap.waiting.iter())
                .map(|w| format!("{} {}", w.task, w.waits))
                .collect();
            assert_eq!(waiting, [" receive"], "{what}");
            for on in [1, 8] {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok((String::new(), Some(rift::tasks::EVERY_TASK_WAITS.into()))),
                    "{what}, replayed on {on}"
                );
            }
        }
    }
    // The entry returns while a task reads a silent connection with such a limit, and
    // another accepts with one: the run stops and lists them. Connect in
    // the entry so it cannot return while the reader is still connecting.
    let src = "function reader(l: Listener, c: Conn) -> Unit
effects { net, clock }
{
  const _ = net_read_within(c, 100, 9223372036854775807)
  // The listener lives until here, so the connection that waits in it stays open.
  net_close_listener(l)
}

function acceptor(l: Listener) -> Unit
effects { net, clock }
{
  const _ = net_accept_within(l, 9223372036854775807)
}

function main() -> Unit
effects { io, net, clock }
{
  // The reader's connection waits in the first listener, which nobody accepts on.
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      match net_connect(net_listener_address(l)) {
        Ok(c) => {
          const a = spawn reader(l, c)
          match net_listen(\"127.0.0.1:0\") {
            Ok(other) => {
              const b = spawn acceptor(other)
            }
            Err(e) => {
              print(e)
            }
          }
        }
        Err(e) => {
          print(e)
        }
      }
    }
    Err(e) => {
      print(e)
    }
  }
}
";
    let ws = workspace(&[("t.rift", &program(src))]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let start = Instant::now();
            let (_, r, _) = record(&ws, mode, None, tasks);
            let trap = r.expect_err("the run stops");
            assert_eq!(trap.message, rift::tasks::STRANDED, "{what}");
            let waiting: Vec<String> = (trap.waiting.iter())
                .map(|w| format!("{} {}", w.task, w.waits))
                .collect();
            assert_eq!(
                waiting,
                ["1 net_read_within", "2 net_accept_within"],
                "{what}"
            );
            assert!(start.elapsed() < GUARD, "{what}");
            assert_eq!(rift::poller::timers_set(), 0, "{what}: a timer is left set");
            every_stack_unmapped(&what);
        }
    }
}

/// Plan 094, review: a wait whose timer cannot be set gives back the stack of the
/// scheduler that it would have started.
#[test]
fn a_wait_whose_timer_cannot_be_set_returns_the_error_and_leaves_no_stack_mapped() {
    let _s = serial();
    // On one thread the first wait of the entry starts the scheduler, on a stack of its
    // own. A task was spawned, so the wait would leave its thread.
    let src = "function idle() -> Unit {
}

function main() -> Unit
effects { io, net, clock }
{
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      const t = spawn idle()
      match net_accept_within(l, 60000) {
        Ok(_) => {
          print(\"a connection\")
        }
        Err(e) => {
          print(e)
        }
      }
    }
    Err(e) => {
      print(e)
    }
  }
}
";
    let ws = workspace(&[("t.rift", &program(src))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        let what = format!("{mode:?}");
        rift::poller::fail_sets(1);
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, 1));
        rift::poller::fail_sets(0);
        drop(host);
        assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "cannot set a timer: a test made this call fail\n",
            "{what}"
        );
        // A run frees its spare stacks when it ends: one that was not given back stays
        // mapped.
        every_stack_unmapped(&what);
    }
}

/// A wait of a test that passes its bound ends the test's process with what it waited
/// for (`common::Bound`), where a panic would leave the test's threads waiting. The test
/// runs itself as a child process, which waits past a bound of 200 ms.
#[test]
fn a_wait_past_its_bound_ends_the_process_and_says_what_it_waited_for() {
    const NAME: &str = "a_wait_past_its_bound_ends_the_process_and_says_what_it_waited_for";
    if std::env::var("RIFT_BOUND_PROBE").is_ok() {
        let _bound = common::Bound::new("a probe that never comes", Duration::from_millis(200));
        std::thread::sleep(Duration::from_secs(120));
        return;
    }
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", NAME, "--nocapture"])
        .env("RIFT_BOUND_PROBE", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let out = common::bounded("the end of the probe", || child.wait_with_output()).unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(101), "{said}");
    assert!(
        said.contains("waited more than 0 s for a probe that never comes"),
        "{said}"
    );
    // A bound that is dropped in time ends nothing.
    drop(common::Bound::new("nothing", Duration::from_millis(1)));
    std::thread::sleep(Duration::from_millis(50));
}

/// Plan 094, review: a sleep too far for the clock never ends, so it is a wait like one
/// for a message nobody sends: it keeps no run alive after the entry returned, and the
/// run that settles with it lists it.
#[test]
fn a_sleep_too_far_for_the_clock_is_listed_when_every_task_waits_and_keeps_no_run_alive() {
    let _s = serial();
    // The entry sleeps for ever and a task waits for a message nobody sends.
    let both_wait = "function waiter(c: Channel<I64>) -> Unit {
  const _ = receive<I64>(c)
}

function main() -> Unit
effects { io, clock }
{
  const c = channel<I64>(1)
  const t = spawn waiter(c)
  print(\"before\")
  sleep_ms(9223372036854775807)
  print(\"after\")
}
";
    // The entry returns while a task sleeps for ever.
    let returned = "function sleeper() -> Unit
effects { io, clock }
{
  sleep_ms(9223372036854775807)
  print(\"after\")
}

function main() -> Unit
effects { io, clock }
{
  const t = spawn sleeper()
  sleep_ms(20)
  print(\"main returns\")
}
";
    for (src, out_want, listed) in [
        (both_wait, "before\n", vec![" sleep_ms", "1 receive"]),
        (returned, "main returns\n", vec!["1 sleep_ms"]),
    ] {
        let ws = workspace(&[("t.rift", &program(src))]);
        for mode in MODES {
            for tasks in TASKS {
                let what = format!("{mode:?} on {tasks}");
                let start = Instant::now();
                let (out, r, trace) = record(&ws, mode, None, tasks);
                let trap = r.expect_err("every task waits");
                assert_eq!(trap.message, rift::tasks::EVERY_TASK_WAITS, "{what}");
                assert_eq!(out, out_want, "{what}");
                let waiting: Vec<String> = (trap.waiting.iter())
                    .map(|w| format!("{} {}", w.task, w.waits))
                    .collect();
                assert_eq!(waiting, listed, "{what}");
                assert!(start.elapsed() < GUARD, "{what}");
                assert_eq!(rift::poller::timers_set(), 0, "{what}: a timer is left set");
                // The sleep has no line, and the replay stops the same way.
                assert!(!trace.contains("9223372036854775807"), "{what}: {trace}");
                for on in [1, 8] {
                    assert_eq!(
                        replay_on(&ws, mode, None, on, &trace),
                        Ok((out.clone(), Some(rift::tasks::EVERY_TASK_WAITS.into()))),
                        "{what}, replayed on {on}"
                    );
                }
                every_stack_unmapped(&what);
            }
        }
    }
}

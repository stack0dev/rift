//! Slow effects (plan 085): `read_line`, `process_run`, `process_run_in`, and the `fs`
//! effects may wait for the world. While one waits, its task leaves its thread and the
//! host's lock: other tasks print, read, and run processes meanwhile, on one thread too
//! once a task waited. A replay performs nothing and replays byte-equal on 1 and 8
//! threads. A stop while slow effects run ends the run at once and kills the children it
//! started.
//!
//! Each program runs in the `off`, `tir`, and `typed` modes on 1 and 8 threads. The tests
//! count the threads and descriptors of the whole process, so each takes `SERIAL` for
//! its whole run.

mod common;

use std::collections::BTreeSet;
use std::fs::File;
use std::io::Write;
use std::os::fd::FromRawFd;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use common::TestDir;
use common::modes::*;
use rift::host::{LiveHost, ReplayHost, Trace, read_trace, write_trace};
use rift::store::Workspace;
use rift::vm::{self, Limits, Native, Trap};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];
const TASKS: [usize; 2] = [1, 8];

static SERIAL: Mutex<()> = Mutex::new(());

/// Holds the other tests of this file back while it lives.
fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

fn limits(native: Native, max_steps: Option<u64>, tasks: usize) -> Limits {
    Limits {
        max_steps,
        native,
        tasks,
    }
}

/// A pipe: the end a run reads, and the end the test writes.
fn pipe() -> (File, File) {
    let mut fds = [0; 2];
    // SAFETY: `fds` has room for the two descriptors `pipe` writes.
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0, "pipe failed");
    // SAFETY: each descriptor is new and owned by nothing else.
    unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) }
}

/// How many descriptors the process has open.
fn descriptors() -> usize {
    std::fs::read_dir("/dev/fd").unwrap().count()
}

/// Four tasks print and send a line each; another waits for a line of input and sends
/// it. `main` prints each message as it gets it.
const READER: &str = "function reader(c: Channel<Text>) -> Unit
effects { io }
{
  match read_line() {
    Some(line) => {
      send<Text>(c, \"line \" + line)
    }
    None => {
      send<Text>(c, \"no line\")
    }
  }
}

function printer(k: I64, c: Channel<Text>) -> I64
effects { io }
{
  print(\"task \" + text_of_int(k))
  send<Text>(c, \"done \" + text_of_int(k))
  return k
}

function main() -> Unit
effects { io }
{
  const c = channel<Text>(8)
  const r = spawn reader(c)
  var ps: List<Task<I64>> = []
  for k in list_range(1, 5) {
    ps = list_push<Task<I64>>(ps, spawn printer(k, c))
  }
  for _ in list_range(0, 5) {
    match receive<Text>(c) {
      Some(m) => {
        print(m)
      }
      None => {
        print(\"closed\")
      }
    }
  }
  var sum = 0
  for t in ps {
    sum = sum + wait<I64>(t)
  }
  const _ = wait<Unit>(r)
  print(text_of_int(sum))
}
";

/// Runs `main` of `ws` in `mode` on `tasks` threads, reading lines from a pipe into which
/// `feed` writes, on a thread of its own. The output, the trace, and how the run ended.
fn run_reading(
    ws: &Workspace,
    mode: Native,
    tasks: usize,
    feed: impl FnOnce(File) + Send,
) -> (String, String, Result<(), Trap>) {
    let main = vm::find_entry(ws, None).unwrap();
    let (read, write) = pipe();
    let mut out = Vec::new();
    let (trace, r) = std::thread::scope(|s| {
        s.spawn(move || feed(write));
        let mut host = LiveHost::new(&mut out, true).with_reader(read);
        let r = vm::run(ws, main, Vec::new(), &mut host, limits(mode, None, tasks));
        let trace = Trace {
            entry: "t.main".into(),
            program: "p".into(),
            entries: host.recorded.take().unwrap(),
            returned: r.is_ok().then_some(rift::host::Returned::Ok),
            waiting: false,
        };
        (write_trace(&trace), r.map(|_| ()))
    });
    (String::from_utf8(out).unwrap(), trace, r)
}

/// Writes `line` after `delay`, then closes the pipe.
fn late(line: &'static str, delay: Duration) -> impl FnOnce(File) + Send {
    move |mut w| {
        std::thread::sleep(delay);
        writeln!(w, "{line}").unwrap();
    }
}

#[test]
#[ignore = "a slow effect holds the host and its thread until plan 085 step 3"]
fn a_task_that_waits_for_a_line_lets_four_tasks_print_and_finish_first() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(READER))]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let (out, _, r) =
                run_reading(&ws, mode, tasks, late("hello", Duration::from_millis(300)));
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            let lines: Vec<&str> = out.lines().collect();
            assert_eq!(lines.len(), 10, "{what}: {out}");
            // The four tasks printed and `main` got their results before the line came.
            let first: BTreeSet<&str> = lines[..8].iter().copied().collect();
            let expected: BTreeSet<String> = (1..5)
                .flat_map(|k| [format!("task {k}"), format!("done {k}")])
                .collect();
            let expected: BTreeSet<&str> = expected.iter().map(String::as_str).collect();
            assert_eq!(first, expected, "{what}: {out}");
            assert_eq!(&lines[8..], ["line hello", "10"], "{what}: {out}");
            if tasks == 1 {
                // One thread: the order the program fixes, the line last.
                assert_eq!(
                    out,
                    "task 1\ndone 1\ntask 2\ndone 2\ntask 3\ndone 3\ntask 4\ndone 4\nline hello\n10\n",
                    "{what}"
                );
            }
        }
    }
}

/// `n` tasks each run `program` with `args` (Rift list syntax) and send their number and
/// the process's status; `main` prints each as it gets it, then the sum of the numbers.
fn processes(n: i64, program_name: &str, args: &str) -> String {
    program(&format!(
        "function run(k: I64, c: Channel<Text>) -> I64
effects {{ process }}
{{
  match process_run(\"{program_name}\", {args}) {{
    Ok(o) => {{
      send<Text>(c, text_of_int(k) + \" \" + text_of_int(o.status))
    }}
    Err(e) => {{
      send<Text>(c, text_of_int(k) + \" \" + e)
    }}
  }}
  return k
}}

function main() -> Unit
effects {{ io, process }}
{{
  const c = channel<Text>(8)
  var ts: List<Task<I64>> = []
  for k in list_range(0, {n}) {{
    ts = list_push<Task<I64>>(ts, spawn run(k, c))
  }}
  for _ in list_range(0, {n}) {{
    match receive<Text>(c) {{
      Some(m) => {{
        print(m)
      }}
      None => {{
        print(\"closed\")
      }}
    }}
  }}
  var sum = 0
  for t in ts {{
    sum = sum + wait<I64>(t)
  }}
  print(text_of_int(sum))
}}
"
    ))
}

/// Runs `main` of `ws` in `mode` on `tasks` threads with a recording host: the output,
/// the trace, and the time the run took.
fn record(ws: &Workspace, mode: Native, tasks: usize) -> (String, String, Duration) {
    let main = vm::find_entry(ws, None).unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    let start = Instant::now();
    let r = vm::run(ws, main, Vec::new(), &mut host, limits(mode, None, tasks));
    let took = start.elapsed();
    assert!(r.is_ok(), "{:?}", r.err().map(|t| t.message));
    let trace = Trace {
        entry: "t.main".into(),
        program: "p".into(),
        entries: host.recorded.take().unwrap(),
        returned: Some(rift::host::Returned::Ok),
        waiting: false,
    };
    drop(host);
    (String::from_utf8(out).unwrap(), write_trace(&trace), took)
}

/// Replays `trace` of `ws` in `mode` on `tasks` threads: the output, or the error.
fn replay_on(ws: &Workspace, mode: Native, tasks: usize, trace: &str) -> Result<String, String> {
    let main = vm::find_entry(ws, None).unwrap();
    let trace = read_trace(trace).unwrap();
    let mut out = Vec::new();
    let mut host = ReplayHost::new(&mut out, trace);
    let r = vm::run(ws, main, Vec::new(), &mut host, limits(mode, None, tasks));
    let diverged = host.divergence.is_some();
    drop(host);
    match r {
        Ok(_) if !diverged => Ok(String::from_utf8(out).unwrap()),
        Ok(_) => Err("the replay diverged".into()),
        Err(t) => Err(t.message),
    }
}

/// The lines `processes(n, ..)` prints when each process ends with status 0, in any
/// order but the sum last.
fn every_result(out: &str, n: i64) -> bool {
    let mut lines: Vec<&str> = out.lines().collect();
    let sum = (0..n).sum::<i64>().to_string();
    if lines.pop() != Some(sum.as_str()) {
        return false;
    }
    let got: BTreeSet<&str> = lines.iter().copied().collect();
    let expected: BTreeSet<String> = (0..n).map(|k| format!("{k} 0")).collect();
    lines.len() == n as usize && got.iter().copied().eq(expected.iter().map(String::as_str))
}

#[test]
#[ignore = "a slow effect holds the host and its thread until plan 085 step 3"]
fn eight_tasks_that_each_run_a_process_of_three_tenths_of_a_second_end_in_under_six_tenths() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &processes(8, "sleep", "[\"0.3\"]"))]);
    for mode in MODES {
        for tasks in TASKS {
            let (out, _, took) = record(&ws, mode, tasks);
            assert!(every_result(&out, 8), "{mode:?} on {tasks}: {out}");
            assert!(
                took < Duration::from_millis(600),
                "{mode:?} on {tasks}: {took:?}"
            );
        }
    }
}

#[test]
fn two_hundred_tasks_that_each_run_a_process_get_every_result_and_leave_no_descriptor() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &processes(200, "true", "[]"))]);
    for mode in MODES {
        for tasks in TASKS {
            let before = descriptors();
            let (out, _, _) = record(&ws, mode, tasks);
            assert!(every_result(&out, 200), "{mode:?} on {tasks}: {out}");
            assert_eq!(descriptors(), before, "{mode:?} on {tasks}");
        }
    }
}

#[test]
#[ignore = "a slow effect holds the host and its thread until plan 085 step 3"]
fn fifty_recordings_of_a_line_read_late_and_of_eight_processes_replay_byte_equal() {
    let _s = serial();
    let reader = workspace(&[("t.rift", &program(READER))]);
    let sleepers = workspace(&[("t.rift", &processes(8, "sleep", "[\"0.3\"]"))]);
    let mut orders = BTreeSet::new();
    for i in 0..50 {
        let mode = MODES[i % 3];
        let tasks = TASKS[i / 3 % 2];
        let what = format!("recording {i}, {mode:?} on {tasks}");
        let (out, trace, r) = run_reading(
            &reader,
            mode,
            tasks,
            late("hello", Duration::from_millis(20)),
        );
        assert!(r.is_ok(), "{what}");
        for on in TASKS {
            assert_eq!(
                replay_on(&reader, mode, on, &trace),
                Ok(out.clone()),
                "{what}, the reader replayed on {on}"
            );
        }
        let (out, trace, _) = record(&sleepers, mode, tasks);
        assert!(every_result(&out, 8), "{what}: {out}");
        for on in TASKS {
            assert_eq!(
                replay_on(&sleepers, mode, on, &trace),
                Ok(out.clone()),
                "{what}, the processes replayed on {on}"
            );
        }
        orders.insert(out);
    }
    assert!(
        orders.len() >= 2,
        "50 recordings of eight processes gave one order, so replay was not tested"
    );
}

/// A task waits for a line; two others wait on a channel that nobody sends to, and
/// `main` waits for them.
const NEVER: &str = "function reader() -> Unit
effects { io }
{
  match read_line() {
    Some(line) => {
      print(\"line \" + line)
    }
    None => {
      print(\"no line\")
    }
  }
}

function waiter(c: Channel<I64>) -> I64 {
  match receive<I64>(c) {
    Some(v) => {
      return v
    }
    None => {
      return 0
    }
  }
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  const r = spawn reader()
  const w1 = spawn waiter(c)
  const w2 = spawn waiter(c)
  print(text_of_int(wait<I64>(w1) + wait<I64>(w2)))
  const _ = wait<Unit>(r)
}
";

#[test]
fn a_task_that_waits_for_a_line_keeps_a_run_whose_other_tasks_wait_going_until_the_input_ends() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(NEVER))]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let start = Instant::now();
            let (out, _, r) = run_reading(&ws, mode, tasks, |w| {
                std::thread::sleep(Duration::from_millis(300));
                drop(w);
            });
            // The reader got to the end of its input: the run did not stop before.
            assert_eq!(out, "no line\n", "{what}");
            assert!(start.elapsed() >= Duration::from_millis(300), "{what}");
            let trap = r.expect_err("every task waits once the input ended");
            assert_eq!(trap.message, "every task is waiting", "{what}");
            assert_eq!(trap.waiting.len(), 2, "{what}: {:?}", trap.waiting);
        }
    }
}

/// A task tells `main` that it starts, then runs a shell that writes its process id to
/// `pid` and becomes `sleep 30`. `main` waits until the file is there, then `last`.
fn sleeper(pid: &str, last: &str) -> String {
    program(&format!(
        "function child(c: Channel<I64>) -> I64
effects {{ process }}
{{
  send<I64>(c, 1)
  match process_run(\"sh\", [\"-c\", \"echo $$ > {pid}.part && mv {pid}.part {pid} && exec sleep 30\"]) {{
    Ok(o) => {{
      return o.status
    }}
    Err(e) => {{
      return -1
    }}
  }}
}}

function spin() -> I64 {{
  var i = 0
  while i >= 0 {{
    i = i + 1
  }}
  return i
}}

function main() -> Unit
effects {{ io, fs, process }}
{{
  const c = channel<I64>(1)
  const t = spawn child(c)
  const _ = receive<I64>(c)
  while !file_exists(\"{pid}\") {{
  }}
  {last}
  print(text_of_int(wait<I64>(t)))
}}
"
    ))
}

/// The process whose id the file `pid` holds is gone, within 10 seconds.
fn gone(pid: &std::path::Path, what: &str) {
    let text = std::fs::read_to_string(pid).unwrap_or_else(|e| panic!("{what}: {e}"));
    let id: libc::pid_t = text.trim().parse().unwrap();
    for _ in 0..1000 {
        // SAFETY: signal 0 checks that the process exists and sends nothing.
        if unsafe { libc::kill(id, 0) } != 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{what}: process {id} still runs");
}

#[test]
#[ignore = "a slow effect holds the host and its thread until plan 085 step 3"]
fn the_step_limit_while_a_process_of_thirty_seconds_runs_ends_the_run_at_once_and_kills_it() {
    let _s = serial();
    let dir = TestDir::new("p085-step-limit");
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let pid = dir.join(format!("{mode:?}-{tasks}"));
            let src = sleeper(pid.to_str().unwrap(), "print(text_of_int(spin()))");
            let ws = workspace(&[("t.rift", &src)]);
            let start = Instant::now();
            let (o, _) = run_entry_tasks(
                &ws,
                vm::find_entry(&ws, None).unwrap(),
                Vec::new(),
                mode,
                Some(5_000_000),
                tasks,
            );
            assert!(by_step_limit(&o), "{what}: {:?}", o.result);
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{what}: {:?}",
                start.elapsed()
            );
            gone(&pid, &what);
        }
    }
}

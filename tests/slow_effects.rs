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
use std::panic::{AssertUnwindSafe, catch_unwind};

use rift::host::{Begun, Host, LiveHost, ReplayHost, Trace, read_trace, write_trace};
use rift::store::Workspace;
use rift::tasks::TaskId;
use rift::value::Value;
use rift::vm::{self, Limits, Native, Trap};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];
const TASKS: [usize; 2] = [1, 8];

static SERIAL: Mutex<()> = Mutex::new(());

/// Holds the other tests of this file back while it lives. Every test of the file takes it:
/// the tests count the threads, descriptors, and calls of the whole process, which a test
/// that runs meanwhile moves. When it is dropped at the end
/// of a test that passed, every call the test left on a thread for blocking calls has
/// ended, within 20 seconds, and none of them panicked: a panic there reaches no task, so
/// only this count shows it (`rift::blocking::panics`).
struct Serial(#[allow(dead_code)] MutexGuard<'static, ()>);

fn serial() -> Serial {
    Serial(SERIAL.lock().unwrap_or_else(PoisonError::into_inner))
}

impl Drop for Serial {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        calls_ended("the end of the test");
    }
}

/// Waits up to 20 seconds until no call is left on a thread for blocking calls, and checks
/// that no call panicked there.
fn calls_ended(what: &str) {
    for _ in 0..2000 {
        if rift::blocking::unfinished() == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(rift::blocking::unfinished(), 0, "{what}: calls still run");
    assert_eq!(
        rift::blocking::panics(),
        0,
        "{what}: a thread for blocking calls panicked"
    );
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

unsafe extern "C" {
    /// This task's port.
    static mach_task_self_: libc::mach_port_t;
    /// Gives up a right to a Mach port: here, to a thread `task_threads` named.
    fn mach_port_deallocate(task: libc::mach_port_t, name: libc::mach_port_t) -> libc::c_int;
}

/// How many threads named `name` the process has: `rift-task` for a run's pool,
/// `rift::blocking::NAME` for blocking calls.
fn threads(name: &str) -> i32 {
    // SAFETY: the system sets this task's port before `main` and never changes it.
    let task = unsafe { mach_task_self_ };
    let mut list: libc::thread_act_array_t = std::ptr::null_mut();
    let mut count: libc::mach_msg_type_number_t = 0;
    // SAFETY: `task_threads` fills `list` with `count` thread ports of this task, in
    // memory it allocated, which is given back below.
    let kr = unsafe { libc::task_threads(task, &mut list, &mut count) };
    assert_eq!(kr, libc::KERN_SUCCESS, "task_threads failed");
    let mut named = 0;
    for i in 0..count as usize {
        // SAFETY: `list` holds `count` ports.
        let thread = unsafe { *list.add(i) };
        // SAFETY: `thread_extended_info` is a C struct of integers and bytes, for which all
        // zeros is a value; `thread_info` fills at most `n` of its words.
        let mut info: libc::thread_extended_info = unsafe { std::mem::zeroed() };
        let mut n = libc::THREAD_EXTENDED_INFO_COUNT;
        let kr = unsafe {
            libc::thread_info(
                thread,
                libc::THREAD_EXTENDED_INFO as libc::thread_flavor_t,
                (&mut info as *mut libc::thread_extended_info).cast(),
                &mut n,
            )
        };
        // SAFETY: the name is a C string within its array, which `zeroed` ends with 0.
        let shown = unsafe { std::ffi::CStr::from_ptr(info.pth_name.as_ptr()) };
        if kr == libc::KERN_SUCCESS && shown.to_bytes() == name.as_bytes() {
            named += 1;
        }
        // SAFETY: the port is one `task_threads` gave this task a right to.
        unsafe { mach_port_deallocate(task, thread) };
    }
    let bytes = count as usize * std::mem::size_of::<libc::thread_act_t>();
    // SAFETY: `list` is the memory `task_threads` allocated, of `bytes` bytes.
    unsafe { libc::vm_deallocate(task, list as libc::vm_address_t, bytes) };
    named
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
            stopped: None,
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
        stopped: None,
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
fn two_hundred_tasks_that_each_run_a_process_get_every_result_and_leave_no_thread_or_descriptor() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &processes(200, "true", "[]"))]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let (pool, before) = (threads("rift-task"), descriptors());
            let submitted = rift::blocking::submitted();
            let (out, _, _) = record(&ws, mode, tasks);
            assert!(every_result(&out, 200), "{what}: {out}");
            // Each process ran on a thread for blocking calls, at most `MOST` at once.
            assert_eq!(rift::blocking::submitted() - submitted, 200, "{what}");
            assert!(rift::blocking::peak() <= rift::blocking::MOST, "{what}");
            assert_eq!(descriptors(), before, "{what}");
            no_thread_left("rift-task", pool, &what);
            // The threads for blocking calls end `KEEP` after their last call.
            no_thread_left(rift::blocking::NAME, 0, &what);
            assert_eq!(rift::blocking::threads(), 0, "{what}");
        }
    }
}

/// A program with no `spawn` that reads `n` files.
fn reads(dir: &std::path::Path, n: usize) -> String {
    program(&format!(
        "function main() -> Unit
effects {{ io, fs }}
{{
  var total = 0
  for k in list_range(0, {n}) {{
    match file_read(\"{}/f\" + text_of_int(k % 10)) {{
      Ok(t) => {{
        total = total + text_length(t)
      }}
      Err(e) => {{
        print(e)
      }}
    }}
  }}
  print(text_of_int(total))
}}
",
        dir.display()
    ))
}

#[test]
fn a_program_with_no_spawn_reads_a_thousand_files_on_its_own_thread() {
    let _s = serial();
    let files: Vec<(String, String)> = (0..10).map(|k| (format!("f{k}"), "abc".into())).collect();
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let dir = TestDir::with_files("p085-reads", &files);
    let ws = workspace(&[("t.rift", &reads(&dir, 1000))]);
    for mode in MODES {
        for tasks in TASKS {
            let submitted = rift::blocking::submitted();
            let (out, _, _) = record(&ws, mode, tasks);
            assert_eq!(out, "3000\n", "{mode:?} on {tasks}");
            // Nothing else could run: no read went to a thread for blocking calls.
            assert_eq!(
                rift::blocking::submitted(),
                submitted,
                "{mode:?} on {tasks}"
            );
        }
    }
}

#[test]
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
            // The two waiters wait, and `main` too when it waits for one that runs on
            // another thread; the reader, task 1, ended.
            let waiting: Vec<String> = trap.waiting.iter().map(|w| w.task.to_string()).collect();
            assert!(
                waiting.contains(&"2".to_string())
                    && waiting.contains(&"3".to_string())
                    && !waiting.contains(&"1".to_string()),
                "{what}: {waiting:?}"
            );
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
fn the_step_limit_while_a_process_of_thirty_seconds_runs_ends_the_run_at_once_and_kills_it() {
    let _s = serial();
    let dir = TestDir::new("p085-step-limit");
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let pid = dir.join(format!("{mode:?}-{tasks}"));
            let src = sleeper(pid.to_str().unwrap(), "print(text_of_int(spin()))");
            let ws = workspace(&[("t.rift", &src)]);
            let pool = threads("rift-task");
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
            calls_ended(&what);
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
}

#[test]
fn a_panic_while_a_process_of_thirty_seconds_runs_reaches_the_caller_at_once_and_kills_it() {
    let _s = serial();
    let dir = TestDir::new("p085-panic");
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let pid = dir.join(format!("{mode:?}-{tasks}"));
            let src = sleeper(pid.to_str().unwrap(), "print(\"boom\")");
            let ws = workspace(&[("t.rift", &src)]);
            let main = vm::find_entry(&ws, None).unwrap();
            let pool = threads("rift-task");
            let start = Instant::now();
            let mut out = Vec::new();
            let r = catch_unwind(AssertUnwindSafe(|| {
                let mut host = PanicsAtBoom(LiveHost::new(&mut out, false));
                vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks))
            }));
            let payload = r.expect_err("the run panics");
            assert_eq!(payload.downcast_ref::<&str>(), Some(&"boom"), "{what}");
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{what}: {:?}",
                start.elapsed()
            );
            gone(&pid, &what);
            calls_ended(&what);
            no_thread_left("rift-task", pool, &what);
            every_stack_unmapped(&what);
        }
    }
}

/// `main` spawns a task that loops past any step limit, then runs a shell that writes its
/// process id to `pid` and becomes `sleep 120`. On one thread the job is queued while
/// `main` waits in the process: a waiting effect leaves the thread when other work exists,
/// so the job runs and meets the step limit, which ends the run.
fn spawn_then_wait(pid: &str) -> String {
    program(&format!(
        "function spin(n: I64) -> I64 {{
  var i = 0
  var s = 0
  while i < n {{
    s = s + i
    i = i + 1
  }}
  return s
}}

function main() -> Unit
effects {{ io, process }}
{{
  const t = spawn spin(100000000000)
  match process_run(\"sh\", [\"-c\", \"echo $$ > {pid}.part && mv {pid}.part {pid} && exec sleep 120\"]) {{
    Ok(o) => {{
      print(\"slept \" + text_of_int(o.status))
    }}
    Err(e) => {{
      print(e)
    }}
  }}
  print(text_of_int(wait<I64>(t)))
}}
"
    ))
}

#[test]
fn a_task_spawned_before_the_entry_waits_in_a_process_runs_meanwhile_and_its_step_limit_ends_the_run()
 {
    let _s = serial();
    let dir = TestDir::new("p085-spawn-then-wait");
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let pid = dir.join(format!("{mode:?}-{tasks}"));
            let ws = workspace(&[("t.rift", &spawn_then_wait(pid.to_str().unwrap()))]);
            let main = vm::find_entry(&ws, None).unwrap();
            let pool = threads("rift-task");
            let start = Instant::now();
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, Some(5_000_000), tasks);
            assert!(by_step_limit(&o), "{what}: {:?}", o.result);
            let took = start.elapsed();
            // Half the time the process sleeps: the run did not wait for it. Counting the
            // steps took up to 9 seconds at a machine load of 40 (plan 093).
            assert!(took < Duration::from_secs(60), "{what}: {took:?}");
            // The shell may not have written its id when the run stopped; one that did is
            // gone.
            if pid.exists() {
                gone(&pid, &what);
            }
            calls_ended(&what);
            no_thread_left("rift-task", pool, &what);
            every_stack_unmapped(&what);
        }
    }
}

#[test]
fn rift_run_of_a_task_spawned_before_a_process_stops_at_once_and_no_thread_panics() {
    let _s = serial();
    let dir = TestDir::new("p085-rift-run-stop");
    let pid = dir.join("pid");
    let src = spawn_then_wait(pid.to_str().unwrap()).replace("module t", "module stop");
    std::fs::write(dir.join("stop.rift"), src).unwrap();
    for mode in ["off", "tir", "typed"] {
        for tasks in ["1", "8"] {
            let what = format!("{mode} on {tasks}");
            let _ = std::fs::remove_file(&pid);
            let start = Instant::now();
            let out = std::process::Command::new(env!("CARGO_BIN_EXE_rift"))
                .args(["run", "stop.rift", "--tasks", tasks])
                .args(["--max-steps", "5000000"])
                .current_dir(&*dir)
                .env("RIFT_NATIVE", mode)
                .output()
                .unwrap();
            let took = start.elapsed();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains("the program ran more than 5000000 steps"),
                "{what}: {stderr}"
            );
            assert!(!stderr.contains("panicked"), "{what}: {stderr}");
            // Half the time the process sleeps: the run did not wait for it. The
            // interpreters take most of it to count the steps, up to 9 seconds in a debug
            // build at a machine load of 40 (plan 093), ten times more in a build for
            // ThreadSanitizer.
            assert!(took < Duration::from_secs(60), "{what}: {took:?}");
            if pid.exists() {
                gone(&pid, &what);
            }
        }
    }
}

/// A server's shape: the entry spawns a worker, then reads lines until the input ends and
/// sends each to the worker, which prints it.
const SERVER: &str = "function worker(c: Channel<Text>) -> I64
effects { io }
{
  var n = 0
  var going = true
  while going {
    match receive<Text>(c) {
      Some(line) => {
        print(\"got \" + line)
        n = n + 1
      }
      None => {
        going = false
      }
    }
  }
  return n
}

function main() -> Unit
effects { io }
{
  const c = channel<Text>(1)
  const w = spawn worker(c)
  var going = true
  while going {
    match read_line() {
      Some(line) => {
        send<Text>(c, line)
      }
      None => {
        going = false
      }
    }
  }
  close<Text>(c)
  print(text_of_int(wait<I64>(w)))
}
";

/// The line being written, and the lines written so far, each with when it ended.
type Lines = (Vec<u8>, Vec<(Instant, String)>);

/// Output that notes when each line was written.
#[derive(Clone, Default)]
struct Timed(std::sync::Arc<Mutex<Lines>>);

impl Write for Timed {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut t = self.0.lock().unwrap();
        for &b in buf {
            t.0.push(b);
            if b == b'\n' {
                let line = String::from_utf8(std::mem::take(&mut t.0)).unwrap();
                t.1.push((Instant::now(), line));
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_server_whose_entry_waits_for_lines_lets_its_worker_print_each_before_the_next_comes() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(SERVER))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let (read, mut write) = pipe();
            let out = Timed::default();
            let fed = Mutex::new(Vec::new());
            let (trace, r) = std::thread::scope(|s| {
                s.spawn(|| {
                    for k in 0..5 {
                        std::thread::sleep(Duration::from_millis(100));
                        fed.lock().unwrap().push(Instant::now());
                        writeln!(write, "line {k}").unwrap();
                    }
                    drop(write);
                });
                let mut host = LiveHost::new(out.clone(), true).with_reader(read);
                let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks));
                let trace = Trace {
                    entry: "t.main".into(),
                    program: "p".into(),
                    entries: host.recorded.take().unwrap(),
                    returned: Some(rift::host::Returned::Ok),
                    waiting: false,
                    stopped: None,
                };
                (write_trace(&trace), r)
            });
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            let lines = std::mem::take(&mut out.0.lock().unwrap().1);
            let shown: Vec<&str> = lines.iter().map(|(_, l)| l.as_str()).collect();
            let expected = (0..5).map(|k| format!("got line {k}\n"));
            let expected: Vec<String> = expected.chain(["5\n".to_string()]).collect();
            assert_eq!(shown, expected, "{what}");
            // The worker printed each line before the next was fed.
            let fed = fed.into_inner().unwrap();
            for k in 0..4 {
                assert!(
                    lines[k].0 < fed[k + 1],
                    "{what}: line {k} was printed after line {} came",
                    k + 1
                );
            }
            let text: String = shown.concat();
            for on in TASKS {
                let replayed = replay_on(&ws, mode, on, &trace);
                assert_eq!(replayed, Ok(text.clone()), "{what}, replayed on {on}");
            }
        }
    }
}

#[test]
fn recordings_of_a_task_spawned_before_the_entry_waits_in_a_process_replay_on_one_and_eight() {
    let _s = serial();
    // The process ends by itself, soon, and the task ends too.
    let src = program(
        "function spin(n: I64) -> I64
effects { io }
{
  var i = 0
  var s = 0
  while i < n {
    s = s + i
    i = i + 1
  }
  print(\"spun\")
  return s
}

function main() -> Unit
effects { io, process }
{
  const t = spawn spin(100000)
  match process_run(\"sleep\", [\"0.05\"]) {
    Ok(o) => {
      print(\"slept \" + text_of_int(o.status))
    }
    Err(e) => {
      print(e)
    }
  }
  print(text_of_int(wait<I64>(t)))
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let (out, trace, _) = record(&ws, mode, tasks);
            if tasks == 1 {
                // The job runs while the entry waits in the process.
                assert_eq!(out, "spun\nslept 0\n4999950000\n", "{what}");
            }
            for on in TASKS {
                let replayed = replay_on(&ws, mode, on, &trace);
                assert_eq!(replayed, Ok(out.clone()), "{what}, replayed on {on}");
            }
        }
    }
}

/// The server of the review of plan 085: the entry reads lines and sends each to a
/// worker, which prints it. The only output is the worker's.
const SERVER_LOG: &str = "function worker(c: Channel<Text>) -> I64
effects { io }
{
  var n = 0
  var going = true
  while going {
    match receive<Text>(c) {
      Some(line) => {
        n = n + 1
        print(\"handled \" + text_of_int(n) + \" \" + line)
      }
      None => {
        going = false
      }
    }
  }
  return n
}

function main() -> Unit
effects { io }
{
  const c = channel<Text>(4)
  const w = spawn worker(c)
  var going = true
  while going {
    match read_line() {
      Some(line) => {
        send<Text>(c, line)
      }
      None => {
        going = false
      }
    }
  }
  close<Text>(c)
  print(\"end of input, handled \" + text_of_int(wait<I64>(w)))
}
";

#[test]
fn rift_run_writes_a_workers_line_to_a_pipe_before_the_next_input_comes() {
    use std::io::{BufRead, BufReader};
    let _s = serial();
    let dir = TestDir::new("p085-server-log");
    let src = program(SERVER_LOG).replace("module t", "module srv");
    std::fs::write(dir.join("srv.rift"), src).unwrap();
    for mode in ["off", "tir", "typed"] {
        for tasks in ["1", "8"] {
            let what = format!("{mode} on {tasks}");
            let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_rift"))
                .args(["run", "srv.rift", "--tasks", tasks])
                .current_dir(&*dir)
                .env("RIFT_NATIVE", mode)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let mut input = child.stdin.take().unwrap();
            let output = BufReader::new(child.stdout.take().unwrap());
            let (lines, read) = std::sync::mpsc::channel();
            let reader = std::thread::spawn(move || {
                for line in output.lines() {
                    if lines.send(line.unwrap()).is_err() {
                        return;
                    }
                }
            });
            // The worker's line comes before the next input, not with it: the run writes
            // its output before it sleeps for the next line. A line that stays in the
            // buffer would wait for the next input, which this test sends only after it.
            let mut got = Vec::new();
            for k in 1..=4 {
                writeln!(input, "line{k}").unwrap();
                input.flush().unwrap();
                match read.recv_timeout(Duration::from_secs(5)) {
                    Ok(line) => got.push(line),
                    Err(_) => break,
                }
                std::thread::sleep(Duration::from_millis(300));
            }
            drop(input);
            if got.len() < 4 {
                let _ = child.kill();
            }
            let out = common::bounded("the end of the `rift` process", || child.wait_with_output())
                .unwrap();
            common::bounded("the thread that reads the output", || reader.join()).unwrap();
            got.extend(read.try_iter());
            let expected: Vec<String> = (1..=4)
                .map(|k| format!("handled {k} line{k}"))
                .chain(["end of input, handled 4".to_string()])
                .collect();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(got, expected, "{what}: {stderr}");
            assert!(out.status.success(), "{what}: {stderr}");
        }
    }
}

/// Output that counts its flushes.
#[derive(Clone, Default)]
struct Flushes(std::sync::Arc<Mutex<(Vec<u8>, usize)>>);

impl Write for Flushes {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().0.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.lock().unwrap().1 += 1;
        Ok(())
    }
}

#[test]
fn a_run_with_no_slow_effect_flushes_its_output_once_at_its_end() {
    let _s = serial();
    // Tasks that print and pass values through a channel, on stack runs and threads that
    // sleep for work, but make no slow effect: the output is written once, at the end,
    // as before slow effects overlapped.
    let src = program(
        "function say(k: I64, c: Channel<I64>) -> I64
effects { io }
{
  for i in list_range(0, 100) {
    print(text_of_int(k) + \" \" + text_of_int(i))
    send<I64>(c, i)
  }
  return k
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  var ts: List<Task<I64>> = []
  for k in list_range(0, 8) {
    ts = list_push<Task<I64>>(ts, spawn say(k, c))
  }
  var sum = 0
  for _ in list_range(0, 800) {
    match receive<I64>(c) {
      Some(v) => {
        sum = sum + v
      }
      None => {
        sum = sum - 1
      }
    }
  }
  for t in ts {
    sum = sum + wait<I64>(t)
  }
  print(text_of_int(sum))
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let out = Flushes::default();
            let mut host = LiveHost::new(out.clone(), false);
            let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks));
            assert!(r.is_ok(), "{mode:?} on {tasks}");
            drop(host);
            let (text, flushes) = &*out.0.lock().unwrap();
            assert_eq!(text.iter().filter(|&&b| b == b'\n').count(), 801);
            assert_eq!(
                *flushes, 1,
                "{mode:?} on {tasks}: the end of the run flushes once"
            );
        }
    }
}

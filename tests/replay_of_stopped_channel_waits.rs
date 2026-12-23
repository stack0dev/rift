//! A replay of a run that stopped while a channel operation waited (plan 110). A `send`
//! or a `receive` writes its trace line when it is done, so an operation that waited
//! when the run stopped has no line. In a replay of a trace of a run that did not end
//! well, such an operation waits until the run stops, as it did in the recorded run. So
//! does a slow effect (`read_line`, `process_run`, a call of the file system) that had
//! not ended. In a trace of a run that ended well, and for a `close`, a missing line is
//! a divergence.
//!
//! On one thread a run is one order that the program fixes, so a replay with the flags
//! of the recording prints what the recording printed, error and frames included. On
//! more threads the tests compare runs whose end does not depend on the order: an error
//! of a task that `main` waits for, and a `main` that returns `Err`.

mod common;

use std::collections::BTreeSet;
use std::fs::File;
use std::io::Write;
use std::os::fd::FromRawFd;
use std::process::{Command, Output};
use std::time::Duration;

use common::TestDir;
use common::modes::{program, workspace};
use common::numbers::Rng;
use rift::channel::{ChannelId, Kind, Turn};
use rift::host::{
    ArmOf, Begun, Early, Host, LiveHost, Missed, RecordedError, ReplayHost, Returned, SelectTurn,
    Sockets, Spawns, TaskStop, TimedReceive, Took, Trace, read_trace, write_trace,
};
use rift::store::Workspace;
use rift::tasks::{Last, TaskId};
use rift::value::Value;
use rift::vm::{self, Limits, Native, Trap};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

/// The error of a run stopped at its step limit of `n`.
fn over(n: u64) -> String {
    format!("the program ran more than {n} steps")
}

/// Two tasks that each send `ROUNDS` values on a channel of capacity 1, with work
/// between the sends, and a `main` that receives from the two channels in turn. The
/// lists of the tasks have `NA` and `NB` elements.
const TWO: &str = "module t

function work(c: Channel<I64>, id: I64, rounds: I64, n: I64) -> I64 {
  var xs: List<I64> = []
  var i = 0
  while i < n {
    xs = list_push<I64>(xs, id)
    i = i + 1
  }
  var r = 0
  var t = 0
  while r < rounds {
    var m = 0
    while m < n {
      xs = list_set<I64>(xs, m, r)
      m = m + 1
    }
    m = 0
    while m < n {
      xs = list_set<I64>(xs, m, xs[m] + id)
      m = m + 1
    }
    t = t + xs[r]
    send<I64>(c, id * 1000 + t)
    r = r + 1
  }
  return t
}

function main() -> Unit
effects { io }
{
  const a = channel<I64>(1)
  const b = channel<I64>(1)
  const ta = spawn work(a, 1, ROUNDS, NA)
  const tb = spawn work(b, 2, ROUNDS, NB)
  var seen = 0
  var k = 0
  while k < ROUNDS {
    match receive<I64>(a) {
      Some(v) => {
        seen = seen + v
      }
      None => {
        seen = seen - 1
      }
    }
    match receive<I64>(b) {
      Some(v) => {
        seen = seen + v
      }
      None => {
        seen = seen - 1
      }
    }
    print(text_of_int(seen))
    k = k + 1
  }
  print(text_of_int(wait<I64>(ta) + wait<I64>(tb)))
}
";

/// `TWO` with these numbers.
fn two(rounds: u32, na: u32, nb: u32) -> String {
    TWO.replace("ROUNDS", &rounds.to_string())
        .replace("NA", &na.to_string())
        .replace("NB", &nb.to_string())
}

/// Runs the binary in the mode `native` (`RIFT_NATIVE`) with `args`.
fn rift(native: &str, args: &[&std::ffi::OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rift"))
        .env("RIFT_NATIVE", native)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn a_run_stopped_at_9000_steps_while_a_send_waited_replays_to_what_it_printed() {
    let dir = TestDir::with_files("stopped-send", &[("t.rift", &two(6, 400, 500))]);
    let file = dir.join("t.rift");
    for native in ["off", "tir", "typed"] {
        let trace = dir.join(format!("{native}.trace"));
        let limits = ["--tasks", "1", "--max-steps", "9000"].map(std::ffi::OsStr::new);
        let run = |how: &str| {
            let mut args = vec![std::ffi::OsStr::new("run")];
            args.extend(limits);
            args.extend([how.as_ref(), trace.as_os_str(), file.as_os_str()]);
            rift(native, &args)
        };
        let recorded = run("--record");
        let said = String::from_utf8_lossy(&recorded.stderr).into_owned();
        assert!(said.contains(&over(9000)), "{native}: {said}");
        // Task 1 sent twice and waited in its third send when task 2 used the last step.
        let lines = std::fs::read_to_string(&trace).unwrap();
        let sends_of_task_1 = (lines.lines())
            .filter(|l| l.contains("\"op\":\"send\"") && l.contains("\"task\":\"1\""))
            .count();
        assert_eq!(sends_of_task_1, 2, "{native}: {lines}");
        let replayed = run("--replay");
        assert_eq!(
            String::from_utf8_lossy(&replayed.stderr),
            said,
            "{native}: the replay's standard error"
        );
        assert_eq!(replayed.stdout, recorded.stdout, "{native}");
        assert_eq!(replayed.status.code(), recorded.status.code(), "{native}");
    }
}

fn limits(native: Native, max_steps: Option<u64>, tasks: usize) -> Limits {
    Limits {
        max_steps,
        native,
        tasks,
    }
}

/// What a run printed, how it ended, and the exit status it set. An error is the lines
/// `rift run` prints for it: the message, the frames, and each task that waited.
#[derive(Debug, PartialEq, Clone)]
struct Ran {
    out: String,
    ended: Result<String, Vec<String>>,
    status: u8,
}

impl Ran {
    fn new(ws: &Workspace, out: Vec<u8>, r: Result<Value, Trap>, status: u8) -> Ran {
        let ended = match r {
            Ok(v) => Ok(format!("{v:?}")),
            Err(trap) => {
                let mut lines = vec![trap.message.clone()];
                lines.extend(rift::report::frame_lines(ws, &trap));
                lines.extend(rift::report::waiting_lines(ws, &trap));
                Err(lines)
            }
        };
        Ran {
            out: String::from_utf8(out).unwrap(),
            ended,
            status,
        }
    }

    /// The message of the error the run stopped with, or `""`.
    fn error(&self) -> &str {
        match &self.ended {
            Ok(_) => "",
            Err(lines) => &lines[0],
        }
    }
}

/// Runs `main` of `ws` in `mode` on `tasks` threads with a recording host, which reads
/// its lines from `input` when one is given: the run, its trace as `rift run --record`
/// writes it, and its steps.
fn record_reading(
    ws: &Workspace,
    mode: Native,
    max_steps: Option<u64>,
    tasks: usize,
    input: Option<File>,
) -> (Ran, String, u64) {
    let main = vm::find_entry(ws, None).unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    if let Some(input) = input {
        host = host.with_reader(input);
    }
    let (r, stats) = vm::run_with_stats(
        ws,
        main,
        Vec::new(),
        &mut host,
        limits(mode, max_steps, tasks),
    );
    let entries = host.recorded.take().unwrap();
    let trace = Trace {
        stopped: rift::report::stopped(ws, r.as_ref().err(), host.stop.take(), &entries),
        entry: "t.main".into(),
        program: "p".into(),
        entries,
        returned: r.as_ref().ok().map(Returned::of_value),
        waiting: r.as_ref().is_err_and(|t| !t.waiting.is_empty()),
    };
    let status = host.exit_status();
    drop(host);
    (
        Ran::new(ws, out, r, status),
        write_trace(&trace),
        stats.steps,
    )
}

fn record(ws: &Workspace, mode: Native, max_steps: Option<u64>, tasks: usize) -> (Ran, String) {
    let (ran, trace, _) = record_reading(ws, mode, max_steps, tasks, None);
    (ran, trace)
}

/// How many calls of a replay got the answer that they wait until the run stops, because
/// the trace of a run that did not end well has no line left for them.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Waited {
    /// A channel operation (`Turn::Never`, in a replay of a run that did not stop
    /// because every task waited).
    channel: usize,
    /// A `receive_within` (`TimedReceive::Never`).
    timed: usize,
    /// A `select` (`SelectTurn::Never`).
    select: usize,
    /// An effect (`Begun::Never`).
    effect: usize,
    /// A task in its own code that counted its recorded steps, at its next step or at
    /// a `spawn` (`Host::at_count`, `Host::spawns`).
    past: usize,
}

impl Waited {
    fn total(self) -> usize {
        self.channel + self.timed + self.select + self.effect
    }
}

/// A replaying host that counts those answers.
struct Counting<W: Write + Send> {
    replay: ReplayHost<W>,
    waited: Waited,
    /// The message of an error that `recorded_stop` gives as the recorded one, whatever
    /// the replay came to.
    forced: Option<&'static str>,
}

impl<W: Write + Send> Host for Counting<W> {
    fn effect(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Result<Value, String> {
        self.replay.effect(task, name, args)
    }

    fn begin(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Begun {
        let b = self.replay.begin(task, name, args);
        self.waited.effect += usize::from(matches!(b, Begun::Never));
        b
    }

    fn end(&mut self, task: &TaskId, name: &str, args: &[Value], result: &Result<Value, String>) {
        self.replay.end(task, name, args, result)
    }

    fn exit_status(&self) -> u8 {
        self.replay.exit_status()
    }

    fn flush(&mut self) -> Result<(), String> {
        self.replay.flush()
    }

    fn finish(&mut self) -> Result<(), String> {
        self.replay.finish()
    }

    fn ended(&self) -> bool {
        self.replay.ended()
    }

    fn orders_channels(&self) -> bool {
        self.replay.orders_channels()
    }

    fn channel_turn(
        &mut self,
        task: &TaskId,
        channel: &ChannelId,
        kind: Kind,
    ) -> Result<Turn, String> {
        let r = self.replay.channel_turn(task, channel, kind);
        self.waited.channel += usize::from(r == Ok(Turn::Never) && self.replay.ends_waits());
        r
    }

    fn channel_done(&mut self, task: &TaskId, channel: &ChannelId, kind: Kind, n: u64) {
        self.replay.channel_done(task, channel, kind, n)
    }

    fn channel_diverged(
        &mut self,
        task: &TaskId,
        channel: &ChannelId,
        kind: Kind,
        recorded: u64,
        n: u64,
    ) -> String {
        self.replay
            .channel_diverged(task, channel, kind, recorded, n)
    }

    fn every_task_waits(&mut self) -> Option<String> {
        self.replay.every_task_waits()
    }

    fn timed_receive(
        &mut self,
        task: &TaskId,
        channel: &ChannelId,
    ) -> Result<TimedReceive, String> {
        let r = self.replay.timed_receive(task, channel);
        self.waited.timed += usize::from(r == Ok(TimedReceive::Never));
        r
    }

    fn channel_timed_out(&mut self, task: &TaskId, channel: &ChannelId) {
        self.replay.channel_timed_out(task, channel)
    }

    fn select_turn(
        &mut self,
        task: &TaskId,
        arms: &[ArmOf<'_>],
        last: Last,
    ) -> Result<SelectTurn, String> {
        let r = self.replay.select_turn(task, arms, last);
        self.waited.select += usize::from(r == Ok(SelectTurn::Never));
        r
    }

    fn select_took(&mut self, task: &TaskId, took: Took) {
        self.replay.select_took(task, took)
    }

    fn sockets(&self) -> Sockets {
        self.replay.sockets()
    }

    fn ends_waits(&self) -> bool {
        self.replay.ends_waits()
    }

    fn counts(&self) -> rift::host::Counting {
        self.replay.counts()
    }

    fn followed(&mut self, task: &TaskId) -> Option<u64> {
        self.replay.followed(task)
    }

    fn early(&mut self, task: &TaskId, counted: u64, what: Early<'_>) -> Option<String> {
        self.replay.early(task, counted, what)
    }

    fn at_count(&mut self, task: &TaskId) -> rift::host::AtCount {
        let r = self.replay.at_count(task);
        self.waited.past += usize::from(r == rift::host::AtCount::Waits);
        r
    }

    fn arrived(&mut self, task: &TaskId) {
        self.replay.arrived(task)
    }

    fn ended_at_count(&mut self, task: &TaskId, failed: Option<&str>) -> Option<String> {
        self.replay.ended_at_count(task, failed)
    }

    fn spawns(&mut self, task: &TaskId, spawned: u32, counted: u64, steps: u64) -> Spawns {
        let r = self.replay.spawns(task, spawned, counted, steps);
        self.waited.past += usize::from(r == Spawns::Waits);
        r
    }

    fn recorded_stop(
        &mut self,
        counted: u64,
        frames_of: &mut dyn FnMut(&TaskId) -> Option<rift::json::Json>,
    ) -> Option<Result<RecordedError, String>> {
        if let Some(message) = self.forced {
            return Some(Ok(RecordedError {
                message: message.into(),
                frames: rift::json::Json::Array(Vec::new()),
                frames_omitted: 0,
            }));
        }
        self.replay.recorded_stop(counted, frames_of)
    }

    fn lines_unused(&mut self) -> Option<String> {
        self.replay.lines_unused()
    }

    fn step_limit(&mut self, given: Option<u64>) -> Option<u64> {
        self.replay.step_limit(given)
    }

    fn out_of_steps(&mut self) -> Option<String> {
        self.replay.out_of_steps()
    }

    fn missed(&mut self) -> Option<(TaskId, Missed)> {
        self.replay.missed()
    }

    fn diverged_at_a_call(&self) -> Option<String> {
        self.replay.diverged_at_a_call()
    }
}

/// `trace` without its last line, the record of how the run stopped: the trace of a run
/// ended from outside, or one from before the record was kept.
fn without_stop(trace: &str) -> String {
    without_last(trace, |l| l.starts_with("{\"stopped\""))
}

/// Replays `trace` of `ws` in `mode` on `tasks` threads: the run, the calls that waited
/// for its end, and whether it diverged.
fn replay(
    ws: &Workspace,
    mode: Native,
    max_steps: Option<u64>,
    tasks: usize,
    trace: &str,
) -> (Ran, Waited, bool) {
    let main = vm::find_entry(ws, None).unwrap();
    let mut out = Vec::new();
    let mut host = Counting {
        replay: ReplayHost::new(&mut out, read_trace(trace).unwrap()),
        waited: Waited::default(),
        forced: None,
    };
    let r = vm::run(
        ws,
        main,
        Vec::new(),
        &mut host,
        limits(mode, max_steps, tasks),
    );
    let status = host.exit_status();
    let waited = host.waited;
    let diverged = host.replay.divergence.is_some();
    drop(host);
    (Ran::new(ws, out, r, status), waited, diverged)
}

/// Records `ws` on one thread and replays the trace there with the same step limit: the
/// replay is the recording, also when the trace does not say how its run stopped (on one
/// thread a run is one order, so the replay stops where the recorded run did). The
/// recorded run, its trace, and the calls of the replay that waited for its end.
fn same_on_one_thread(
    ws: &Workspace,
    mode: Native,
    max_steps: Option<u64>,
    what: &str,
) -> (Ran, String, Waited) {
    let (recorded, trace) = record(ws, mode, max_steps, 1);
    let (replayed, waited, diverged) = replay(ws, mode, max_steps, 1, &trace);
    assert_eq!(replayed, recorded, "{what}: {mode:?}\n{trace}");
    assert!(!diverged, "{what}: {mode:?}\n{trace}");
    if trace.contains("{\"stopped\"") {
        let lenient = without_stop(&trace);
        let (replayed, _, diverged) = replay(ws, mode, max_steps, 1, &lenient);
        assert_eq!(replayed, recorded, "{what}: {mode:?}\n{lenient}");
        assert!(!diverged, "{what}: {mode:?}\n{lenient}");
    }
    (recorded, trace, waited)
}

#[test]
fn a_step_limit_at_every_step_of_a_run_of_two_senders_replays_to_the_recording() {
    let ws = workspace(&[("t.rift", &two(6, 30, 40))]);
    for mode in MODES {
        let (whole, _, total) = record_reading(&ws, mode, None, 1, None);
        assert!(whole.ended.is_ok(), "{mode:?}: {whole:?}");
        assert!((500..20_000).contains(&total), "{mode:?}: {total} steps");
        // How many of the replays had a `send` or a `receive` with no line left.
        let mut waited = 0;
        let mut stopped = 0;
        for limit in 1..=total {
            let what = format!("a limit of {limit} of {total}");
            let (recorded, _, w) = same_on_one_thread(&ws, mode, Some(limit), &what);
            if limit < total {
                assert_eq!(recorded.error(), over(limit), "{what}: {mode:?}");
                stopped += 1;
            } else {
                assert_eq!(recorded, whole, "{what}: {mode:?}");
            }
            waited += usize::from(w.channel > 0);
        }
        println!("{mode:?}: {total} steps, {waited} of {stopped} replays had a wait");
        assert!(
            waited * 3 > stopped,
            "{mode:?}: {waited} of {stopped} replays had an operation that waited"
        );
    }
}

/// A loop of `n` passes.
const SPIN: &str = "function spin(n: I64) -> I64 {
  var i = 0
  while i < n {
    i = i + 1
  }
  return i
}

";

/// A task that works for a million passes and then sends on its channel.
const WORKER: &str = "function worker(e: Channel<I64>) -> I64 {
  const n = spin(1000000)
  send<I64>(e, n)
  return n
}

";

/// A task that receives once.
const TAKER: &str = "function taker(c: Channel<I64>) -> I64 {
  match receive<I64>(c) {
    Some(v) => {
      return v
    }
    None => {
      return 0 - 1
    }
  }
}

";

/// A task that sends twice on a channel of capacity 1 that nobody receives from.
const SENDER: &str = "function sender(c: Channel<I64>) -> I64 {
  send<I64>(c, 1)
  send<I64>(c, 2)
  return 2
}

";

/// A `main` that starts `stuck` and a worker, and waits to receive from the worker,
/// with the functions `parts` before it. `stuck` is the call of the task, with the
/// channels `c` and `e`. On one thread `main` waits, the stuck task runs until it waits,
/// and the worker works until the step limit.
fn beside_a_worker(parts: &[&str], stuck: &str, effects: &str) -> String {
    let mut src = String::from(SPIN);
    src.push_str(WORKER);
    for part in parts {
        src.push_str(part);
    }
    src.push_str(&format!(
        "function main() -> Unit
effects {{ {effects} }}
{{
  const c = channel<I64>(1)
  const e = channel<I64>(1)
  const s = spawn {stuck}
  const w = spawn worker(e)
  match receive<I64>(e) {{
    Some(v) => {{
      print(text_of_int(v))
    }}
    None => {{
      print(\"closed\")
    }}
  }}
  print(text_of_int(wait<I64>(s) + wait<I64>(w)))
}}
"
    ));
    program(&src)
}

/// The step limit of the programs with a worker: it comes while the worker works.
const LIMIT: u64 = 5000;

/// A task that the record of a stop lists: its id, its state, and its channel.
type Listed<'a> = (&'a str, &'a str, Option<&'a str>);

/// The tasks that the last line of `trace` lists.
fn listed(trace: &str) -> Vec<(String, String, Option<String>)> {
    let trace = read_trace(trace).unwrap();
    let stopped = trace.stopped.expect("the trace says how its run stopped");
    (stopped.stop.tasks.iter())
        .map(|t| (t.task.to_string(), t.state.clone(), t.channel.clone()))
        .collect()
}

/// `trace` with what its record of the stop lists for `task` changed by `change`.
fn relisted(trace: &str, task: &str, change: impl Fn(&mut TaskStop)) -> String {
    let mut trace = read_trace(trace).unwrap();
    let stopped = trace
        .stopped
        .as_mut()
        .expect("the trace says how its run stopped");
    let listed = (stopped.stop.tasks.iter_mut())
        .find(|t| t.task.to_string() == task)
        .expect("the record lists the task");
    change(listed);
    write_trace(&trace)
}

/// The message of a divergence of `who` (`the entry`, `task 2`), which did `did` after
/// `counted` steps, where the recorded task counted `steps` steps and `then` did what
/// the record of the stop lists it with.
fn early(who: &str, counted: &str, steps: &str, then: &str, did: &str) -> String {
    format!(
        "replay diverged after {counted} of {who}: the recorded task counted {steps} and then \
         {then}, but the program {did}"
    )
}

/// The lines of `trace` that are effects and channel operations.
fn lines(trace: &str) -> Vec<&str> {
    (trace.lines().skip(1))
        .filter(|l| !l.starts_with("{\"stopped\""))
        .collect()
}

/// Checks a recording `recorded` of `ws` with `trace`, made with `max_steps`: its last
/// line lists `tasks`, and it replays to the recorded output, error, and frames on 1,
/// 2, and 8 threads, with the step limit of the recording, with a larger one, and with
/// none. How many replays had a task past its place.
fn follows(
    ws: &Workspace,
    mode: Native,
    max_steps: Option<u64>,
    recorded: &Ran,
    trace: &str,
    tasks: &[Listed<'_>],
    what: &str,
) -> usize {
    let got = listed(trace);
    let got: Vec<Listed<'_>> = (got.iter())
        .map(|(t, s, c)| (t.as_str(), s.as_str(), c.as_deref()))
        .collect();
    assert_eq!(got, tasks, "{what}: {mode:?}\n{trace}");
    let mut past = 0;
    for threads in [1, 2, 8] {
        for limit in [max_steps, max_steps.map(|n| n * 10), None] {
            let (replayed, waited, diverged) = replay(ws, mode, limit, threads, trace);
            let what = format!("{what}: {mode:?} on {threads} with {limit:?}\n{trace}");
            assert_eq!(&replayed, recorded, "{what}");
            assert!(!diverged, "{what}");
            past += usize::from(waited.past > 0);
        }
    }
    past
}

/// `follows` for a recording of `ws` on one thread stopped at `LIMIT`.
fn stops_at_the_limit_and_follows(
    ws: &Workspace,
    mode: Native,
    tasks: &[Listed<'_>],
    what: &str,
) -> String {
    let (recorded, trace, _) = same_on_one_thread(ws, mode, Some(LIMIT), what);
    assert_eq!(recorded.error(), over(LIMIT), "{what}: {mode:?}");
    follows(ws, mode, Some(LIMIT), &recorded, &trace, tasks, what);
    trace
}

#[test]
fn a_receive_and_a_send_that_waited_at_the_step_limit_wait_in_the_replay() {
    let receive = workspace(&[("t.rift", &beside_a_worker(&[TAKER], "taker(c)", "io"))]);
    let send = workspace(&[("t.rift", &beside_a_worker(&[SENDER], "sender(c)", "io"))]);
    for mode in MODES {
        let tasks = [
            ("", "receive", Some("#2")),
            ("1", "receive", Some("#1")),
            ("2", "running", None),
        ];
        let trace = stops_at_the_limit_and_follows(&receive, mode, &tasks, "receive");
        assert_eq!(lines(&trace).len(), 0, "{mode:?}: {trace}");
        let tasks = [
            ("", "receive", Some("#2")),
            ("1", "send", Some("#1")),
            ("2", "running", None),
        ];
        let trace = stops_at_the_limit_and_follows(&send, mode, &tasks, "send");
        assert_eq!(lines(&trace).len(), 1, "{mode:?}: {trace}");
    }
}

const TIMED: &str = "function timed(c: Channel<I64>) -> I64
effects { clock }
{
  match receive_within<I64>(c, 60000) {
    Ok(got) => {
      return 1
    }
    Err(e) => {
      return 0
    }
  }
}

";

#[test]
fn a_receive_within_whose_time_had_not_ended_at_the_step_limit_waits_in_the_replay() {
    let src = beside_a_worker(&[TIMED], "timed(c)", "io, clock");
    let ws = workspace(&[("t.rift", &src)]);
    for mode in MODES {
        let tasks = [
            ("", "receive", Some("#2")),
            ("1", "receive_within", Some("#1")),
            ("2", "running", None),
        ];
        let trace = stops_at_the_limit_and_follows(&ws, mode, &tasks, "receive_within");
        assert_eq!(lines(&trace).len(), 0, "{mode:?}: {trace}");
    }
}

#[test]
fn a_wait_and_a_select_whose_task_waited_in_a_send_at_the_step_limit_wait_in_the_replay() {
    // `wait` writes no line: `main` waits for the task, which waits in its second send.
    let waits = program(&format!(
        "{SPIN}{WORKER}{SENDER}function main() -> Unit
effects {{ io }}
{{
  const c = channel<I64>(1)
  const e = channel<I64>(1)
  const w = spawn worker(e)
  const s = spawn sender(c)
  print(text_of_int(wait<I64>(s)))
  print(text_of_int(wait<I64>(w)))
}}
"
    ));
    // A `select` with a `wait` arm and a `receive` arm, neither of which could go on. A
    // `select` does not start the task of its `wait` arm, so `main` first waits until
    // the task runs.
    let selects = program(&format!(
        "{SPIN}{WORKER}function starter(go: Channel<I64>, c: Channel<I64>) -> I64 {{
  send<I64>(go, 0)
  send<I64>(c, 1)
  send<I64>(c, 2)
  return 2
}}

function main() -> Unit
effects {{ io }}
{{
  const c = channel<I64>(1)
  const e = channel<I64>(1)
  const d = channel<I64>(1)
  const go = channel<I64>(1)
  const s = spawn starter(go, c)
  const w = spawn worker(e)
  const _ = receive<I64>(go)
  select {{
    wait<I64>(s) as v => {{
      print(text_of_int(v))
    }}
    receive<I64>(d) as got => {{
      print(\"got\")
    }}
  }}
  print(text_of_int(wait<I64>(w)))
}}
"
    ));
    let waits = workspace(&[("t.rift", &waits)]);
    let selects = workspace(&[("t.rift", &selects)]);
    for mode in MODES {
        let tasks = [
            ("", "wait", None),
            ("1", "running", None),
            ("2", "send", Some("#1")),
        ];
        let trace = stops_at_the_limit_and_follows(&waits, mode, &tasks, "wait");
        assert_eq!(lines(&trace).len(), 1, "{mode:?}: {trace}");
        let tasks = [
            ("", "select", None),
            ("1", "send", Some("#1")),
            ("2", "running", None),
        ];
        let trace = stops_at_the_limit_and_follows(&selects, mode, &tasks, "select");
        assert_eq!(lines(&trace).len(), 3, "{mode:?}: {trace}");
    }
}

/// A task that sends twice on a channel of capacity 1, a task that closes the channel
/// while the second send waits and then works until the step limit, and a `main` that
/// waits for a value that never comes. The close wakes the second send, which fails.
const CLOSED_UNDER_A_SEND: &str = "function closer(c: Channel<I64>) -> I64 {
  close<I64>(c)
  return spin(1000000)
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  const e = channel<I64>(1)
  const s = spawn sender(c)
  const k = spawn closer(c)
  match receive<I64>(e) {
    Some(v) => {
      print(text_of_int(v))
    }
    None => {
      print(\"closed\")
    }
  }
  print(text_of_int(wait<I64>(s) + wait<I64>(k)))
}
";

/// The lines of the trace of `CLOSED_UNDER_A_SEND` stopped at `LIMIT` on one thread.
const CLOSED_LINES: [&str; 3] = [
    r##"{"channel":"#1","op":"send","n":1,"task":"1"}"##,
    r##"{"channel":"#1","op":"close","n":2,"task":"2"}"##,
    r##"{"channel":"#1","op":"send","n":3,"task":"1"}"##,
];

/// `text` without its last line that `is` holds for.
fn without_last(text: &str, is: impl Fn(&str) -> bool) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let at = (lines.iter().rposition(|l| is(l))).expect("the trace has such a line");
    let kept: Vec<&str> = (lines.iter().enumerate())
        .filter(|&(i, _)| i != at)
        .map(|(_, l)| *l)
        .collect();
    kept.join("\n") + "\n"
}

#[test]
fn a_send_that_waited_when_its_channel_closed_and_the_run_stopped_waits_in_the_replay() {
    let src = program(&format!("{SPIN}{SENDER}{CLOSED_UNDER_A_SEND}"));
    let ws = workspace(&[("t.rift", &src)]);
    for mode in MODES {
        // On one thread the send that the close woke fails when the run stops, at every
        // step limit: its line is there, and its task is listed with its two lines.
        let tasks = [
            ("", "receive", Some("#2")),
            ("1", "running", None),
            ("2", "running", None),
        ];
        let trace = stops_at_the_limit_and_follows(&ws, mode, &tasks, "close");
        assert_eq!(lines(&trace), CLOSED_LINES, "{mode:?}");
        // On more threads a run can stop between the close and the failure of the send
        // it woke. Its trace is this one without that line and with the task listed
        // in its send: the send waits in the replay, on a channel that is closed by
        // then, and does not fail.
        // The task had counted its two steps, the calls of `send`, at the second one.
        let cut = without_last(&trace, |l| l.contains("\"op\":\"send\""));
        let cut = relisted(&cut, "1", |t| {
            assert_eq!((t.lines, t.steps, &*t.state), (2, 2, "running"));
            t.lines = 1;
            t.state = "send".into();
            t.channel = Some("#1".into());
        });
        assert_eq!(listed(&cut)[1].1, "send", "{cut}");
        for trace in [cut.clone(), without_stop(&cut)] {
            for tasks in [1, 2, 8] {
                let (replayed, waited, diverged) = replay(&ws, mode, Some(LIMIT), tasks, &trace);
                let what = format!("{mode:?} on {tasks}\n{trace}");
                assert!(!diverged, "{what}: {replayed:?}");
                // Without the record of the stop and on more than one thread, the
                // message says which task found no steps left.
                let said = replayed.error();
                assert!(said.starts_with(&over(LIMIT)), "{what}: {said}");
                assert_eq!(replayed.out, "", "{what}");
                assert_eq!(waited.channel, 2, "{what}: {waited:?}");
            }
        }
    }
}

/// The message of a divergence at a call `called` of `task` that has no line left, in a
/// trace of `lines` lines in which the task has `own` lines.
fn no_line_for(lines: usize, task: &str, own: usize, called: &str) -> String {
    match task {
        "" => format!(
            "replay diverged at effect #{}: the trace ended, but the program called {called}",
            lines + 1
        ),
        _ => format!(
            "replay diverged at effect #{}, effect #{} of task {task}: the trace has no more \
             effects of the task, but the program called {called}",
            lines + 1,
            own + 1
        ),
    }
}

/// Replays `trace` with `changed`, a program that makes a call the recorded run did not
/// make, in `mode` on 1, 2, and 8 threads: each replay diverges with `message` and
/// writes `out`.
fn diverges(changed: &Workspace, mode: Native, trace: &str, out: &str, message: &str, what: &str) {
    diverges_on(&[1, 2, 8], changed, mode, trace, out, message, what)
}

/// `diverges` on each of the thread counts `threads`.
fn diverges_on(
    threads: &[usize],
    changed: &Workspace,
    mode: Native,
    trace: &str,
    out: &str,
    message: &str,
    what: &str,
) {
    for &tasks in threads {
        for max_steps in [Some(LIMIT), None] {
            let (replayed, _, diverged) = replay(changed, mode, max_steps, tasks, trace);
            let what = format!("{what}: {mode:?} on {tasks} with {max_steps:?}\n{trace}");
            assert!(diverged, "{what}: {replayed:?}");
            assert_eq!(replayed.error(), message, "{what}");
            assert_eq!(replayed.out, out, "{what}");
        }
    }
}

#[test]
fn a_close_with_no_line_left_is_a_divergence_also_in_a_trace_of_a_run_that_stopped() {
    let src = program(&format!("{SPIN}{SENDER}{CLOSED_UNDER_A_SEND}"));
    let ws = workspace(&[("t.rift", &src)]);
    for mode in MODES {
        let (r, trace) = record(&ws, mode, Some(LIMIT), 1);
        assert_eq!(r.error(), over(LIMIT), "{mode:?}");
        // The record lists the closer in its own code with one line, the close. Without
        // that line the trace says the closer waited in a send, as the trace of another
        // program would: the close is a call the recorded run did not make.
        // The closer has counted one step when it closes, the call of `close`.
        let cut = without_last(&trace, |l| l.contains("\"op\":\"close\""));
        let cut = relisted(&cut, "2", |t| {
            assert_eq!((t.lines, &*t.state), (1, "running"));
            t.lines = 0;
            t.steps = 1;
            t.state = "send".into();
            t.channel = Some("#1".into());
        });
        let message = no_line_for(2, "2", 0, "close on channel #1");
        diverges(
            &ws,
            mode,
            &cut,
            "",
            &message,
            "a close, with the record of the stop",
        );
        // A record that lists the closer in a send after more steps: the close comes
        // where the recorded task was in its own code.
        let later = relisted(&cut, "2", |t| t.steps = 40);
        diverges(
            &ws,
            mode,
            &later,
            "",
            &early(
                "task 2",
                "1 step",
                "40 steps",
                "waited in send on channel #1",
                "called close on channel #1",
            ),
            "a close before the recorded steps",
        );
        // A trace that does not say how its run stopped: a close never waits.
        diverges(
            &ws,
            mode,
            &without_stop(&cut),
            "",
            &message,
            "a close, without it",
        );
    }
}

#[test]
fn a_close_with_no_line_left_is_a_divergence_in_a_trace_of_a_run_in_which_every_task_waited() {
    let src = "function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  const d = channel<I64>(1)
  print(\"start\")
  close<I64>(c)
  match receive<I64>(d) {
    Some(v) => {
      print(\"got\")
    }
    None => {
      print(\"none\")
    }
  }
}
";
    let ws = workspace(&[("t.rift", &program(src))]);
    for mode in MODES {
        let (r, trace, _) = same_on_one_thread(&ws, mode, None, "close, then every task waits");
        assert_eq!(r.error(), "every task is waiting", "{mode:?}");
        assert!(trace.lines().next().unwrap().contains("\"waiting\":true"));
        // `main` had counted five steps when it waited in its `receive`, and has
        // counted four when it closes.
        let cut = without_last(&trace, |l| l.contains("\"op\":\"close\""));
        let message = no_line_for(1, "", 0, "close on channel #1");
        diverges(
            &ws,
            mode,
            &cut,
            "start\n",
            &early(
                "the entry",
                "4 steps",
                "5 steps",
                "waited in receive on channel #2",
                "called close on channel #1",
            ),
            "with the record of the stop",
        );
        // A record that lists `main` in the `receive` after the four steps: the close
        // comes where the recorded task waited.
        diverges(
            &ws,
            mode,
            &relisted(&cut, "", |t| t.steps = 4),
            "start\n",
            &message,
            "with a record of a stop at the close",
        );
        diverges(
            &ws,
            mode,
            &without_stop(&cut),
            "start\n",
            &message,
            "without it",
        );
    }
}

#[test]
fn a_send_with_no_line_left_in_a_trace_of_a_run_that_ended_well_is_a_divergence() {
    let ws = workspace(&[("t.rift", &two(4, 12, 15))]);
    for mode in MODES {
        let (whole, trace) = record(&ws, mode, None, 1);
        assert!(whole.ended.is_ok(), "{mode:?}: {whole:?}");
        assert!(trace.contains("\"returned\":{\"ok\":true}"), "{trace}");
        assert!(!trace.contains("\"stopped\""), "{trace}");
        // The fourth and last send of task 1.
        let is_send = |l: &str| l.contains("\"op\":\"send\"") && l.contains("\"task\":\"1\"");
        let cut = without_last(&trace, is_send);
        let lines = cut.lines().count() - 1;
        for tasks in [1, 2, 8] {
            let (replayed, waited, diverged) = replay(&ws, mode, None, tasks, &cut);
            assert!(diverged, "{mode:?} on {tasks}: {replayed:?}");
            assert_eq!(
                replayed.error(),
                no_line_for(lines, "1", 3, "send on channel #1"),
                "{mode:?} on {tasks}"
            );
            assert_eq!(waited.total(), 0, "{mode:?} on {tasks}");
        }
    }
}

/// `beside_a_worker` with a task that the recorded run stopped in its `receive` on the
/// first channel, and four programs changed so that the task, or another, makes a call
/// the recorded run did not make.
#[test]
fn a_call_that_the_record_of_the_stop_does_not_have_is_a_divergence() {
    let recorded = workspace(&[("t.rift", &beside_a_worker(&[TAKER], "taker(c)", "io"))]);
    // The task sends where the recorded run waited in a `receive`.
    let sends = "function taker(c: Channel<I64>) -> I64 {
  send<I64>(c, 1)
  return 1
}

";
    // The task receives from the other channel.
    let other = beside_a_worker(&[TAKER], "taker(e)", "io");
    // The task reads a line first.
    let reads = "function taker(c: Channel<I64>) -> I64
effects { io }
{
  const line = read_line()
  return 0
}

";
    // `main`, which waited in a `receive`, prints first.
    let prints = beside_a_worker(&[TAKER], "taker(c)", "io").replace(
        "  match receive<I64>(e) {",
        "  print(\"new\")\n  match receive<I64>(e) {",
    );
    let changed = [
        (
            beside_a_worker(&[sends], "taker(c)", "io"),
            no_line_for(0, "1", 0, "send on channel #1"),
        ),
        (other, no_line_for(0, "1", 0, "receive on channel #2")),
        (
            beside_a_worker(&[reads], "taker(c)", "io"),
            no_line_for(0, "1", 0, "read_line()"),
        ),
        (prints, no_line_for(0, "", 0, "print(\"new\")")),
    ];
    for mode in MODES {
        let (r, trace) = record(&recorded, mode, Some(LIMIT), 1);
        assert_eq!(r.error(), over(LIMIT), "{mode:?}");
        // The trace has no line at all: the message names the task that called.
        assert_eq!(lines(&trace).len(), 0, "{trace}");
        for (src, message) in &changed {
            let ws = workspace(&[("t.rift", src)]);
            diverges(&ws, mode, &trace, "", message, src);
        }
    }
}

#[test]
fn a_call_of_a_task_that_ended_or_that_stopped_the_run_with_its_error_is_a_divergence() {
    // The task ended in the recorded run, and the worker stopped it at the step limit.
    let ends = "function quick(c: Channel<I64>) -> I64 {
  return 1
}

";
    let goes_on = "function quick(c: Channel<I64>) -> I64 {
  send<I64>(c, 1)
  send<I64>(c, 2)
  return 1
}

";
    let recorded = workspace(&[("t.rift", &beside_a_worker(&[ends], "quick(c)", "io"))]);
    let changed = workspace(&[("t.rift", &beside_a_worker(&[goes_on], "quick(c)", "io"))]);
    // `main` stopped the run with its own error; in the changed program it reads a file
    // before it comes there.
    let fails = "function main() -> Unit
effects { io, fs }
{
  print(\"a\")
  var xs: List<I64> = []
  const y = xs[3]
  print(text_of_int(y))
}
";
    let reads = fails.replace(
        "  var xs",
        "  const r = file_read(\"/nonexistent/zzz\")\n  var xs",
    );
    let failed = workspace(&[("t.rift", &program(fails))]);
    let read = workspace(&[("t.rift", &program(&reads))]);
    for mode in MODES {
        let (r, trace) = record(&recorded, mode, Some(LIMIT), 1);
        assert_eq!(r.error(), over(LIMIT), "{mode:?}");
        assert!(listed(&trace).iter().all(|t| t.0 != "1"), "{trace}");
        // The task made no call in the recorded run: its first send has no line. On
        // more than one thread the worker may count its steps first, which are all the
        // steps the recorded run had left: then the task finds none for the call of
        // `send`, and that is the divergence.
        let message = no_line_for(0, "1", 0, "send on channel #1");
        diverges_on(
            &[1],
            &changed,
            mode,
            &trace,
            "",
            &message,
            "a task that ended",
        );
        let out_of_steps = format!(
            "replay diverged: the program counted more steps than the recorded run, which \
             stopped at its limit of {LIMIT} steps"
        );
        for tasks in [2, 8] {
            for max_steps in [Some(LIMIT), Some(LIMIT * 10), None] {
                let (replayed, _, diverged) = replay(&changed, mode, max_steps, tasks, &trace);
                let what = format!("{mode:?} on {tasks} with {max_steps:?}: {replayed:?}");
                assert!(diverged, "{what}");
                assert!(
                    [&message, &out_of_steps].contains(&&replayed.error().to_string()),
                    "{what}"
                );
            }
        }

        let (r, trace, _) = same_on_one_thread(&failed, mode, None, "an error of main");
        assert!(r.error().contains("outside the list"), "{mode:?}: {r:?}");
        assert_eq!(
            listed(&trace),
            [("".into(), "error".into(), None)],
            "{trace}"
        );
        // `main` had counted one step at its error. It gets one more, with which it
        // makes the call.
        diverges(
            &read,
            mode,
            &trace,
            "a\n",
            "replay diverged after 1 step of the entry: the recorded task counted 1 step and \
             then stopped with its own error, but the program called \
             file_read(\"/nonexistent/zzz\")",
            "the task that stopped the run",
        );
    }
}

#[test]
fn a_task_that_works_for_ever_is_stopped_when_the_replay_comes_to_the_recorded_stop() {
    let forever = "function forever(c: Channel<I64>) -> I64 {
  var i = 0
  while i >= 0 {
    i = i + 1
    if i > 1000000 {
      i = 0
    }
  }
  return i
}

";
    let src = program(&format!(
        "{TAKER}{forever}function main() -> Unit
effects {{ io }}
{{
  const c = channel<I64>(1)
  const e = channel<I64>(1)
  const s = spawn taker(c)
  const w = spawn forever(e)
  print(\"start\")
  const _ = receive<I64>(e)
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    for mode in MODES {
        let (recorded, trace, _) = same_on_one_thread(&ws, mode, Some(LIMIT), "for ever");
        assert_eq!(recorded.error(), over(LIMIT), "{mode:?}");
        assert_eq!(recorded.out, "start\n", "{mode:?}");
        let tasks = [
            ("", "receive", Some("#2")),
            ("1", "receive", Some("#1")),
            ("2", "running", None),
        ];
        // Also with no step limit: the task that works is stopped at a chunk of steps.
        let past = common::bounded("the replays of a task that works for ever", || {
            follows(
                &ws,
                mode,
                Some(LIMIT),
                &recorded,
                &trace,
                &tasks,
                "for ever",
            )
        });
        assert_eq!(
            past, 9,
            "{mode:?}: every replay stopped the task that works"
        );
    }
}

#[test]
fn a_task_stopped_in_its_own_code_does_not_spawn_past_the_recorded_stop() {
    // The step limit stops `main` in its loop, before its spawn. A replay gives `main`
    // steps to its next chunk, so it comes to the spawn: it waits there, and the task
    // that the recorded run never spawned does not run.
    let src = program(&format!(
        "{SPIN}function printer() -> I64
effects {{ io }}
{{
  print(\"spawned\")
  return 1
}}

function main() -> Unit
effects {{ io }}
{{
  print(\"start\")
  const n = spin(10)
  const t = spawn printer()
  print(text_of_int(n + wait<I64>(t)))
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    for mode in MODES {
        let (recorded, trace, _) = same_on_one_thread(&ws, mode, Some(6), "before a spawn");
        assert_eq!(recorded.error(), over(6), "{mode:?}");
        assert_eq!(recorded.out, "start\n", "{mode:?}");
        let past = follows(
            &ws,
            mode,
            Some(6),
            &recorded,
            &trace,
            &[("", "running", None)],
            "before a spawn",
        );
        assert_eq!(
            past, 9,
            "{mode:?}: `main` waited at its spawn in every replay"
        );
    }
}

#[test]
fn a_run_that_stops_with_a_chain_of_tasks_too_deep_to_list_writes_no_record_of_the_stop() {
    // Each task spawns the next and waits for it; the last one works until the step
    // limit. The id of the task at depth `d` has `d` numbers, so the record of 400
    // tasks would hold 80,200 numbers, more than it may: the trace has no such line,
    // and replays as one that does not say how its run stopped.
    let chain = |depth: u32| {
        program(&format!(
            "{SPIN}function down(n: I64) -> I64 {{
  if n == 0 {{
    return spin(1000000)
  }}
  return wait<I64>(spawn down(n - 1))
}}

function main() -> Unit
effects {{ io }}
{{
  print(\"start\")
  print(text_of_int(down({depth})))
}}
"
        ))
    };
    let shallow = workspace(&[("t.rift", &chain(100))]);
    let deep = workspace(&[("t.rift", &chain(400))]);
    for mode in MODES {
        let (recorded, trace, _) = same_on_one_thread(&shallow, mode, Some(LIMIT), "100 deep");
        assert_eq!(recorded.error(), over(LIMIT), "{mode:?}");
        let tasks = listed(&trace);
        assert_eq!(tasks.len(), 101, "{mode:?}: the entry and 100 tasks");
        assert!(
            tasks[..100].iter().all(|t| t.1 == "wait"),
            "{mode:?}: {tasks:?}"
        );
        assert_eq!(tasks[100].1, "running", "{mode:?}");
        let (recorded, trace, _) = same_on_one_thread(&deep, mode, Some(LIMIT), "400 deep");
        assert_eq!(recorded.error(), over(LIMIT), "{mode:?}");
        assert!(
            read_trace(&trace).unwrap().stopped.is_none(),
            "{mode:?}: {trace}"
        );
    }
}

#[test]
fn a_replay_with_a_smaller_step_limit_than_the_recording_stops_at_its_own_limit() {
    // The recorded run stopped at 1,500 steps, after it wrote lines for most of them.
    let ws = workspace(&[("t.rift", &two(6, 30, 40))]);
    // The recorded run wrote no line after its first steps: the worker used the rest.
    let early = workspace(&[("t.rift", &beside_a_worker(&[TAKER], "taker(c)", "io"))]);
    for mode in MODES {
        let (recorded, trace) = record(&ws, mode, Some(1500), 1);
        assert_eq!(recorded.error(), over(1500), "{mode:?}");
        let (recorded_early, trace_early) = record(&early, mode, Some(LIMIT), 1);
        assert_eq!(recorded_early.error(), over(LIMIT), "{mode:?}");
        for tasks in [1, 2, 8] {
            let what = format!("{mode:?} on {tasks}");
            // The limit of the replay comes before the replay matched every line: the
            // replay stops with its own error, at its own place, as any run does.
            let (replayed, _, diverged) = replay(&ws, mode, Some(300), tasks, &trace);
            assert!(!diverged, "{what}");
            let said = replayed.error();
            assert!(said.starts_with(&over(300)), "{what}: {said}");
            assert_ne!(replayed.out, recorded.out, "{what}");
            // A smaller limit that comes after the replay matched every line: the
            // worker counts the steps the recorded worker counted, and the limit of
            // the replay comes first.
            let (replayed, _, diverged) =
                replay(&early, mode, Some(LIMIT / 2), tasks, &trace_early);
            assert!(!diverged, "{what}");
            let said = replayed.error();
            assert!(said.starts_with(&over(LIMIT / 2)), "{what}: {said}");
            // The limit of the recording, and none: the recorded error.
            for limit in [Some(LIMIT), None] {
                let (replayed, _, diverged) = replay(&early, mode, limit, tasks, &trace_early);
                assert!(!diverged, "{what}");
                assert_eq!(replayed, recorded_early, "{what}");
            }
        }
    }
}

/// A task that sends once and then reads a list past its end.
const BAD: &str = "function bad(e: Channel<I64>) -> I64 {
  send<I64>(e, 1)
  const xs = [1, 2, 3]
  return xs[spin(100)]
}

";

/// A task that sends once and then sleeps for a minute.
const SLEEPER: &str = "function sleeper(e: Channel<I64>) -> I64
effects { clock }
{
  send<I64>(e, 1)
  sleep_ms(60000)
  return 1
}

";

/// Four tasks that each send five values on one channel.
const PRODUCE: &str = "function produce(c: Channel<I64>, p: I64) -> I64 {
  var i = 0
  while i < 5 {
    send<I64>(c, p * 100 + i)
    i = i + 1
  }
  return i
}

";

/// A `main` that prints the 20 values of four producers in the order they came, with a
/// task that waits in a `receive` and a task that waits in its second `send` meanwhile,
/// and then ends with `last`. `ret` is its return type.
fn race_then(ret: &str, last: &str) -> String {
    let mut src = String::from(SPIN);
    for part in [TAKER, SENDER, PRODUCE, BAD, SLEEPER] {
        src.push_str(part);
    }
    src.push_str(&format!(
        "function heard(e: Channel<I64>) -> Text {{
  match receive<I64>(e) {{
    Some(v) => {{
      return \"sent\"
    }}
    None => {{
      return \"closed\"
    }}
  }}
}}

function main() -> {ret}
effects {{ io, clock }}
{{
  const quiet = channel<I64>(1)
  const full = channel<I64>(1)
  const values = channel<I64>(2)
  const e = channel<I64>(1)
  const t = spawn taker(quiet)
  const s = spawn sender(full)
  const p1 = spawn produce(values, 1)
  const p2 = spawn produce(values, 2)
  const p3 = spawn produce(values, 3)
  const p4 = spawn produce(values, 4)
  var k = 0
  while k < 20 {{
    match receive<I64>(values) {{
      Some(v) => {{
        print(text_of_int(v))
      }}
      None => {{
        print(\"closed\")
      }}
    }}
    k = k + 1
  }}
{last}}}
"
    ));
    program(&src)
}

/// How a run of `race_then` ends.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    /// `main` waits for a task that stopped with a run-time error, and stops with it.
    /// The run then goes on until its other tasks end, and they wait in channels: it
    /// stops with `every task is waiting`, and its trace says so (`"waiting":true`).
    ErrorThenEveryTaskWaits,
    /// The same while a task sleeps: the run stops at once with the error of the task.
    Error,
    /// `main` returns `Err` while a task sleeps.
    ReturnsErr,
}

const ENDS: [End; 3] = [End::ErrorThenEveryTaskWaits, End::Error, End::ReturnsErr];

impl End {
    fn program(self) -> String {
        let sleeps = "  const z = spawn sleeper(e)\n  print(\"sleeper \" + heard(e))\n";
        let stops = "  const b = spawn bad(e)\n  print(\"bad \" + heard(e))\n  \
                     print(text_of_int(wait<I64>(b)))\n";
        match self {
            End::ErrorThenEveryTaskWaits => race_then("Unit", stops),
            End::Error => race_then("Unit", &format!("{sleeps}{stops}")),
            End::ReturnsErr => race_then(
                "Result<Unit, Text>",
                &format!("{sleeps}  return Err(\"no\")\n"),
            ),
        }
    }

    /// Checks how the recorded run `r` ended, and what the last line of its trace lists.
    fn check(self, r: &Ran, trace: &str, what: &str) {
        let waiting = trace.lines().next().unwrap().contains("\"waiting\":true");
        let tasks = listed(trace);
        let state = |task: &str| {
            let found = tasks.iter().find(|t| t.0 == task);
            found.map(|t| (t.1.as_str(), t.2.as_deref()))
        };
        // The taker and the sender wait in every one of the runs; a producer may not
        // have ended yet on more than one thread.
        assert_eq!(state("1"), Some(("receive", Some("#1"))), "{what}\n{trace}");
        assert_eq!(state("2"), Some(("send", Some("#2"))), "{what}\n{trace}");
        match self {
            End::ErrorThenEveryTaskWaits => {
                assert_eq!(r.error(), "every task is waiting", "{what}");
                assert!(r.out.ends_with("bad sent\n"), "{what}: {r:?}");
                assert!(waiting, "{what}: {trace}");
                assert_eq!(state(""), Some(("error", None)), "{what}\n{trace}");
            }
            End::Error => {
                assert!(r.error().contains("outside the list"), "{what}: {r:?}");
                assert!(r.out.ends_with("sleeper sent\nbad sent\n"), "{what}: {r:?}");
                assert!(
                    !waiting && !trace.contains("\"returned\""),
                    "{what}: {trace}"
                );
                assert_eq!(state(""), Some(("error", None)), "{what}\n{trace}");
                assert_eq!(state("7"), Some(("sleep_ms", None)), "{what}\n{trace}");
            }
            End::ReturnsErr => {
                assert!(r.ended.as_ref().is_ok_and(|v| v.contains("no")), "{r:?}");
                assert!(r.out.ends_with("sleeper sent\n"), "{what}: {r:?}");
                let returned = "\"returned\":{\"error\":\"no\"}";
                assert!(!waiting && trace.contains(returned), "{what}: {trace}");
                assert_eq!(state(""), None, "{what}\n{trace}");
            }
        }
    }
}

#[test]
fn an_error_of_a_task_and_a_main_that_returns_err_while_tasks_waited_replay_on_one_thread() {
    for end in ENDS {
        let ws = workspace(&[("t.rift", &end.program())]);
        for mode in MODES {
            let what = format!("{end:?}: {mode:?}");
            let (r, trace, waited) = same_on_one_thread(&ws, mode, None, &what);
            end.check(&r, &trace, &what);
            match end {
                // The trace of a run in which every task waited: its replay ends that
                // way, as before plan 110.
                End::ErrorThenEveryTaskWaits => assert_eq!(waited.total(), 0, "{what}"),
                // The receive of the taker, the second send of the sender, and the
                // sleep of the sleeper.
                _ => assert_eq!((waited.channel, waited.effect), (2, 1), "{what}"),
            }
        }
    }
}

#[test]
fn recordings_on_eight_threads_of_runs_that_did_not_end_well_replay_on_one_two_and_eight() {
    let mut orders = BTreeSet::new();
    let mut waited_in_all = Waited::default();
    for end in ENDS {
        let ws = workspace(&[("t.rift", &end.program())]);
        for mode in MODES {
            for i in 0..40 {
                let (recorded, trace) = record(&ws, mode, None, 8);
                let what = format!("{end:?}: {mode:?}, recording {i}\n{trace}");
                end.check(&recorded, &trace, &what);
                // With the record of the stop, and as a trace that does not have it.
                for trace in [trace.clone(), without_stop(&trace)] {
                    for tasks in [1, 2, 8] {
                        let (replayed, waited, diverged) = replay(&ws, mode, None, tasks, &trace);
                        assert_eq!(replayed, recorded, "on {tasks}: {what}");
                        assert!(!diverged, "on {tasks}: {what}");
                        waited_in_all.channel += waited.channel;
                        waited_in_all.effect += waited.effect;
                    }
                }
                orders.insert(recorded.out);
            }
        }
    }
    assert!(
        orders.len() >= 6,
        "the recordings gave {} orders, so the order was not tested",
        orders.len()
    );
    // 1,440 replays of traces of the two ends that are not every task waiting.
    assert!(waited_in_all.channel >= 1440, "{waited_in_all:?}");
}

/// A pipe: its read end and its write end.
fn pipe() -> (File, File) {
    let mut fds = [0; 2];
    // SAFETY: `fds` has room for the two descriptors `pipe` writes.
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0, "pipe failed");
    // SAFETY: each descriptor is new and owned by nothing else.
    unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) }
}

/// A `main` that starts `slow(c)`, waits until that task sent, and then works until the
/// step limit while the task waits in the slow effect it made after its send.
fn beside_a_slow_effect(slow: &str, effects: &str) -> String {
    program(&format!(
        "{SPIN}{slow}
function main() -> Unit
effects {{ {effects} }}
{{
  const c = channel<I64>(1)
  const t = spawn slow(c)
  const _ = receive<I64>(c)
  print(\"working\")
  print(text_of_int(spin(1000000)))
  print(text_of_int(wait<I64>(t)))
}}
"
    ))
}

/// A task that sends and then makes the call `call`, whose result it drops, with the
/// effects `effects`.
fn slow(call: &str, effects: &str) -> String {
    format!(
        "function slow(c: Channel<I64>) -> I64
effects {{ {effects} }}
{{
  send<I64>(c, 1)
  const r = {call}
  return 1
}}
"
    )
}

/// Checks the recording of a run stopped at `LIMIT` while a task waited in the effect
/// `name`: the trace has no line of the effect and lists the task in it, and it replays
/// to the recording on 1, 2, and 8 threads, with the record of the stop and without it.
fn replays_with_an_effect_that_had_not_ended(
    ws: &Workspace,
    mode: Native,
    name: &str,
    recorded: Ran,
    trace: &str,
) {
    assert_eq!(recorded.error(), over(LIMIT), "{name}: {mode:?}");
    assert_eq!(recorded.out, "working\n", "{name}: {mode:?}");
    let of_the_effect = |l: &&&str| l.contains(&format!("\"effect\":\"{name}\""));
    assert_eq!(
        lines(trace).iter().filter(of_the_effect).count(),
        0,
        "{trace}"
    );
    let tasks = [("", "running", None), ("1", name, None)];
    follows(ws, mode, Some(LIMIT), &recorded, trace, &tasks, name);
    let (replayed, waited, diverged) = replay(ws, mode, Some(LIMIT), 1, &without_stop(trace));
    assert_eq!(replayed, recorded, "{name}: {mode:?}\n{trace}");
    assert!(!diverged, "{name}: {mode:?}");
    assert_eq!(waited.effect, 1, "{name}: {mode:?}: {waited:?}");
}

#[test]
fn a_read_line_that_waited_at_the_step_limit_waits_in_the_replay() {
    let ws = workspace(&[(
        "t.rift",
        &beside_a_slow_effect(&slow("read_line()", "io"), "io"),
    )]);
    for mode in MODES {
        // No line comes while the run lasts; the end of the input ends the read after it.
        let (read, write) = pipe();
        let (recorded, trace, _) = record_reading(&ws, mode, Some(LIMIT), 1, Some(read));
        drop(write);
        replays_with_an_effect_that_had_not_ended(&ws, mode, "read_line", recorded, &trace);
    }
}

#[test]
fn a_process_that_ran_at_the_step_limit_waits_in_the_replay() {
    let calls = [
        ("process_run", "process_run(\"sleep\", [\"30\"])"),
        (
            "process_run_in",
            "process_run_in(\"/\", \"sleep\", [\"30\"])",
        ),
    ];
    for (name, call) in calls {
        let src = beside_a_slow_effect(&slow(call, "process"), "io, process");
        let ws = workspace(&[("t.rift", &src)]);
        for mode in MODES {
            let (recorded, trace) = record(&ws, mode, Some(LIMIT), 1);
            replays_with_an_effect_that_had_not_ended(&ws, mode, name, recorded, &trace);
        }
    }
}

#[test]
fn a_sleep_an_accept_and_a_receive_of_a_datagram_that_waited_at_the_step_limit_wait_in_the_replay()
{
    let sleeps = beside_a_slow_effect(&slow("sleep_ms(60000)", "clock"), "io, clock");
    let accepts = "function slow(c: Channel<I64>) -> I64
effects { net }
{
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      send<I64>(c, 1)
      const r = net_accept(l)
      return 1
    }
    Err(e) => {
      send<I64>(c, 0)
      return 0
    }
  }
}
";
    let datagrams = accepts
        .replace("net_listen", "udp_bind")
        .replace("net_accept(l)", "udp_recv(l, 64)");
    let accepts = beside_a_slow_effect(accepts, "io, net");
    let datagrams = beside_a_slow_effect(&datagrams, "io, net");
    for (name, src) in [
        ("sleep_ms", sleeps),
        ("net_accept", accepts),
        ("udp_recv", datagrams),
    ] {
        let ws = workspace(&[("t.rift", &src)]);
        for mode in MODES {
            let (recorded, trace) = record(&ws, mode, Some(LIMIT), 1);
            replays_with_an_effect_that_had_not_ended(&ws, mode, name, recorded, &trace);
        }
    }
}

/// A named pipe at `path`.
fn fifo(path: &std::path::Path) {
    let path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
    // SAFETY: `path` is a string that ends in a zero byte.
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0, "mkfifo");
}

/// Opens `path`, a named pipe, without waiting for its other end.
fn open_now(path: &std::path::Path, write: bool) -> std::io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(!write).write(write);
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK).open(path)
}

#[test]
fn a_file_read_and_a_file_write_that_waited_at_the_step_limit_wait_in_the_replay() {
    let dir = TestDir::new("stopped-file-calls");
    for mode in MODES {
        // A read of a named pipe waits until something opens it to write.
        let path = dir.join(format!("{mode:?}.read"));
        fifo(&path);
        let call = format!("file_read(\"{}\")", path.display());
        let ws = workspace(&[(
            "t.rift",
            &beside_a_slow_effect(&slow(&call, "fs"), "io, fs"),
        )]);
        let (recorded, trace) = record(&ws, mode, Some(LIMIT), 1);
        // The read goes on after the run: opening the pipe to write ends it. The open
        // fails while the thread that reads has not opened the pipe yet.
        let opened = (0..1000).find_map(|_| {
            let w = open_now(&path, true);
            if w.is_err() {
                std::thread::sleep(Duration::from_millis(10));
            }
            w.ok()
        });
        assert!(opened.is_some(), "{mode:?}: nothing reads the named pipe");
        replays_with_an_effect_that_had_not_ended(&ws, mode, "file_read", recorded, &trace);

        // A write of a named pipe waits until something opens it to read.
        let path = dir.join(format!("{mode:?}.write"));
        fifo(&path);
        let call = format!("file_write(\"{}\", \"x\")", path.display());
        let ws = workspace(&[(
            "t.rift",
            &beside_a_slow_effect(&slow(&call, "fs"), "io, fs"),
        )]);
        let (recorded, trace) = record(&ws, mode, Some(LIMIT), 1);
        // The write goes on after the run, and ends when this end has read it.
        let mut reader = open_now(&path, false).unwrap();
        let mut byte = [0u8; 1];
        let written = (0..1000).any(|_| {
            let got = std::io::Read::read(&mut reader, &mut byte).unwrap_or(0);
            if got == 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            got == 1
        });
        assert!(
            written && byte == *b"x",
            "{mode:?}: nothing wrote the named pipe"
        );
        replays_with_an_effect_that_had_not_ended(&ws, mode, "file_write", recorded, &trace);
    }
}

/// A generated program of tasks and channels: up to 3 channels of capacity 1 or 2, up to
/// 4 tasks that each take every channel, and a `main` that makes them, acts itself, and
/// waits for each task. A task and `main` do up to 6 things in a row: work in a loop,
/// send, receive, receive without waiting, print, or (seldom) close. Many of the
/// programs stop with every task waiting or with a send to a closed channel.
fn generated(rng: &mut Rng) -> String {
    let channels = 1 + rng.below(3);
    let tasks = 1 + rng.below(4);
    let names: Vec<String> = (0..channels).map(|c| format!("c{c}")).collect();
    let params: Vec<String> = (names.iter())
        .map(|c| format!("{c}: Channel<I64>"))
        .collect();
    let mut src = String::new();
    for t in 1..=tasks {
        src.push_str(&format!(
            "function task{t}({}) -> I64\neffects {{ io, clock }}\n{{\n  var acc = {t}\n",
            params.join(", ")
        ));
        actions(rng, &format!("task {t}"), channels, &mut src);
        src.push_str("  return acc\n}\n\n");
    }
    src.push_str("function main() -> Unit\neffects { io, clock }\n{\n");
    for c in &names {
        src.push_str(&format!(
            "  const {c} = channel<I64>({})\n",
            1 + rng.below(2)
        ));
    }
    for t in 1..=tasks {
        src.push_str(&format!(
            "  const t{t} = spawn task{t}({})\n",
            names.join(", ")
        ));
    }
    src.push_str("  var acc = 0\n");
    actions(rng, "main", channels, &mut src);
    for t in 1..=tasks {
        src.push_str(&format!("  acc = acc + wait<I64>(t{t})\n"));
    }
    src.push_str("  print(\"end \" + text_of_int(acc))\n}\n");
    program(&src)
}

/// Up to 6 things that `who` does with `acc` and the channels.
fn actions(rng: &mut Rng, who: &str, channels: u64, src: &mut String) {
    for j in 0..1 + rng.below(6) {
        let c = rng.below(channels);
        let text = match rng.below(100) {
            0..25 => format!(
                "  var i{j} = 0\n  while i{j} < {} {{\n    acc = acc + i{j}\n    i{j} = i{j} + 1\n  }}\n",
                rng.below(60)
            ),
            25..50 => format!("  send<I64>(c{c}, acc + {j})\n"),
            50..75 => format!(
                "  match receive<I64>(c{c}) {{\n    Some(v) => {{\n      acc = acc + v\n    }}\n    None => {{\n      acc = acc - 1\n    }}\n  }}\n"
            ),
            75..85 => format!(
                "  match receive_within<I64>(c{c}, 0) {{\n    Ok(got) => {{\n      acc = acc + 7\n    }}\n    Err(e) => {{\n      acc = acc + 100\n    }}\n  }}\n"
            ),
            85..95 => format!("  print(\"{who}: \" + text_of_int(acc))\n"),
            _ => format!("  close<I64>(c{c})\n"),
        };
        src.push_str(&text);
    }
}

/// The seed of the generated programs (plan 110).
const SEED: u64 = 0x1107_C4A2_6E5B_93D1;

#[test]
fn five_hundred_generated_programs_stopped_at_a_random_step_replay_to_the_recording() {
    let mut rng = Rng(SEED);
    // The replays in which a call waited for the end, and the ways the recordings ended.
    let mut waited = 0;
    let mut at_the_limit = 0;
    let mut ends = BTreeSet::new();
    for i in 0..500 {
        let src = generated(&mut rng);
        let ws = workspace(&[("t.rift", &src)]);
        let (whole, _, total) = record_reading(&ws, Native::Off, None, 1, None);
        assert!(total < 20_000, "program {i}: {total} steps\n{src}");
        ends.insert(whole.error().to_string());
        let limit = 1 + rng.below(total.max(1));
        for mode in MODES {
            let what = format!("program {i} with a limit of {limit} of {total}\n{src}");
            let (recorded, _, w) = same_on_one_thread(&ws, mode, Some(limit), &what);
            waited += usize::from(w.total() > 0);
            at_the_limit += usize::from(recorded.error() == over(limit));
            // The whole run replays too, however it ended.
            let (again, _, _) = same_on_one_thread(&ws, mode, None, &what);
            assert_eq!(again, whole, "{what}: {mode:?}");
        }
    }
    println!("{at_the_limit} of 1500 recordings stopped at the limit, {waited} replays had a wait");
    println!("the whole runs ended with: {ends:?}");
    assert!(at_the_limit >= 600, "{at_the_limit} recordings stopped");
    assert!(waited >= 300, "{waited} replays had a call that waited");
    // Runs that ended well, with every task waiting, and with a run-time error.
    assert!(ends.len() >= 3, "{ends:?}");
}

/// A generated program as `generated` makes, with more that a task can wait in: a
/// `receive_within`, a `sleep_ms`, and a `select` with an `after` arm, each with a time
/// that ends at once, one of a millisecond, or one too far for the clock; and tasks and
/// a `main` that spawn a helper task and wait for it at once, so that its job runs on
/// their stack when no thread took it first.
fn wider(rng: &mut Rng) -> String {
    let channels = 1 + rng.below(3);
    let tasks = 1 + rng.below(4);
    let names: Vec<String> = (0..channels).map(|c| format!("c{c}")).collect();
    let params: Vec<String> = (names.iter())
        .map(|c| format!("{c}: Channel<I64>"))
        .collect();
    let (names, params) = (names.join(", "), params.join(", "));
    let mut src = format!(
        "function helper({params}, n: I64) -> I64\neffects {{ io, clock }}\n{{\n  var acc = n\n"
    );
    more_actions(rng, "helper", channels, None, &mut src);
    src.push_str("  return acc\n}\n\n");
    for t in 1..=tasks {
        src.push_str(&format!(
            "function task{t}({params}) -> I64\neffects {{ io, clock }}\n{{\n  var acc = {t}\n"
        ));
        more_actions(rng, &format!("task {t}"), channels, Some(&names), &mut src);
        src.push_str("  return acc\n}\n\n");
    }
    src.push_str("function main() -> Unit\neffects { io, clock }\n{\n");
    for c in 0..channels {
        src.push_str(&format!(
            "  const c{c} = channel<I64>({})\n",
            1 + rng.below(2)
        ));
    }
    for t in 1..=tasks {
        src.push_str(&format!("  const t{t} = spawn task{t}({names})\n"));
    }
    src.push_str("  var acc = 0\n");
    more_actions(rng, "main", channels, Some(&names), &mut src);
    for t in 1..=tasks {
        src.push_str(&format!("  acc = acc + wait<I64>(t{t})\n"));
    }
    src.push_str("  print(\"end \" + text_of_int(acc))\n}\n");
    program(&src)
}

/// Up to 6 things that `who` does with `acc` and the channels: those of `actions`, the
/// waits with a time, and, with the channels `spawns` to give it, a helper task that
/// it spawns and waits for.
fn more_actions(rng: &mut Rng, who: &str, channels: u64, spawns: Option<&str>, src: &mut String) {
    const TAKES: &str = "      match got {\n        Some(v) => {\n          acc = acc + v\n        }\n        None => {\n          acc = acc - 1\n        }\n      }\n";
    for j in 0..1 + rng.below(6) {
        let c = rng.below(channels);
        let time = match rng.below(6) {
            0..3 => "0",
            3..5 => "1",
            _ => FOR_EVER,
        };
        let work = format!(
            "  var i{j} = 0\n  while i{j} < {} {{\n    acc = acc + i{j}\n    i{j} = i{j} + 1\n  }}\n",
            rng.below(60)
        );
        let text = match (rng.below(100), spawns) {
            (0..18, _) => work,
            (18..36, _) => format!("  send<I64>(c{c}, acc + {j})\n"),
            (36..52, _) => format!(
                "  match receive<I64>(c{c}) {{\n    Some(v) => {{\n      acc = acc + v\n    }}\n    None => {{\n      acc = acc - 1\n    }}\n  }}\n"
            ),
            (52..62, _) => format!(
                "  match receive_within<I64>(c{c}, {time}) {{\n    Ok(got) => {{\n      acc = acc + 7\n    }}\n    Err(e) => {{\n      acc = acc + 100\n    }}\n  }}\n"
            ),
            (62..70, _) => format!("  sleep_ms({time})\n"),
            (70..80, _) => format!(
                "  select {{\n    receive<I64>(c{c}) as got => {{\n{TAKES}    }}\n    after {time} => {{\n      acc = acc + 3\n    }}\n  }}\n"
            ),
            (80..88, _) => format!("  print(\"{who}: \" + text_of_int(acc))\n"),
            (88..96, Some(names)) => {
                format!("  acc = acc + wait<I64>(spawn helper({names}, acc % 5))\n")
            }
            (88..96, None) => work,
            _ => format!("  close<I64>(c{c})\n"),
        };
        src.push_str(&text);
    }
}

/// The seed of the programs recorded on 8 threads (plan 113: with `wider`).
const SEED_ON_THREADS: u64 = SEED ^ 0x113F_FFFF;

#[test]
fn recordings_on_eight_threads_stopped_at_a_step_limit_replay_to_their_output_and_error() {
    // On more than one thread the step limit comes in the task that found no steps
    // left, and a replay runs the tasks in another order. The trace says how the run
    // stopped, so the replay ends with the recorded error when it came to that place,
    // on any number of threads, with the step limit of the recording and with none.
    //
    // The programs wait with times too, and spawn tasks that they wait for at once
    // (`wider`). Each recording is replayed in the mode that recorded it and in the
    // next one: a task counts the same steps in every mode.
    let mut rng = Rng(SEED_ON_THREADS);
    let mut stopped = 0;
    let mut past = 0;
    let mut states = BTreeSet::new();
    for i in 0..300 {
        let src = wider(&mut rng);
        let ws = workspace(&[("t.rift", &src)]);
        let (_, _, total) = record_reading(&ws, Native::Typed, None, 1, None);
        let limit = 1 + rng.below(total.max(1));
        for (m, mode) in MODES.into_iter().enumerate() {
            let (recorded, trace) = record(&ws, mode, Some(limit), 8);
            // On more than one thread the message goes on after these words.
            if !recorded.error().starts_with(&over(limit)) {
                continue;
            }
            stopped += 1;
            states.extend(listed(&trace).into_iter().map(|t| t.1));
            for replayer in [mode, MODES[(m + 1) % 3]] {
                for tasks in [1, 2, 8] {
                    for max_steps in [Some(limit), None] {
                        let (replayed, waited, diverged) =
                            replay(&ws, replayer, max_steps, tasks, &trace);
                        let what = format!(
                            "program {i}, {mode:?}, replayed in {replayer:?} on {tasks} with \
                             {max_steps:?}\n{src}\n{trace}"
                        );
                        assert_eq!(replayed, recorded, "{what}");
                        assert!(!diverged, "{what}");
                        past += usize::from(waited.past > 0);
                    }
                }
            }
        }
    }
    println!("{stopped} recordings stopped at the limit; {past} replays had a task past its place");
    println!("the tasks were listed as: {states:?}");
    assert!(stopped >= 600, "{stopped} recordings stopped at the limit");
    // Every state a task of these programs can be listed in.
    for state in [
        "running",
        "not_started",
        "wait",
        "send",
        "receive",
        "receive_within",
        "select",
        "sleep_ms",
    ] {
        assert!(
            states.contains(state),
            "no task was listed as `{state}`: {states:?}"
        );
    }
}

/// The error of a replay whose trace does not say how its run stopped, in which every
/// task waits in a call with no line left and `main` has not returned.
const TRACE_ENDED_IN_CALLS: &str =
    "the trace ended while tasks waited in calls that have no line in the trace";

/// The same after `main` returned.
const STRANDED_IN_CALLS: &str =
    "the entry returned while tasks waited in calls that have no line in the trace";

/// The lines of an error without its frames.
fn said(r: &Ran) -> Vec<&str> {
    let lines = r.ended.as_ref().expect_err("the run stops");
    (lines.iter())
        .map(|l| l.as_str())
        .filter(|l| !l.trim_start().starts_with("at ") && !l.contains("spawned at"))
        .collect()
}

#[test]
fn a_replay_of_a_trace_that_does_not_say_how_its_run_stopped_lists_what_each_task_waits_for() {
    // A trace without the record of the stop, as that of a run ended from outside: a
    // call that can wait and has no line left waits. Without the step limit of the
    // recording the worker ends its work and waits in its send, so every task waits in
    // a call with no line: the replay stops there, and says so with a text of its own.
    let waits = workspace(&[("t.rift", &beside_a_worker(&[TAKER], "taker(c)", "io"))]);
    // The same after `main` returned.
    let returns = program(&format!(
        "{SPIN}{SENDER}function main() -> Unit
effects {{ io }}
{{
  const c = channel<I64>(1)
  const s = spawn sender(c)
  const w = spawn spin(100000)
  print(\"start\")
}}
"
    ));
    let returns = workspace(&[("t.rift", &returns)]);
    for mode in MODES {
        let (recorded, trace) = record(&waits, mode, Some(LIMIT), 1);
        assert_eq!(recorded.error(), over(LIMIT), "{mode:?}");
        let (recorded, returned) = record(&returns, mode, Some(LIMIT), 1);
        assert_eq!(recorded.error(), over(LIMIT), "{mode:?}");
        for tasks in [1, 2, 8] {
            let lenient = without_stop(&trace);
            let (replayed, waited, diverged) = replay(&waits, mode, None, tasks, &lenient);
            assert!(!diverged, "{mode:?} on {tasks}: {replayed:?}");
            assert_eq!(waited.channel, 3, "{mode:?} on {tasks}");
            assert_eq!(
                said(&replayed),
                [
                    TRACE_ENDED_IN_CALLS,
                    "  the entry waits to receive",
                    "  task 1 waits to receive",
                    "  task 2 waits to send"
                ],
                "{mode:?} on {tasks}"
            );
            let lenient = without_stop(&returned);
            let (replayed, _, diverged) = replay(&returns, mode, None, tasks, &lenient);
            assert!(!diverged, "{mode:?} on {tasks}: {replayed:?}");
            assert_eq!(replayed.out, "start\n", "{mode:?} on {tasks}");
            assert_eq!(
                said(&replayed),
                [STRANDED_IN_CALLS, "  task 1 waits to send"],
                "{mode:?} on {tasks}"
            );
        }
    }
}

#[test]
fn a_slow_effect_with_no_line_left_in_a_trace_of_a_run_in_which_every_task_waited_diverges() {
    // A run in which every task waited had no slow effect in flight.
    let waits = "function main() -> Unit
effects { io, fs }
{
  const d = channel<I64>(1)
  print(\"start\")
  match receive<I64>(d) {
    Some(v) => {
      print(\"got\")
    }
    None => {
      print(\"none\")
    }
  }
}
";
    let dir = TestDir::new("stopped-not-written");
    let file = dir.join("written.txt");
    let call = format!(
        "  const r = file_write(\"{}\", \"x\")\n  match receive",
        file.display()
    );
    let writes = waits.replace("  match receive", &call);
    let recorded = workspace(&[("t.rift", &program(waits))]);
    let changed = workspace(&[("t.rift", &program(&writes))]);
    for mode in MODES {
        let (r, trace, _) = same_on_one_thread(&recorded, mode, None, "every task waits");
        assert_eq!(r.error(), "every task is waiting", "{mode:?}");
        let called = format!("file_write(\"{}\", \"x\")", file.display());
        let message = no_line_for(1, "", 0, &called);
        diverges(
            &changed,
            mode,
            &trace,
            "start\n",
            &message,
            "with the record",
        );
        diverges(
            &changed,
            mode,
            &without_stop(&trace),
            "start\n",
            &message,
            "without it",
        );
        assert!(!file.exists(), "{mode:?}: a replay wrote a file");
    }
}

/// A task that sends 1, 2, and 3 on a channel of capacity 1 that nobody receives from.
const THREE_SENDS: &str = "function sender(c: Channel<I64>) -> I64 {
  send<I64>(c, 1)
  send<I64>(c, 2)
  send<I64>(c, 3)
  return 0
}

";

#[test]
fn rift_trace_gives_the_value_of_a_send_that_waited_to_no_event() {
    // The second send waits when the run stops: at the step limit, and when every task
    // waits. `rift trace` shows the first send with its own value, 1.
    let at_the_limit = program(&format!(
        "{SPIN}{THREE_SENDS}function main() -> Unit
effects {{ io }}
{{
  const c = channel<I64>(1)
  const d = channel<I64>(1)
  const ts = spawn sender(c)
  const tw = spawn spin(100000)
  print(\"start\")
  const _ = receive<I64>(d)
}}
"
    ));
    let every_task_waits = at_the_limit.replace("  const tw = spawn spin(100000)\n", "");
    for (src, limit) in [(at_the_limit, "5000"), (every_task_waits, "1000000")] {
        let dir = TestDir::with_files("stopped-send-value", &[("t.rift", &src)]);
        let file = dir.join("t.rift");
        let trace = dir.join("run.trace");
        for native in ["off", "tir", "typed"] {
            let os = std::ffi::OsStr::new;
            let limits = [os("--tasks"), os("1"), os("--max-steps"), os(limit)];
            let mut record = vec![os("run"), os("--record"), trace.as_os_str()];
            record.extend(limits);
            record.push(file.as_os_str());
            let recorded = rift(native, &record);
            assert!(!recorded.status.success(), "{native}: {recorded:?}");
            let whole = std::fs::read_to_string(&trace).unwrap();
            // With the record of the stop, and as a trace that does not have it.
            for text in [whole.clone(), without_stop(&whole)] {
                std::fs::write(&trace, &text).unwrap();
                let mut args = vec![os("trace"), os("--replay"), trace.as_os_str()];
                args.extend([os("--max-steps"), os(limit), file.as_os_str()]);
                let shown = rift(native, &args);
                let events = String::from_utf8_lossy(&shown.stdout).into_owned();
                let sends: Vec<&str> = (events.lines())
                    .filter(|l| l.contains("\"kind\":\"send\""))
                    .collect();
                assert_eq!(sends.len(), 1, "{native}: {events}\n{text}");
                assert!(
                    sends[0].contains("\"n\":1,\"value\":\"1\""),
                    "{native}: {events}"
                );
                assert!(!events.contains("\"value\":\"2\""), "{native}: {events}");
            }
        }
    }
}

#[test]
fn a_task_that_was_spawned_in_a_trace_whose_every_line_is_the_entrys_takes_no_line_of_it() {
    // The trace of a run that ended well, in which only `main` made effects.
    let alone = "function main() -> Unit
effects { io }
{
  const c = channel<I64>(2)
  send<I64>(c, 1)
  print(\"done\")
}
";
    // A task makes the send that the trace has as `main`'s.
    let spawns = "function sends(c: Channel<I64>) -> I64 {
  send<I64>(c, 1)
  return 1
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(2)
  const n = wait<I64>(spawn sends(c))
  print(\"done\")
}
";
    let recorded = workspace(&[("t.rift", &program(alone))]);
    let changed = workspace(&[("t.rift", &program(spawns))]);
    for mode in MODES {
        let (r, trace, _) = same_on_one_thread(&recorded, mode, None, "alone");
        assert!(r.ended.is_ok() && !trace.contains("\"task\""), "{trace}");
        for tasks in [1, 2, 8] {
            let (replayed, _, diverged) = replay(&changed, mode, None, tasks, &trace);
            assert!(diverged, "{mode:?} on {tasks}: {replayed:?}");
            assert_eq!(
                replayed.error(),
                "replay diverged at effect #3, effect #1 of task 1: the trace has no more \
                 effects of the task, but the program called send on channel #1",
                "{mode:?} on {tasks}"
            );
        }
    }
}

/// The largest `I64`: a time too far for the clock.
const FOR_EVER: &str = "9223372036854775807";

#[test]
fn a_call_with_a_time_too_far_for_the_clock_is_recorded_and_replayed_as_the_same_call() {
    // A `receive_within` with such a limit is a `receive`, and the record of the stop
    // lists it as one; a `sleep_ms` and a `select` with such an `after` keep their names.
    let timed = TIMED.replace("60000", FOR_EVER);
    let sleeps = format!(
        "function sleeps(c: Channel<I64>) -> I64
effects {{ clock }}
{{
  sleep_ms({FOR_EVER})
  return 1
}}

"
    );
    let selects = format!(
        "function selects(c: Channel<I64>) -> I64
effects {{ clock }}
{{
  select {{
    receive<I64>(c) as got => {{
      return 1
    }}
    after {FOR_EVER} => {{
      return 0
    }}
  }}
}}

"
    );
    let cases = [
        (timed.as_str(), "timed(c)", "receive", Some("#1")),
        (sleeps.as_str(), "sleeps(c)", "sleep_ms", None),
        (selects.as_str(), "selects(c)", "select", None),
    ];
    for (part, call, state, channel) in cases {
        let ws = workspace(&[("t.rift", &beside_a_worker(&[part], call, "io, clock"))]);
        for mode in MODES {
            let tasks = [
                ("", "receive", Some("#2")),
                ("1", state, channel),
                ("2", "running", None),
            ];
            stops_at_the_limit_and_follows(&ws, mode, &tasks, call);
        }
    }
    // The same `receive_within` when every task waits.
    let src = program(&format!(
        "{timed}function main() -> Unit
effects {{ io, clock }}
{{
  const c = channel<I64>(1)
  const d = channel<I64>(1)
  const t = spawn timed(c)
  print(\"start\")
  const _ = receive<I64>(d)
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    for mode in MODES {
        let (recorded, trace, _) = same_on_one_thread(&ws, mode, None, "every task waits");
        assert_eq!(recorded.error(), "every task is waiting", "{mode:?}");
        let tasks = [("", "receive", Some("#2")), ("1", "receive", Some("#1"))];
        follows(
            &ws,
            mode,
            None,
            &recorded,
            &trace,
            &tasks,
            "every task waits",
        );
    }
}

#[test]
fn a_spawned_task_takes_no_effect_line_of_the_entry() {
    // The trace of a run in which only `main` made effects. In the changed program a
    // task makes the first of them.
    let alone = "function main() -> Unit
effects { io }
{
  print(\"hello\")
  print(\"bye\")
}
";
    let spawns = "function hello() -> I64
effects { io }
{
  print(\"hello\")
  return 1
}

function main() -> Unit
effects { io }
{
  const n = wait<I64>(spawn hello())
  print(\"bye\")
}
";
    let recorded = workspace(&[("t.rift", &program(alone))]);
    let changed = workspace(&[("t.rift", &program(spawns))]);
    for mode in MODES {
        let (r, trace, _) = same_on_one_thread(&recorded, mode, None, "alone");
        assert!(r.ended.is_ok(), "{mode:?}: {r:?}");
        // The entry has lines left: the message says that the task has none.
        let message = no_line_for(2, "1", 0, "print(\"hello\")");
        for tasks in [1, 2, 8] {
            let (replayed, _, diverged) = replay(&changed, mode, None, tasks, &trace);
            assert!(diverged, "{mode:?} on {tasks}: {replayed:?}");
            assert_eq!(replayed.error(), message, "{mode:?} on {tasks}");
            assert_eq!(replayed.out, "", "{mode:?} on {tasks}");
        }
    }
}

#[test]
fn a_task_that_ends_where_the_record_lists_it_in_a_call_is_a_divergence() {
    // The recorded run stopped while the task waited in its second send. In the changed
    // program the task ends after the first.
    let once = "function sender(c: Channel<I64>) -> I64 {
  send<I64>(c, 1)
  return 1
}

";
    // In this one it waits in a `receive` on another channel for good.
    let elsewhere = "function sender(c: Channel<I64>) -> I64 {
  send<I64>(c, 1)
  const d = channel<I64>(1)
  const _ = receive<I64>(d)
  return 1
}

";
    let recorded = workspace(&[("t.rift", &beside_a_worker(&[SENDER], "sender(c)", "io"))]);
    let ends = workspace(&[("t.rift", &beside_a_worker(&[once], "sender(c)", "io"))]);
    let waits = workspace(&[("t.rift", &beside_a_worker(&[elsewhere], "sender(c)", "io"))]);
    for mode in MODES {
        let (r, trace) = record(&recorded, mode, Some(LIMIT), 1);
        assert_eq!(r.error(), over(LIMIT), "{mode:?}");
        for tasks in [1, 2, 8] {
            for max_steps in [Some(LIMIT), None] {
                let what = format!("{mode:?} on {tasks} with {max_steps:?}");
                let (replayed, _, diverged) = replay(&ends, mode, max_steps, tasks, &trace);
                assert!(diverged, "{what}: {replayed:?}");
                assert_eq!(
                    replayed.error(),
                    early(
                        "task 1",
                        "1 step",
                        "2 steps",
                        "waited in send on channel #1",
                        "ended the task"
                    ),
                    "{what}"
                );
                // It makes a channel first, which is a step more than the recorded task
                // had counted when it waited in its send.
                let (replayed, _, diverged) = replay(&waits, mode, max_steps, tasks, &trace);
                assert!(diverged, "{what}: {replayed:?}");
                assert_eq!(
                    replayed.error(),
                    "replay diverged: the recorded run stopped while task 1 waited in send on \
                     channel #1, but in the replay it counted the steps of the recorded task \
                     first and did not come to that call",
                    "{what}"
                );
            }
        }
    }
}

#[test]
fn an_entry_that_stopped_with_its_error_is_not_listed_as_waiting_for_a_job_left_on_the_queue() {
    // `main` stops with its own error. The task nobody waited for then runs on the
    // stack of `main`, and finds no steps left.
    let src = program(&format!(
        "{SPIN}function main() -> Unit
effects {{ io }}
{{
  const w = spawn spin(1000000)
  print(\"start\")
  var xs: List<I64> = []
  print(text_of_int(xs[3]))
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    for mode in MODES {
        let (recorded, trace, _) = same_on_one_thread(&ws, mode, Some(LIMIT), "a job left");
        assert_eq!(recorded.error(), over(LIMIT), "{mode:?}");
        let tasks = [("", "error", None), ("1", "running", None)];
        follows(
            &ws,
            mode,
            Some(LIMIT),
            &recorded,
            &trace,
            &tasks,
            "a job left",
        );
    }
}

#[test]
fn rift_trace_places_the_recorded_error_of_a_run_that_stopped_at_its_step_limit() {
    let src = beside_a_worker(&[TAKER], "taker(c)", "io");
    let dir = TestDir::with_files("stopped-error-place", &[("t.rift", &src)]);
    let file = dir.join("t.rift");
    let trace = dir.join("run.trace");
    let os = std::ffi::OsStr::new;
    for native in ["off", "tir", "typed"] {
        let limits = [os("--tasks"), os("1"), os("--max-steps"), os("5000")];
        let mut record = vec![os("run"), os("--record"), trace.as_os_str()];
        record.extend(limits);
        record.push(file.as_os_str());
        let recorded = rift(native, &record);
        let said = String::from_utf8_lossy(&recorded.stderr).into_owned();
        assert!(said.contains(&over(5000)), "{native}: {said}");
        // With no step limit the replay ends with the recorded error, whose frames
        // the trace holds.
        let shown = rift(
            native,
            &[
                os("trace"),
                os("--replay"),
                trace.as_os_str(),
                file.as_os_str(),
            ],
        );
        let events = String::from_utf8_lossy(&shown.stdout).into_owned();
        let last = events.lines().last().unwrap_or("");
        assert!(last.contains("\"kind\":\"error\""), "{native}: {events}");
        assert!(
            last.contains("\"at\":{\"function\":\"t.spin\""),
            "{native}: {last}"
        );
        assert!(last.contains(&over(5000)), "{native}: {last}");
    }
}

// Plan 113: the record of a stop has each task's own count of steps, and a replay holds
// each listed task to it.

/// What fixes the count of steps of each task that a recording lists in a call: the
/// lines of every task, with the number of each channel operation in the order of its
/// channel (a send whose number comes after the close's fails), and what the record of
/// the stop lists, without the counts. Tasks act on each other only through channels
/// and through the results that `wait` gives, and a task's result follows from its
/// lines and from the results it waited for. So two recordings of one program with the
/// same key ran each of those tasks through the same code to the same call.
///
/// With the key, the count of each task listed in a call or at its own error. A task in
/// its own code, and one in a `wait`, was stopped wherever it then was: the record
/// does not say which `wait` a task was in.
fn counts_at_calls(trace: &str) -> (String, Vec<(String, u64)>) {
    let trace = read_trace(trace).unwrap();
    let mut lines: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for e in &trace.entries {
        let channel = e.channel.as_ref().map(|c| (c.0.to_string(), c.1));
        let line = format!("{} {:?} {:?} {channel:?}", e.effect, e.args, e.result);
        lines.entry(e.task.to_string()).or_default().push(line);
    }
    let Some(stopped) = &trace.stopped else {
        return (format!("{lines:?}"), Vec::new());
    };
    let tasks = &stopped.stop.tasks;
    let listed: Vec<_> = (tasks.iter())
        .map(|t| (t.task.to_string(), &t.state, &t.channel, t.spawned))
        .collect();
    let counts = (tasks.iter())
        .filter(|t| !["running", "not_started", "wait"].contains(&&*t.state))
        .map(|t| (t.task.to_string(), t.steps))
        .collect();
    (format!("{lines:?} {listed:?}"), counts)
}

/// The seed of the programs whose counts are compared (plan 113).
const SEED_OF_COUNTS: u64 = 0x1130_5EED_C0DE_0001;

#[test]
fn a_task_counts_the_same_steps_to_the_same_call_on_one_and_eight_threads_in_each_mode() {
    let mut rng = Rng(SEED_OF_COUNTS);
    let (mut compared, mut on_threads, mut recordings) = (0, 0, 0);
    for i in 0..300 {
        let src = generated(&mut rng);
        let ws = workspace(&[("t.rift", &src)]);
        let (_, _, total) = record_reading(&ws, Native::Typed, None, 1, None);
        // The whole run, which stops when every task waits or with an error in most
        // programs, and two step limits.
        let limits = [
            None,
            Some(1 + rng.below(total.max(1))),
            Some(1 + rng.below(total.max(1))),
        ];
        for limit in limits {
            // On one thread a run is one order: the three modes write the same trace,
            // with the count of every task, also of one in its own code.
            let (_, alone) = record(&ws, MODES[0], limit, 1);
            for mode in &MODES[1..] {
                let (_, trace) = record(&ws, *mode, limit, 1);
                assert_eq!(
                    trace, alone,
                    "program {i} with {limit:?} in {mode:?}\n{src}"
                );
            }
            recordings += 3;
            // The counts at each key, and the recording that had them first.
            let mut seen = std::collections::HashMap::new();
            let (key, counts) = counts_at_calls(&alone);
            seen.insert(key, (counts, "one thread".to_string()));
            for round in 0..2 {
                for mode in MODES {
                    let (_, trace) = record(&ws, mode, limit, 8);
                    recordings += 1;
                    let (key, counts) = counts_at_calls(&trace);
                    let what = format!("{mode:?} on 8 threads, round {round}");
                    let first = seen
                        .entry(key)
                        .or_insert_with(|| (counts.clone(), what.clone()));
                    if first.1 != what {
                        compared += counts.len();
                        on_threads += 1;
                    }
                    assert_eq!(
                        counts, first.0,
                        "program {i} with {limit:?}: the counts of {what} and of {}\n{src}\n{trace}",
                        first.1
                    );
                }
            }
        }
    }
    println!(
        "{recordings} recordings; {on_threads} on 8 threads had the lines and the list of \
         another, with {compared} counts of tasks in calls"
    );
    assert!(
        on_threads >= 1000 && compared >= 1000,
        "{on_threads} {compared}"
    );
}

/// A run of `main` of `ws` that does not record: what `rift run` prints and how it ends.
fn plain(ws: &Workspace, mode: Native, max_steps: Option<u64>, tasks: usize) -> Ran {
    let main = vm::find_entry(ws, None).unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let r = vm::run(
        ws,
        main,
        Vec::new(),
        &mut host,
        limits(mode, max_steps, tasks),
    );
    let status = host.exit_status();
    drop(host);
    Ran::new(ws, out, r, status)
}

/// A sender that waits in its second send, a task that works until the step limit of
/// 5,000 steps, and a `main` that waits in a `receive`. `spin` is the function of the
/// task that works: its effects, and what it does before its loop.
fn beside_a_task_in_its_own_code(effects: &str, first: &str) -> String {
    program(&format!(
        "function idle(n: I64) -> I64 {{
  var k = 0
  while k < n {{
    k = k + 1
  }}
  return k
}}

function spin(n: I64) -> I64{effects}
{{
{first}  var i = 0
  var t = 0
  while i < n {{
    t = t + i
    i = i + 1
  }}
  return t
}}

function sender(c: Channel<I64>) -> I64 {{
  send<I64>(c, 1)
  send<I64>(c, 2)
  send<I64>(c, 3)
  return 0
}}

function main() -> Unit
effects {{ io }}
{{
  const c = channel<I64>(1)
  const d = channel<I64>(1)
  const ts = spawn sender(c)
  const tw = spawn spin(100000)
  print(\"start\")
  match receive<I64>(d) {{
    Some(v) => {{ print(text_of_int(v)) }}
    None => {{ print(\"none\") }}
  }}
  print(text_of_int(wait<I64>(ts) + wait<I64>(tw)))
}}
"
    ))
}

#[test]
fn a_call_an_error_and_the_end_of_a_task_before_its_recorded_steps_are_divergences() {
    let recorded = workspace(&[("t.rift", &beside_a_task_in_its_own_code("", ""))]);
    // The task that the recorded run stopped in its loop prints first.
    let prints = beside_a_task_in_its_own_code(
        "\neffects { io }",
        "  print(\"extra from the running task\")\n",
    );
    // It reads a list past its end first.
    let fails = beside_a_task_in_its_own_code("", "  const xs = [1]\n  const boom = xs[5]\n");
    // It returns before its loop.
    let ends = beside_a_task_in_its_own_code("", "  if n > 5 {\n    return 0\n  }\n");
    // It spawns a task before its loop.
    let spawns =
        beside_a_task_in_its_own_code("", "  const more = spawn sender(channel<I64>(1))\n");
    // It makes no call of an effect and counts the same steps, in the loop of another
    // function.
    let elsewhere = beside_a_task_in_its_own_code("", "  const k = idle(n)\n");
    let stopped = "the recorded task counted 4992 steps and then found no steps left";
    let changed = [
        (
            prints,
            format!(
                "replay diverged after 1 step of task 2: {stopped}, but the program called \
                 print(\"extra from the running task\")"
            ),
        ),
        (
            fails,
            format!(
                "replay diverged after 0 steps of task 2: {stopped}, but the program stopped \
                 the task with an error: index 5 is outside the list (length 1)"
            ),
        ),
        (
            ends,
            format!(
                "replay diverged after 0 steps of task 2: {stopped}, but the program ended the \
                 task"
            ),
        ),
        (
            spawns,
            // A task that spawns may hold steps it has not counted: the message gives
            // the most it can have counted.
            format!(
                "replay diverged within the first 4096 steps of task 2: {stopped}, but the \
                 program spawned a task"
            ),
        ),
        (
            elsewhere,
            "replay diverged: the recorded run found no steps left in task 2, in t.spin, and \
             the program is in t.idle, called from t.spin after the same steps"
                .to_string(),
        ),
    ];
    for mode in MODES {
        let (r, trace) = record(&recorded, mode, Some(LIMIT), 1);
        assert_eq!(r.error(), over(LIMIT), "{mode:?}");
        let tasks = [
            ("", "receive", Some("#2")),
            ("1", "send", Some("#1")),
            ("2", "running", None),
        ];
        follows(
            &recorded,
            mode,
            Some(LIMIT),
            &r,
            &trace,
            &tasks,
            "unchanged",
        );
        for (src, message) in &changed {
            let ws = workspace(&[("t.rift", src)]);
            for threads in [1, 2, 8] {
                for max_steps in [Some(LIMIT), Some(LIMIT * 4), None] {
                    let (replayed, _, diverged) = replay(&ws, mode, max_steps, threads, &trace);
                    let what = format!("{mode:?} on {threads} with {max_steps:?}\n{src}");
                    assert!(diverged, "{what}: {replayed:?}");
                    assert_eq!(replayed.error(), message, "{what}");
                    assert_eq!(replayed.out, "start\n", "{what}");
                }
            }
        }
    }
}

/// Tasks nested three deep on one thread: `main` waits for task 1, whose job then runs
/// on the stack of `main`, task 1 waits for task 1.1, and task 1.1 for task 1.1.1. Each
/// works before its spawn, between the spawn and the `wait`, and after the `wait`.
const NESTED: &str = "function c3(n: I64) -> I64 {
  return spin(n)
}

function c2(n: I64) -> I64 {
  const a = spin(3)
  const t = spawn c3(n)
  const b = spin(2)
  const r = wait<I64>(t)
  return a + b + r + spin(4)
}

function c1(n: I64) -> I64 {
  const a = spin(2)
  const t = spawn c2(n)
  const b = spin(3)
  const r = wait<I64>(t)
  return a + b + r + spin(5)
}

function main() -> Unit
effects { io }
{
  const a = spin(2)
  const t = spawn c1(6)
  const b = spin(3)
  print(text_of_int(a + b + wait<I64>(t) + spin(4)))
}
";

/// A feeder that sends and closes, a taker that takes with a `select` that has an
/// `after` arm, sleeps, and receives with a time limit, and a `main` that works,
/// receives, and waits for both.
const MIXED: &str = "function feeder(c: Channel<I64>, n: I64) -> I64 {
  var i = 0
  while i < n {
    send<I64>(c, i)
    i = i + 1
  }
  close<I64>(c)
  return n
}

function taker(c: Channel<I64>, d: Channel<I64>) -> I64
effects { io, clock }
{
  var total = 0
  var open = true
  while open {
    select {
      receive<I64>(c) as got => {
        match got {
          Some(v) => {
            total = total + v
          }
          None => {
            open = false
          }
        }
      }
      after 0 => {
        sleep_ms(0)
      }
    }
  }
  match receive_within<I64>(d, 0) {
    Ok(got) => {
      total = total + 1000
    }
    Err(e) => {
      total = total + 1
    }
  }
  send<I64>(d, total)
  return total
}

function main() -> Unit
effects { io, clock }
{
  const c = channel<I64>(2)
  const d = channel<I64>(1)
  const f = spawn feeder(c, 6)
  const t = spawn taker(c, d)
  const n = spin(5)
  match receive<I64>(d) {
    Some(v) => {
      print(\"got \" + text_of_int(v))
    }
    None => {
      print(\"closed\")
    }
  }
  print(text_of_int(n + wait<I64>(f) + wait<I64>(t)))
}
";

/// The record of the stop of `trace`.
fn stop_of(trace: &str) -> rift::host::Stop {
    let trace = read_trace(trace).unwrap();
    trace
        .stopped
        .expect("the trace says how its run stopped")
        .stop
}

#[test]
fn each_task_of_three_nested_on_one_stack_has_its_own_count_at_every_step_limit() {
    let ws = workspace(&[("t.rift", &program(&format!("{SPIN}{NESTED}")))]);
    let (whole, _, total) = record_reading(&ws, Native::Off, None, 1, None);
    assert!(whole.ended.is_ok(), "{whole:?}");
    assert!((40..400).contains(&total), "{total} steps");
    // Which task each task that waits waits for.
    let awaited = |task: &str| match task {
        "" => "1",
        "1" => "1.1",
        "1.1" => "1.1.1",
        other => panic!("task {other} waits for no task"),
    };
    // The tasks that found no steps left, in the order of the limits.
    let mut found = Vec::new();
    // What the record of the limit before listed, and the steps of the tasks that ended.
    let mut before: Vec<(String, u64)> = Vec::new();
    let mut ended = 0;
    for limit in 1..total {
        let what = format!("a limit of {limit} of {total}");
        let (recorded, trace) = record(&ws, MODES[0], Some(limit), 1);
        assert_eq!(recorded.error(), over(limit), "{what}");
        for mode in MODES {
            // A run that records prints what a run that does not record prints, with
            // the frames of each task that waits after those of the task it waits for.
            assert_eq!(
                plain(&ws, mode, Some(limit), 1),
                recorded,
                "{what}: {mode:?}"
            );
            let (again, same) = record(&ws, mode, Some(limit), 1);
            assert_eq!((&again, &same), (&recorded, &trace), "{what}: {mode:?}");
            for threads in [1, 2, 8] {
                for max_steps in [Some(limit), None] {
                    let (replayed, _, diverged) = replay(&ws, mode, max_steps, threads, &trace);
                    let what = format!("{what}: {mode:?} on {threads} with {max_steps:?}\n{trace}");
                    assert_eq!(replayed, recorded, "{what}");
                    assert!(!diverged, "{what}");
                }
            }
        }
        let stop = stop_of(&trace);
        let by = stop.by.to_string();
        if found.last() != Some(&by) {
            found.push(by.clone());
        }
        let now: Vec<(String, u64)> = (stop.tasks.iter())
            .map(|t| (t.task.to_string(), t.steps))
            .collect();
        for t in &stop.tasks {
            let task = t.task.to_string();
            let waits_for = t.waits_for.as_ref().map(|a| a.to_string());
            match &*t.state {
                // The task that found no steps left is the innermost that started.
                "running" => assert_eq!(task, by, "{what}\n{trace}"),
                "wait" => assert_eq!(
                    waits_for.as_deref(),
                    Some(awaited(&task)),
                    "{what}\n{trace}"
                ),
                // A task between its spawn and the `wait` that runs it.
                "not_started" => assert_eq!(t.steps, 0, "{what}\n{trace}"),
                other => panic!("{what}: task {task} is listed as {other}\n{trace}"),
            }
        }
        // One step more than at the limit before, and the task that found no steps
        // left there counted it: every other task has the count it had, a task that
        // is new has none, and only that task can have ended.
        if limit > 1 {
            let last = stop_of(&record(&ws, MODES[0], Some(limit - 1), 1).1)
                .by
                .to_string();
            for (task, steps) in &now {
                let had = before
                    .iter()
                    .find(|(t, _)| t == task)
                    .map_or(0, |(_, s)| *s);
                let more = u64::from(*task == last);
                assert_eq!(*steps, had + more, "{what}: task `{task}`\n{trace}");
            }
            for (task, steps) in &before {
                if !now.iter().any(|(t, _)| t == task) {
                    assert_eq!(*task, last, "{what}: task `{task}` ended\n{trace}");
                    ended += steps + 1;
                }
            }
        }
        let counted: u64 = now.iter().map(|(_, steps)| steps).sum();
        assert_eq!(counted + ended, limit, "{what}\n{trace}");
        before = now;
    }
    assert_eq!(found, ["", "1", "1.1", "1.1.1", "1.1", "1", ""]);
}

#[test]
fn every_step_limit_of_three_programs_with_tasks_replays_to_its_recording() {
    let programs = [
        ("two senders", two(3, 10, 12)),
        ("nested waits", program(&format!("{SPIN}{NESTED}"))),
        ("select and times", program(&format!("{SPIN}{MIXED}"))),
    ];
    for (name, src) in &programs {
        let ws = workspace(&[("t.rift", src)]);
        for mode in MODES {
            let (whole, _, total) = record_reading(&ws, mode, None, 1, None);
            assert!(whole.ended.is_ok(), "{name}: {mode:?}: {whole:?}");
            assert!(
                (40..3000).contains(&total),
                "{name}: {mode:?}: {total} steps"
            );
            for limit in 1..=total {
                let what = format!("{name}: a limit of {limit} of {total}");
                let (recorded, trace, _) = same_on_one_thread(&ws, mode, Some(limit), &what);
                assert_eq!(
                    plain(&ws, mode, Some(limit), 1),
                    recorded,
                    "{what}: {mode:?}"
                );
                // With a larger limit and with none, on one thread and on two, and at
                // some limits on eight.
                let threads: &[usize] = if limit % 7 == 0 { &[1, 2, 8] } else { &[1, 2] };
                for &threads in threads {
                    for max_steps in [Some(limit * 3), None] {
                        let (replayed, _, diverged) = replay(&ws, mode, max_steps, threads, &trace);
                        let what =
                            format!("{what}: {mode:?} on {threads} with {max_steps:?}\n{trace}");
                        assert_eq!(replayed, recorded, "{what}");
                        assert!(!diverged, "{what}");
                    }
                }
            }
        }
    }
}

/// `src`, a generated program, with one statement of one task changed: a `print` added
/// before a statement, a `send` removed, or the bound of a loop one more or one less.
/// `None` when the program has no statement for the change that was drawn.
fn changed(rng: &mut Rng, src: &str) -> Option<(String, &'static str)> {
    let mut lines: Vec<String> = src.lines().map(str::to_string).collect();
    // A statement of a function's body starts at two spaces; so does the brace that
    // ends one.
    let statement =
        |l: &String| l.starts_with("  ") && !l.starts_with("   ") && !l.starts_with("  }");
    let pick = |rng: &mut Rng, is: &dyn Fn(&String) -> bool| {
        let at: Vec<usize> = (0..lines.len()).filter(|&i| is(&lines[i])).collect();
        (!at.is_empty()).then(|| at[rng.below(at.len() as u64) as usize])
    };
    let kind = match rng.below(3) {
        0 => {
            let at = pick(rng, &|l| statement(l) && !l.starts_with("  var acc"))?;
            lines.insert(at, "  print(\"changed\")".to_string());
            "a print added"
        }
        1 => {
            let at = pick(rng, &|l| l.starts_with("  send<I64>("))?;
            lines.remove(at);
            "a send removed"
        }
        _ => {
            let at = pick(rng, &|l| l.starts_with("  while i"))?;
            let line = &lines[at];
            let (head, bound) = line.trim_end_matches(" {").rsplit_once(' ')?;
            let bound: u64 = bound.parse().ok()?;
            let new = match bound == 0 || rng.below(2) == 0 {
                true => bound + 1,
                false => bound - 1,
            };
            lines[at] = format!("{head} {new} {{");
            "a loop bound changed"
        }
    };
    Some((lines.join("\n") + "\n", kind))
}

/// `trace` without the lines and columns of the frames of its recorded error, which
/// move with any change of the text.
fn without_places(trace: &str) -> String {
    use rift::json::Json;
    let mut trace = read_trace(trace).unwrap();
    if let Some(stopped) = &mut trace.stopped
        && let Json::Array(frames) = &mut stopped.frames
    {
        for frame in frames {
            if let Json::Object(fields) = frame {
                fields.retain(|(name, _)| name != "line" && name != "column");
            }
        }
    }
    write_trace(&trace)
}

/// The seed of the changed programs (plan 113).
const SEED_OF_CHANGES: u64 = 0x1130_C4A9_6ED5_0002;

#[test]
fn a_replay_of_a_changed_program_diverges_unless_the_change_comes_after_the_recorded_stop() {
    // Whether a change comes before the place where the recorded run stopped is read
    // from a second recording: the changed program recorded on one thread with the same
    // limit writes the same trace, with the same record of the stop, when no task came
    // to the changed statement, or when the statement does what it did before (a loop
    // with a bound of one more that a task was still in). Then the replay must end with
    // the recorded error. Any other change must be a divergence, on any number of
    // threads: a replay never ends with the recorded error after a change that the
    // recorded run would have shown.
    //
    // The two traces are compared without the lines and columns of the frames of the
    // error. So one change is not looked at: a loop bound that leaves the task that
    // found no steps left with the same count in another loop of the same function. A
    // replay does not find that change either (`Host::recorded_stop`).
    let mut rng = Rng(SEED_OF_CHANGES);
    let (mut recordings, mut diverged_runs, mut same_runs) = (0, 0, 0);
    // The loop bounds whose change moved only the place of the stop.
    let mut only_the_place = 0;
    let mut kinds = std::collections::BTreeMap::new();
    let mut said = BTreeSet::new();
    while recordings < 200 {
        let src = generated(&mut rng);
        let ws = workspace(&[("t.rift", &src)]);
        let mode = MODES[recordings % 3];
        let (_, _, total) = record_reading(&ws, mode, None, 1, None);
        let limit = 1 + rng.below(total.max(1));
        let (recorded, trace) = record(&ws, mode, Some(limit), 1);
        let Some((other, kind)) = changed(&mut rng, &src) else {
            continue;
        };
        if recorded.error() != over(limit) {
            continue;
        }
        recordings += 1;
        let other_ws = workspace(&[("t.rift", &other)]);
        let (_, other_trace) = record(&other_ws, mode, Some(limit), 1);
        let same = without_places(&other_trace) == without_places(&trace);
        // A changed bound moves no line of the text.
        only_the_place +=
            usize::from(same && kind == "a loop bound changed" && other_trace != trace);
        *kinds.entry((kind, same)).or_insert(0) += 1;
        for threads in [1, 2, 8] {
            for max_steps in [Some(limit), None] {
                let (replayed, _, diverged) = replay(&other_ws, mode, max_steps, threads, &trace);
                let what = format!(
                    "recording {recordings}, {kind}, {mode:?} with a limit of {limit}, replayed \
                     on {threads} with {max_steps:?}: {replayed:?}\n{src}\n{other}\n{trace}\n\
                     {other_trace}"
                );
                match same {
                    true => {
                        assert!(!diverged, "{what}");
                        assert_eq!(replayed, recorded, "{what}");
                        same_runs += 1;
                    }
                    false => {
                        assert!(diverged, "{what}");
                        assert!(replayed.error().starts_with("replay diverged"), "{what}");
                        // The words of the message up to the first number or name.
                        let words: String = (replayed.error().chars())
                            .take_while(|c| !c.is_ascii_digit() && *c != ':' || *c == ' ')
                            .collect();
                        said.insert(words.trim().to_string());
                        diverged_runs += 1;
                    }
                }
            }
        }
    }
    println!("{diverged_runs} replays diverged, {same_runs} ended with the recorded error");
    println!("{only_the_place} changed loop bounds moved only the place of the stop");
    println!("the changes, and whether the second recording was the same: {kinds:?}");
    println!("the divergences began with: {said:#?}");
    assert!(
        diverged_runs >= 300 && same_runs >= 150,
        "{diverged_runs} {same_runs}"
    );
    // Each kind of change came before the stop in some recordings and after it in others.
    assert_eq!(kinds.len(), 6, "{kinds:?}");
}

#[test]
fn a_replay_that_goes_over_its_own_step_limit_ends_with_its_own_error() {
    // `vm::end_run` asks the host for the recorded error only when the run did not go
    // over its step limit. A replay with a smaller limit than its recording, in which
    // the tasks run in another order, can go over its limit in a task that ended in the
    // recorded run while every listed task has counted its steps: the host then has
    // the recorded error to give, and the replay must still end with its own. Here the
    // host gives one whatever the replay came to.
    let ws = workspace(&[("t.rift", &beside_a_worker(&[TAKER], "taker(c)", "io"))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        let (recorded, trace) = record(&ws, mode, Some(LIMIT), 1);
        assert_eq!(recorded.error(), over(LIMIT), "{mode:?}");
        for (max_steps, said) in [(Some(300), over(300)), (None, "forced".to_string())] {
            for tasks in [1, 2, 8] {
                let mut out = Vec::new();
                let mut host = Counting {
                    replay: ReplayHost::new(&mut out, read_trace(&trace).unwrap()),
                    waited: Waited::default(),
                    forced: Some("forced"),
                };
                let r = vm::run(
                    &ws,
                    main,
                    Vec::new(),
                    &mut host,
                    limits(mode, max_steps, tasks),
                );
                drop(host);
                let error = r.expect_err("the run stops").message;
                assert!(
                    error.starts_with(&said),
                    "{mode:?} on {tasks} with {max_steps:?}: {error}"
                );
            }
        }
    }
}

/// A task that gives up its thread with `sleep_ms` of 0 and of less in a loop and then
/// sends, a task that works, and a `main` that waits to receive, so that the three are
/// on stack runs and a `sleep_ms` of 0 lets the others run.
const NAPS: &str = "function napper(c: Channel<I64>, n: I64) -> I64
effects { clock }
{
  var i = 0
  while i < n {
    sleep_ms(0)
    sleep_ms(0 - 3)
    i = i + 1
  }
  send<I64>(c, n)
  return n
}

function main() -> Unit
effects { io, clock }
{
  const c = channel<I64>(1)
  const t = spawn napper(c, 6)
  const w = spawn spin(40)
  match receive<I64>(c) {
    Some(v) => {
      print(text_of_int(v))
    }
    None => {
      print(\"closed\")
    }
  }
  print(text_of_int(wait<I64>(t) + wait<I64>(w)))
}
";

#[test]
fn a_sleep_of_no_time_is_a_line_of_its_task_and_never_where_a_stop_lists_the_task() {
    // `sleep_ms` of 0 or less gives up the thread once and then writes its line, also
    // when the run stopped meanwhile: the task goes on to its next step, call, or wait,
    // and a stop lists it there, not in the sleep. A replay matches the line and holds
    // the task to the same count.
    let ws = workspace(&[("t.rift", &program(&format!("{SPIN}{NAPS}")))]);
    for mode in MODES {
        let (whole, trace, total) = record_reading(&ws, mode, None, 1, None);
        assert!(whole.ended.is_ok(), "{mode:?}: {whole:?}");
        assert_eq!(
            trace.matches("\"effect\":\"sleep_ms\"").count(),
            12,
            "{trace}"
        );
        // The recordings in which the stop came while the task had given up its thread
        // in a sleep, or right after one: it is listed in its own code.
        let mut in_code = 0;
        for limit in 1..total {
            let what = format!("a limit of {limit} of {total}");
            let (recorded, trace, _) = same_on_one_thread(&ws, mode, Some(limit), &what);
            let napper = listed(&trace).into_iter().find(|t| t.0 == "1");
            if let Some((_, state, _)) = &napper {
                assert_ne!(state, "sleep_ms", "{what}: {mode:?}\n{trace}");
                in_code += usize::from(state == "running" && trace.contains("sleep_ms"));
            }
            for threads in [2, 8] {
                for max_steps in [Some(limit), None] {
                    let (replayed, _, diverged) = replay(&ws, mode, max_steps, threads, &trace);
                    let what = format!("{what}: {mode:?} on {threads} with {max_steps:?}\n{trace}");
                    assert_eq!(replayed, recorded, "{what}");
                    assert!(!diverged, "{what}");
                }
            }
        }
        assert!(
            in_code > 0,
            "{mode:?}: no recording stopped the task between its sleeps"
        );
    }
}

/// `trace` with `by` as the task whose error its record of the stop says stopped the
/// run.
fn stopped_by(trace: &str, by: &str) -> String {
    let mut trace = read_trace(trace).unwrap();
    let stopped = trace
        .stopped
        .as_mut()
        .expect("the trace says how its run stopped");
    stopped.stop.by = TaskId::parse(by).unwrap();
    write_trace(&trace)
}

/// A change of what a record of a stop lists for a task (`relisted`).
type Change<'a> = &'a dyn Fn(&mut TaskStop);

#[test]
fn a_divergence_says_what_the_record_lists_the_task_with_for_every_state() {
    // The recording lists task 2 in its own code at the step limit after 4,992 steps.
    // The record is then written again with each state a task can be listed in, and a
    // program in which the task prints after one step is replayed against it: the
    // message says what that record has for the task.
    let recorded = workspace(&[("t.rift", &beside_a_task_in_its_own_code("", ""))]);
    let prints = beside_a_task_in_its_own_code(
        "\neffects { io }",
        "  print(\"extra from the running task\")\n",
    );
    let prints = workspace(&[("t.rift", &prints)]);
    let none = |_: &mut TaskStop| {};
    let states: [(&str, Change<'_>, &str); 13] = [
        ("running at the limit", &none, "found no steps left"),
        (
            "running at a step",
            &|t| t.at = Some("step".into()),
            "asked for one more when the run stopped",
        ),
        (
            "running at a call",
            &|t| t.at = Some("call".into()),
            "came to a call when the run stopped",
        ),
        (
            "running at an error",
            &|t| t.at = Some("error".into()),
            "stopped with its own error",
        ),
        (
            "error",
            &|t| t.state = "error".into(),
            "stopped with its own error",
        ),
        (
            "wait for a task",
            &|t| {
                t.state = "wait".into();
                t.waits_for = TaskId::parse("1");
            },
            "waited for task 1",
        ),
        ("wait", &|t| t.state = "wait".into(), "waited for a task"),
        (
            "send",
            &|t| {
                t.state = "send".into();
                t.channel = Some("#1".into());
            },
            "waited in send on channel #1",
        ),
        (
            "receive",
            &|t| {
                t.state = "receive".into();
                t.channel = Some("#2".into());
            },
            "waited in receive on channel #2",
        ),
        (
            "receive_within",
            &|t| {
                t.state = "receive_within".into();
                t.channel = Some("#2".into());
            },
            "waited in receive_within on channel #2",
        ),
        ("select", &|t| t.state = "select".into(), "waited in select"),
        (
            "sleep_ms",
            &|t| t.state = "sleep_ms".into(),
            "waited in sleep_ms",
        ),
        (
            "read_line",
            &|t| t.state = "read_line".into(),
            "waited in read_line",
        ),
    ];
    for mode in MODES {
        let (r, trace) = record(&recorded, mode, Some(LIMIT), 1);
        assert_eq!(r.error(), over(LIMIT), "{mode:?}");
        // On one thread the record says where it found each task in its own code: the
        // one task there is the one that asked for a step and got none.
        let stop = stop_of(&trace);
        let at: Vec<_> = stop.tasks.iter().map(|t| t.at.as_deref()).collect();
        assert_eq!(at, [None, None, Some("step")], "{trace}");
        for (state, change, then) in &states {
            // But for the first state, another task is the one that found no steps
            // left: that task is listed with what the record has.
            let other = match *state {
                "running at the limit" => trace.clone(),
                _ => stopped_by(&relisted(&trace, "2", change), "1"),
            };
            for threads in [1, 8] {
                let (replayed, _, diverged) = replay(&prints, mode, Some(LIMIT), threads, &other);
                let what = format!("{state}: {mode:?} on {threads}\n{other}");
                assert!(diverged, "{what}: {replayed:?}");
                assert_eq!(
                    replayed.error(),
                    early(
                        "task 2",
                        "1 step",
                        "4992 steps",
                        then,
                        "called print(\"extra from the running task\")"
                    ),
                    "{what}"
                );
            }
        }
        // A task that had not started has counted no step: it has no place that a
        // call could come before. It waits at its first step, and the replay then
        // misses the steps that the recorded run counted.
        let not_started = relisted(&trace, "2", |t| {
            t.state = "not_started".into();
            t.steps = 0;
            t.at = None;
        });
        let not_started = stopped_by(&not_started, "1");
        let (replayed, _, diverged) = replay(&prints, mode, Some(LIMIT), 1, &not_started);
        assert!(diverged, "{mode:?}: {replayed:?}");
        assert_eq!(
            replayed.error(),
            "replay diverged: the program counted 8 steps to the place where the recorded run \
             stopped, and the recorded run counted 5000 steps",
            "{mode:?}"
        );
    }
}

#[test]
fn a_task_that_the_stop_found_at_a_request_for_a_step_must_ask_for_it_in_a_replay() {
    // A task in its own code that is not the one that found no steps left: on more
    // threads the stop of the run finds such a task at its next request for steps, at
    // a call, or at an error of its own, and the record says which (`at`). Here the
    // record of a run on one thread is written again so that task 2 is such a task, at
    // a request for a step after 4,992 steps. A program in which the task returns
    // after some passes of its loop is replayed against it: the end of the task is a
    // divergence also right after its last counted step, where the recorded task
    // asked for one more.
    let recorded = workspace(&[("t.rift", &beside_a_task_in_its_own_code("", ""))]);
    for mode in MODES {
        let (r, trace) = record(&recorded, mode, Some(LIMIT), 1);
        assert_eq!(r.error(), over(LIMIT), "{mode:?}");
        let asked = stopped_by(&trace, "1");
        assert_eq!(stop_of(&asked).tasks[2].at.as_deref(), Some("step"));
        // How many steps the task had counted when it ended, by the divergence.
        let mut ended_after = BTreeSet::new();
        for passes in 4985..4996 {
            let ends = beside_a_task_in_its_own_code(
                "",
                &format!(
                    "  var k = 0\n  while k < {passes} {{\n    k = k + 1\n  }}\n  if n > 5 {{\n    return k\n  }}\n"
                ),
            );
            let ws = workspace(&[("t.rift", &ends)]);
            for threads in [1, 8] {
                let (replayed, _, diverged) = replay(&ws, mode, Some(LIMIT), threads, &asked);
                let what = format!("{passes} passes: {mode:?} on {threads}: {replayed:?}");
                assert!(diverged, "{what}");
                let said = replayed.error();
                if let Some(rest) = said.strip_prefix("replay diverged after ") {
                    let steps: u64 = rest.split(' ').next().unwrap().parse().unwrap();
                    assert!(
                        said.ends_with(
                            "of task 2: the recorded task counted 4992 steps and then asked \
                             for one more when the run stopped, but the program ended the task"
                        ),
                        "{what}"
                    );
                    ended_after.insert(steps);
                }
            }
        }
        // The task ended before its recorded steps, and right after the last of them.
        assert!(
            ended_after.contains(&4991) && ended_after.contains(&4992),
            "{ended_after:?}"
        );
        assert!(!ended_after.contains(&4993), "{mode:?}: {ended_after:?}");
    }
}

/// Four tasks that loop, three that read the clock in a loop, and a `main` that waits.
/// Seven tasks that work past any step limit of the test. None starts its work before
/// all of them run, so the stop finds each in its own code however late the threads of
/// the pool start.
const BUSY: &str = "function begin(ready: Channel<I64>, go: Channel<I64>) -> Unit {
  send<I64>(ready, 1)
  const _ = receive<I64>(go)
}

function spins(ready: Channel<I64>, go: Channel<I64>) -> I64 {
  begin(ready, go)
  return spin(100000000)
}

function clocks(ready: Channel<I64>, go: Channel<I64>) -> I64
effects { clock }
{
  begin(ready, go)
  var i = 0
  var t = 0
  while i < 100000000 {
    t = now_ms()
    i = i + 1
  }
  return i
}

function main() -> Unit
effects { io, clock }
{
  const ready = channel<I64>(7)
  const go = channel<I64>(1)
  const a = spawn spins(ready, go)
  const b = spawn spins(ready, go)
  const c = spawn spins(ready, go)
  const d = spawn spins(ready, go)
  const e = spawn clocks(ready, go)
  const f = spawn clocks(ready, go)
  const g = spawn clocks(ready, go)
  var started = 0
  while started < 7 {
    const _ = receive<I64>(ready)
    started = started + 1
  }
  close<I64>(go)
  print(text_of_int(wait<I64>(a) + wait<I64>(b) + wait<I64>(c) + wait<I64>(d)))
  print(text_of_int(wait<I64>(e) + wait<I64>(f) + wait<I64>(g)))
}
";

#[test]
fn the_record_says_where_the_stop_found_a_task_in_its_own_code() {
    // On eight threads the step limit stops seven tasks in their own code. A run is
    // over its limit when every task that holds steps asks for more, so each of them is
    // at a request for a step, the tasks that read the clock too. Each recording
    // replays to its error on one thread and on eight.
    let ws = workspace(&[("t.rift", &program(&format!("{SPIN}{BUSY}")))]);
    for mode in MODES {
        let mut found = BTreeSet::new();
        for round in 0..10 {
            let limit = 20_000 + 1_000 * round;
            let (recorded, trace) = record(&ws, mode, Some(limit), 8);
            assert!(
                recorded.error().starts_with(&over(limit)),
                "{mode:?}: {recorded:?}"
            );
            let stop = stop_of(&trace);
            for t in &stop.tasks {
                // Every task in its own code has a place, and no other task has one.
                assert_eq!(t.at.is_some(), t.state == "running", "{trace}");
                if t.task != stop.by {
                    found.extend(t.at.clone());
                }
            }
            for threads in [1, 8] {
                let (replayed, _, diverged) = replay(&ws, mode, Some(limit), threads, &trace);
                let what = format!("{mode:?}, round {round}, replayed on {threads}");
                assert!(
                    !diverged,
                    "{what}: {replayed:?}\n{}",
                    trace.lines().last().unwrap()
                );
                assert_eq!(replayed, recorded, "{what}");
            }
        }
        assert_eq!(Vec::from_iter(found), ["step"], "{mode:?}");
    }
    // A task whose `receive` got its value as the run stopped goes on, on one thread
    // too: it holds no steps after its wait, so the stop finds it at a request for a
    // step, as it finds the task that used the steps up. (A task is found at a call
    // only by a stop that comes while it holds steps, which the step limit is not.)
    let woken = "function taker(c: Channel<I64>) -> I64
effects { io }
{
  match receive<I64>(c) {
    Some(v) => {
      print(\"got\")
    }
    None => {
      print(\"none\")
    }
  }
  return 1
}

function giver(c: Channel<I64>) -> I64 {
  send<I64>(c, 1)
  return spin(1000000)
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  const d = channel<I64>(1)
  const t = spawn taker(c)
  const g = spawn giver(c)
  match receive<I64>(d) {
    Some(v) => {
      print(\"main\")
    }
    None => {
      print(\"closed\")
    }
  }
  print(text_of_int(wait<I64>(t) + wait<I64>(g)))
}
";
    let ws = workspace(&[("t.rift", &program(&format!("{SPIN}{woken}")))]);
    for mode in MODES {
        let (recorded, trace, _) = same_on_one_thread(&ws, mode, Some(LIMIT), "woken");
        let stop = stop_of(&trace);
        let at: Vec<_> = stop.tasks.iter().map(|t| t.at.as_deref()).collect();
        assert_eq!(at, [None, Some("step"), Some("step")], "{trace}");
        assert_eq!(stop.by.to_string(), "2", "{trace}");
        let tasks = [
            ("", "receive", Some("#2")),
            ("1", "running", None),
            ("2", "running", None),
        ];
        follows(&ws, mode, Some(LIMIT), &recorded, &trace, &tasks, "woken");
        // In a program in which the task ends there and asks for no step, the end is a
        // divergence.
        let ends = woken.replace("      print(\"got\")\n", "      return 2\n");
        let ends = workspace(&[("t.rift", &program(&format!("{SPIN}{ends}")))]);
        for threads in [1, 8] {
            let (replayed, _, diverged) = replay(&ends, mode, Some(LIMIT), threads, &trace);
            assert!(diverged, "{mode:?} on {threads}: {replayed:?}");
            assert_eq!(
                replayed.error(),
                "replay diverged after 1 step of task 1: the recorded task counted 1 step and \
                 then asked for one more when the run stopped, but the program ended the task",
                "{mode:?} on {threads}"
            );
        }
    }
    // A task whose `send` fails on a closed channel as the run stops is at an error of
    // its own (`CLOSED_UNDER_A_SEND`: the sender that the close woke).
    let src = program(&format!("{SPIN}{SENDER}{CLOSED_UNDER_A_SEND}"));
    let ws = workspace(&[("t.rift", &src)]);
    for mode in MODES {
        let (_, trace) = record(&ws, mode, Some(LIMIT), 1);
        let stop = stop_of(&trace);
        let at: Vec<_> = stop.tasks.iter().map(|t| t.at.as_deref()).collect();
        assert_eq!(at, [None, Some("error"), Some("step")], "{trace}");
    }
}

/// A task that reads a list past its end after some work, and tasks that wait for it:
/// the error comes inside a `wait` that runs the job, two deep.
const FAILS_IN_A_WAIT: &str = "function bad(n: I64) -> I64 {
  const k = spin(n)
  const xs = [1, 2, 3]
  return xs[k + 7]
}

function middle(n: I64) -> I64 {
  const a = spin(2)
  const t = spawn bad(n)
  const b = spin(3)
  return a + b + wait<I64>(t) + spin(4)
}

function main() -> Unit
effects { io }
{
  const a = spin(2)
  const t = spawn middle(3)
  const u = spawn spin(6)
  print(text_of_int(a + wait<I64>(u)))
  print(text_of_int(wait<I64>(t) + spin(4)))
}
";

#[test]
fn a_run_that_does_not_record_takes_steps_and_stops_as_the_bytecode_does_at_every_limit() {
    // A run that neither records nor replays runs a job of a `wait` in the frames of
    // the interpreter that waits and hands it its steps, as before a run could count
    // each task's own. Three programs with tasks, one with a job that fails inside a
    // `wait`: at every step limit on one thread the typed interpreter and machine code
    // print, stop, and count as the bytecode interpreter does.
    let programs = [
        (
            "a job that fails in a wait",
            program(&format!("{SPIN}{FAILS_IN_A_WAIT}")),
        ),
        ("nested waits", program(&format!("{SPIN}{NESTED}"))),
        ("two senders", two(3, 10, 12)),
    ];
    for (name, src) in &programs {
        let ws = workspace(&[("t.rift", src)]);
        let main = vm::find_entry(&ws, None).unwrap();
        let run = |mode: Native, max_steps: Option<u64>| {
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, false);
            let (r, stats) =
                vm::run_with_stats(&ws, main, Vec::new(), &mut host, limits(mode, max_steps, 1));
            let status = host.exit_status();
            drop(host);
            (Ran::new(&ws, out, r, status), stats.steps)
        };
        let (whole, total) = run(Native::Off, None);
        assert!(
            (20..3000).contains(&total),
            "{name}: {total} steps: {whole:?}"
        );
        if name.starts_with("a job") {
            assert!(whole.error().contains("outside the list"), "{whole:?}");
        }
        for limit in 1..=total + 1 {
            let off = run(Native::Off, Some(limit));
            for mode in [Native::Tir, Native::Typed] {
                assert_eq!(
                    run(mode, Some(limit)),
                    off,
                    "{name}: {mode:?} at {limit} of {total}"
                );
            }
        }
    }
}

#[test]
fn a_stopped_line_without_the_steps_or_the_place_of_a_task_is_refused() {
    // A version of this work wrote `stopped` lines without each task's `steps`, and
    // then without `at` for a task in its own code. A replay of such a line could not
    // hold the task to its place, so the line is refused, with the line and the field.
    // Only the task that found no steps left may be listed without `at`.
    let ws = workspace(&[("t.rift", &beside_a_task_in_its_own_code("", ""))]);
    let (r, trace) = record(&ws, Native::Typed, Some(LIMIT), 1);
    assert_eq!(r.error(), over(LIMIT));
    let without = |field: &str| {
        let line = trace.lines().last().unwrap();
        let at = line
            .rfind(&format!(",\"{field}\":"))
            .expect("the last task has the field");
        let end = at + 1 + line[at + 1..].find([',', '}']).unwrap();
        format!(
            "{}{}{}\n",
            &trace[..trace.len() - line.len() - 1],
            &line[..at],
            &line[end..]
        )
    };
    let lines = trace.lines().count();
    assert_eq!(
        read_trace(&without("steps")).unwrap_err(),
        format!("trace line {lines}: the `stopped` line has no `steps` for the task \"2\"")
    );
    // The task that found no steps left: listed without `at`, the line is read.
    let by_without = without("at");
    assert!(read_trace(&by_without).is_ok(), "{by_without}");
    // Any other task in its own code must have it.
    let other = stopped_by(&trace, "1");
    let line = other.lines().last().unwrap();
    let cut = line.replace(",\"at\":\"step\"", "");
    assert_ne!(cut, line);
    let other = other.replace(line, &cut);
    let refused = format!("trace line {lines}: the `stopped` line has no `at` for the task \"2\"");
    assert_eq!(read_trace(&other).unwrap_err(), refused);
    let bad = stopped_by(&trace, "1").replace("\"at\":\"step\"", "\"at\":\"soon\"");
    assert_eq!(
        read_trace(&bad).unwrap_err(),
        format!("trace line {lines}: the `stopped` line has a bad `at`")
    );
    // `rift run --replay` says so and exits with 2, as for any trace it cannot read.
    let dir = TestDir::with_files(
        "stopped-line-refused",
        &[
            ("t.rift", &beside_a_task_in_its_own_code("", "")),
            ("old.trace", &other),
        ],
    );
    let args = ["run", "--replay"].map(std::ffi::OsStr::new);
    let mut args = args.to_vec();
    let (old, file) = (dir.join("old.trace"), dir.join("t.rift"));
    args.extend([old.as_os_str(), file.as_os_str()]);
    let ran = rift("typed", &args);
    let said = String::from_utf8_lossy(&ran.stderr).into_owned();
    assert_eq!(ran.status.code(), Some(2), "{said}");
    assert!(said.contains(&refused), "{said}");
}

//! How much memory a cycle of counted values keeps in one run that goes on (plan 108,
//! extended with the handle-scoped cycle collector in `crate::cycle::Cycles`).
//!
//! Plain Rift values are acyclic; cycles can only arise through handles (`Channel`, `Task`).
//! `Cycles` reclaims unreachable cycles both mid-run (keeping memory bounded by the
//! amortized collection threshold rather than growing linearly with rounds) and at run end
//! (leaving zero leaked allocations).
//!
//! Each program here makes one of them and gives it up, `ROUNDS` times in one run, and
//! prints a line after each `EVERY` rounds. The host of the run reads, at each line, the
//! allocations of the process that are not freed and their bytes
//! (`common/counting.rs`). Next to each program is its control: the same loop without
//! the cycle. A function value that captures the channel it is in is the first cycle
//! without a type that names itself. A request and reply service written as the guide's
//! `Ask` example is measured the same way.
//!
//! No program holds more than `BATCH + 2` tasks at one time, and the tasks of a round
//! end: none waits in its cycle. `cargo test --release --test cycle_memory -- --nocapture`
//! prints the table.

mod common;
#[path = "common/counting.rs"]
mod counting;

use std::sync::{Mutex, MutexGuard, PoisonError};

use common::modes::{program, workspace};
use counting::{all_live, all_live_bytes};
use rift::host::{Host, LiveHost, ReplayHost, Trace, read_trace, write_trace};
use rift::store::Workspace;
use rift::tasks::TaskId;
use rift::value::Value;
use rift::vm::{self, Limits, Native};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

/// How many times a program makes its values and gives them up.
const ROUNDS: i64 = 10_000;
/// A program prints a line after each `EVERY` rounds.
const EVERY: i64 = 1_000;
/// How many tasks whose call has not started the third program holds at most: after
/// each `BATCH` rounds its entry waits until they ran.
const BATCH: i64 = 500;

static SERIAL: Mutex<()> = Mutex::new(());

/// Holds the other tests of this file back: each reads the counts of the whole process.
fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The allocations of the process that are not freed, and their bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Kept {
    allocations: i64,
    bytes: i64,
}

impl Kept {
    fn now() -> Kept {
        Kept {
            allocations: all_live(),
            bytes: all_live_bytes(),
        }
    }

    fn since(self, before: Kept) -> Kept {
        Kept {
            allocations: self.allocations - before.allocations,
            bytes: self.bytes - before.bytes,
        }
    }
}

/// A host whose only effect is `print`: it reads the counts at each line and keeps them
/// with the first byte of the line. It allocates nothing while the program runs.
struct Sampler {
    lines: Vec<(u8, Kept)>,
}

impl Host for Sampler {
    fn effect(&mut self, _task: &TaskId, name: &str, args: &[Value]) -> Result<Value, String> {
        assert_eq!(name, "print", "the programs of this file only print");
        assert!(
            self.lines.len() < self.lines.capacity(),
            "more lines than planned"
        );
        let first = args[0].as_text().as_bytes()[0];
        self.lines.push((first, Kept::now()));
        Ok(Value::Unit)
    }
}

/// What one run of a program kept.
struct Measured {
    /// At the line `mark` after each `EVERY` rounds, from the line after the first
    /// `EVERY` rounds: what the run kept since that line.
    marks: Vec<Kept>,
    /// At each line `full` (the third program, before its entry waits for the tasks of a
    /// batch): what the run kept since the line `mark` before it.
    full: Vec<Kept>,
    /// After the run returned: what it left, since before it started.
    after: Kept,
}

impl Measured {
    /// What each round kept, from the first line to the last: the allocations, and the
    /// bytes, when every round kept the same.
    fn per_round(&self) -> (f64, f64) {
        let last = self.marks.last().unwrap();
        let rounds = (ROUNDS - EVERY) as f64;
        (last.allocations as f64 / rounds, last.bytes as f64 / rounds)
    }
}

/// Runs `main` of `src` in `mode` on `tasks` threads, twice: the first run fills what the
/// workspace keeps of a program (its code), and the second is measured.
fn measure(src: &str, mode: Native, tasks: usize) -> Measured {
    let ws = workspace(&[("t.rift", &program(src))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let limits = Limits {
        max_steps: None,
        native: mode,
        tasks,
    };
    let run = || {
        let mut host = Sampler {
            lines: Vec::with_capacity(64),
        };
        let before = Kept::now();
        let result = vm::run(&ws, main, Vec::new(), &mut host, limits);
        assert!(result.is_ok(), "{mode:?} on {tasks}: {result:?}");
        let lines = std::mem::take(&mut host.lines);
        drop(host);
        (lines, before)
    };
    run();
    // Retry up to 3 times if a sibling `libtest` thread spawned while waiting on `SERIAL`
    // added transient process-wide allocations during the measured run (same as
    // `left_by_a_stop`). A real leak reproduces on every attempt and still fails `after == NOTHING`.
    let mut measured = None;
    for _ in 0..3 {
        let (lines, before) = run();
        let after = Kept::now();
        let marks: Vec<Kept> = (lines.iter())
            .filter(|(c, _)| *c == b'm')
            .map(|(_, k)| *k)
            .collect();
        assert_eq!(
            marks.len() as i64,
            ROUNDS / EVERY,
            "one line for each {EVERY} rounds"
        );
        let mut full = Vec::new();
        for pair in lines.windows(2) {
            if pair[1].0 == b'f' {
                full.push(pair[1].1.since(pair[0].1));
            }
        }
        drop(lines);
        let m = Measured {
            marks: marks.iter().map(|k| k.since(marks[0])).collect(),
            full,
            // The vector of lines was allocated after `before` and is freed by now.
            after: after.since(before),
        };
        let clean = m.after == NOTHING;
        measured = Some(m);
        if clean {
            break;
        }
    }
    measured.unwrap()
}

/// The entry of every program but the third: `one` each round, a line each `EVERY`.
fn looped(setup: &str, round: &str, end: &str) -> String {
    format!(
        "function main() -> Unit
effects {{ io }}
{{
{setup}  var round = 0
  while round < {ROUNDS} {{
{round}    round = round + 1
    if round % {EVERY} == 0 {{
      print(\"mark\")
    }}
  }}
{end}}}
"
    )
}

/// A message that holds the channel it is in.
fn message(cycle: bool) -> String {
    let (back, other, held) = match cycle {
        true => ("Channel<Msg>", "", "c"),
        false => ("Channel<I64>", "  const other = channel<I64>(1)\n", "other"),
    };
    format!(
        "type Msg = record {{
  n: I64
  back: {back}
}}

function one(n: I64) -> Unit {{
  const c = channel<Msg>(1)
{other}  send<Msg>(c, Msg {{ n: n, back: {held} }})
}}

{}",
        looped("", "    one(round)\n", "")
    )
}

/// A function value that captures the channel it is in: the same cycle with no type
/// that names itself. The control captures another channel.
fn captured(cycle: bool) -> String {
    let (other, held) = match cycle {
        true => ("", "c"),
        false => ("  const other = channel<fn() -> I64>(1)\n", "other"),
    };
    format!(
        "function one(n: I64) -> Unit {{
  const c = channel<fn() -> I64>(1)
{other}  send<fn() -> I64>(c, fn() -> I64 {{
    close<fn() -> I64>({held})
    return n
  }})
}}

{}",
        looped("", "    one(round)\n", "")
    )
}

/// A task whose result holds the task: the task gets its own handle through a channel.
/// The control gets it too and lets it go.
fn result(cycle: bool) -> String {
    let kept = match cycle {
        true => "Me { me: Some(t) }",
        false => "Me { me: None }",
    };
    format!(
        "type Me = record {{
  me: Option<Task<Me>>
}}

function hold(c: Channel<Task<Me>>) -> Me {{
  return match receive<Task<Me>>(c) {{
    Some(t) => {kept}
    None => Me {{ me: None }}
  }}
}}

function one() -> Bool {{
  const c = channel<Task<Me>>(1)
  const t = spawn hold(c)
  send<Task<Me>>(c, t)
  const r = wait<Me>(t)
  return match r.me {{
    Some(same) => true
    None => false
  }}
}}

{}",
        looped(
            "  var held = 0\n",
            "    if one() {\n      held = held + 1\n    }\n",
            ""
        )
    )
}

/// A channel that holds a task whose call has not started and takes that channel. In a
/// run that goes on the call starts: on one thread when the entry waits, which it does
/// after each `BATCH` rounds. The control does not put the task in the channel.
fn unstarted(cycle: bool) -> String {
    let send = match cycle {
        true => "  send<Task<I64>>(c, t)\n",
        false => "",
    };
    format!(
        "function f(c: Channel<Task<I64>>) -> I64 {{
  return 1
}}

function ping(d: Channel<I64>) -> I64 {{
  send<I64>(d, 1)
  return 1
}}

function one() -> Unit {{
  const c = channel<Task<I64>>(1)
  const t = spawn f(c)
{send}}}

function main() -> Unit
effects {{ io }}
{{
  var round = 0
  var seen = 0
  while round < {ROUNDS} {{
    one()
    round = round + 1
    if round % {BATCH} == 0 {{
      if round % {EVERY} == 0 {{
        print(\"full\")
      }}
      const d = channel<I64>(1)
      const p = spawn ping(d)
      match receive<I64>(d) {{
        Some(v) => {{
          seen = seen + v
        }}
        None => {{
          seen = seen - 1
        }}
      }}
      seen = seen + wait<I64>(p)
      if round % {EVERY} == 0 {{
        print(\"mark\")
      }}
    }}
  }}
}}
"
    )
}

/// A service that answers requests, written as the guide's `Ask` example: each request
/// carries a channel made for its answer. The control makes one channel for every answer,
/// as `examples/kv` does for each worker.
fn service(per_request: bool) -> String {
    let (make, setup) = match per_request {
        true => ("  const reply = channel<I64>(1)\n", ""),
        false => ("", "  const reply = channel<I64>(1)\n"),
    };
    let (param, arg) = match per_request {
        true => ("", ""),
        false => (", reply: Channel<I64>", ", reply"),
    };
    format!(
        "type Ask = record {{
  key: Text
  reply: Channel<I64>
}}

function serve(asks: Channel<Ask>) -> I64 {{
  var served = 0
  var going = true
  while going {{
    match receive<Ask>(asks) {{
      Some(a) => {{
        send<I64>(a.reply, text_length(a.key))
        served = served + 1
      }}
      None => {{
        going = false
      }}
    }}
  }}
  return served
}}

function ask(asks: Channel<Ask>{param}, key: Text) -> Option<I64> {{
{make}  send<Ask>(asks, Ask {{ key: key, reply: reply }})
  return receive<I64>(reply)
}}

{}",
        looped(
            &format!(
                "  const asks = channel<Ask>(16)\n  const server = spawn serve(asks)\n{setup}  var sum = 0\n"
            ),
            &format!(
                "    match ask(asks{arg}, \"key\") {{\n      Some(n) => {{\n        sum = sum + n\n      }}\n      None => {{\n        sum = sum - 1\n      }}\n    }}\n"
            ),
            "  close<Ask>(asks)\n  sum = sum + wait<I64>(server)\n"
        )
    )
}

/// One line of the table: what the run kept at each `EVERY` rounds.
fn show(name: &str, m: &Measured) {
    let (allocations, bytes) = m.per_round();
    let at: Vec<String> = (m.marks.iter())
        .map(|k| format!("{}/{}", k.allocations, k.bytes))
        .collect();
    println!(
        "{name}: per round {allocations:.3} allocations, {bytes:.1} bytes; after the run {} allocations, {} bytes",
        m.after.allocations, m.after.bytes
    );
    println!(
        "  allocations/bytes kept since round {EVERY}, at each {EVERY}: {}",
        at.join(" ")
    );
    if let (Some(first), Some(last)) = (m.full.first(), m.full.last()) {
        println!(
            "  with {BATCH} calls not started: {}/{} more at the first batch, {}/{} at the last",
            first.allocations, first.bytes, last.allocations, last.bytes
        );
    }
}

/// How far the counts at a line may be from the rounds times what a round keeps: a run
/// makes a few allocations of its own as it goes on (e.g., lazy worker-thread buffers on
/// 8 threads, up to ~20 allocations / ~1.5 KB), which it frees when it ends.
const SLACK: Kept = Kept {
    allocations: 64,
    bytes: 4096,
};

/// Upper bound on transient cyclic allocations (and weak-table headers awaiting the next
/// periodic prune after a burst of up to `BATCH = 500` channels) held between mid-run sweeps.
const CYCLE_BOUND: Kept = Kept {
    allocations: 600,
    bytes: 128 * 1024,
};

/// Checks that the run kept bounded memory across all rounds and left nothing behind
/// after returning (`m.after == NOTHING`).
fn assert_bounded(name: &str, m: &Measured, bound: Kept) {
    assert_eq!(m.after, NOTHING, "{name}: leaked after the run");
    for (i, k) in m.marks.iter().enumerate() {
        let rounds = i as i64 * EVERY;
        assert!(
            (-bound.allocations..=bound.allocations).contains(&k.allocations)
                && (-bound.bytes..=bound.bytes).contains(&k.bytes),
            "{name}: after {} rounds the run kept {k:?} (exceeded {bound:?})",
            rounds + EVERY
        );
    }
}

/// Runs both programs of `make` in every mode on 1 and 8 threads, shows what each kept,
/// and checks that both the cyclic program and its acyclic control keep bounded memory
/// across all `ROUNDS` and leave zero allocations when the run ends. With `lines` false
/// the lines within the run are not checked on 8 threads, where the tasks of a batch may
/// still run when the entry prints.
fn compare(what: [&str; 2], make: fn(bool) -> String, cyclic_bound: bool, lines: bool) {
    for mode in MODES {
        for tasks in [1, 8] {
            for (cycle, what) in [true, false].into_iter().zip(what) {
                let name = format!("{what}, {mode:?} on {tasks}");
                let mut m = measure(&make(cycle), mode, tasks);
                show(&name, &m);
                if tasks > 1 && !lines {
                    m.marks.clear();
                }
                let bound = if cyclic_bound { CYCLE_BOUND } else { SLACK };
                assert_bounded(&name, &m, bound);
                if tasks == 1 {
                    // Each call not started is kept until it runs, in a cycle or not. The
                    // channel holds its slot, and the task, its job and its arguments
                    // each allocate once. Channel headers of earlier batches may be freed
                    // during the next batch, so the growth can be below `4 * BATCH`.
                    for full in &m.full {
                        assert!(
                            (0..=4 * BATCH).contains(&full.allocations),
                            "{name}: {full:?}"
                        );
                    }
                }
            }
        }
    }
}

/// A run that stops with `CYCLES` channels that each hold a task whose call has not
/// started and takes the channel: the entry makes them and then loops into the step
/// limit. The control does not put the tasks in the channels.
const CYCLES: i64 = 100;

fn stopped(cycle: bool) -> String {
    let send = match cycle {
        true => "    send<Task<I64>>(c, t)\n",
        false => "",
    };
    format!(
        "function f(c: Channel<Task<I64>>) -> I64 {{
  return 1
}}

function main() -> Unit {{
  var round = 0
  while round < {CYCLES} {{
    const c = channel<Task<I64>>(1)
    const t = spawn f(c)
{send}    round = round + 1
  }}
  var i = 0
  while i >= 0 {{
    i = i + 1
  }}
}}
"
    )
}

/// What one run of `main` of `src` that stops at a limit of 50,000 steps left, in `mode`
/// on `tasks` threads, after two runs that fill what the workspace keeps.
fn left_by_a_stop(src: &str, mode: Native, tasks: usize) -> Kept {
    let ws = workspace(&[("t.rift", &program(src))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let limits = Limits {
        max_steps: Some(50_000),
        native: mode,
        tasks,
    };
    let run = || {
        let mut host = Sampler { lines: Vec::new() };
        let before = Kept::now();
        let result = vm::run(&ws, main, Vec::new(), &mut host, limits);
        let message = result.expect_err("the run stops at the step limit").message;
        assert!(
            message.starts_with("the program ran more than"),
            "{message}"
        );
        drop(host);
        // The message is the only allocation of this closure that is live here.
        drop(message);
        Kept::now().since(before)
    };
    run();
    run();
    let mut last = NOTHING;
    for _ in 0..3 {
        last = run();
        if last == NOTHING {
            return last;
        }
    }
    last
}

#[test]
fn a_message_that_holds_its_channel_is_collected_with_bounded_memory() {
    let _s = serial();
    let _bound = common::Bound::new("the runs of the message", common::WAIT_BOUND);
    let what = ["message in its channel", "message in another channel"];
    compare(what, message, true, true);
}

#[test]
fn a_function_value_that_captures_its_channel_is_collected_with_bounded_memory() {
    let _s = serial();
    let _bound = common::Bound::new("the runs of the function value", common::WAIT_BOUND);
    let what = [
        "function value in its channel",
        "function value in another channel",
    ];
    compare(what, captured, true, true);
}

#[test]
fn a_task_whose_result_holds_the_task_is_collected_with_bounded_memory() {
    let _s = serial();
    let _bound = common::Bound::new("the runs of the result", common::WAIT_BOUND);
    let what = ["result holds its task", "result holds no task"];
    compare(what, result, true, true);
}

#[test]
fn a_channel_that_holds_a_task_not_started_keeps_nothing_once_the_call_ran() {
    let _s = serial();
    let _bound = common::Bound::new("the runs of the task not started", common::WAIT_BOUND);
    let what = ["channel holds its task", "channel holds no task"];
    compare(what, unstarted, true, false);
}

#[test]
fn a_service_with_a_channel_for_each_answer_keeps_nothing() {
    let _s = serial();
    let _bound = common::Bound::new("the runs of the service", common::WAIT_BOUND);
    let what = ["a channel for each answer", "one channel for every answer"];
    compare(what, service, false, true);
}

const NOTHING: Kept = Kept {
    allocations: 0,
    bytes: 0,
};

#[test]
fn a_run_that_stops_frees_each_channel_that_holds_a_task_not_started() {
    let _s = serial();
    let _bound = common::Bound::new("the runs that stop", common::WAIT_BOUND);
    for mode in MODES {
        // On one thread no call starts before the entry returns, which it never does:
        // the run stops with every task in its channel. Until plan 108 such a run left 5
        // allocations and 304 bytes for each (the channel, its room, the task, the job,
        // and the job's arguments). On 8 threads the calls that started ended.
        for tasks in [1, 8] {
            let cycle = left_by_a_stop(&stopped(true), mode, tasks);
            let control = left_by_a_stop(&stopped(false), mode, tasks);
            println!(
                "a stop with {CYCLES} channels that hold their tasks, {mode:?} on {tasks}: {cycle:?}"
            );
            println!(
                "a stop with {CYCLES} channels that hold no task, {mode:?} on {tasks}: {control:?}"
            );
            assert_eq!(cycle, NOTHING, "{mode:?} on {tasks}");
            assert_eq!(
                control, NOTHING,
                "{mode:?} on {tasks}, no task in a channel"
            );
        }
    }
}

/// Records a run of `main` of `ws` that stops at the step limit: its trace.
fn record_a_stop(ws: &Workspace, mode: Native, tasks: usize) -> String {
    let main = vm::find_entry(ws, None).unwrap();
    let limits = Limits {
        max_steps: Some(50_000),
        native: mode,
        tasks,
    };
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    let result = vm::run(ws, main, Vec::new(), &mut host, limits);
    let trap = result.expect_err("the run stops at the step limit");
    assert!(
        trap.message.starts_with("the program ran more than"),
        "{}",
        trap.message
    );
    let entries = host.recorded.take().unwrap();
    let stop = host.stop.take();
    let trace = Trace {
        stopped: rift::report::stopped(ws, Some(&trap), stop, &entries),
        entry: "t.main".into(),
        program: "p".into(),
        entries,
        returned: None,
        waiting: false,
    };
    drop(host);
    write_trace(&trace)
}

/// Replays `trace` with the step limit of its run: the error that stopped the replay.
fn replay_a_stop(ws: &Workspace, mode: Native, tasks: usize, trace: &str) -> String {
    let main = vm::find_entry(ws, None).unwrap();
    let limits = Limits {
        max_steps: Some(50_000),
        native: mode,
        tasks,
    };
    let mut out = Vec::new();
    let mut host = ReplayHost::new(&mut out, read_trace(trace).unwrap());
    let result = vm::run(ws, main, Vec::new(), &mut host, limits);
    drop(host);
    result.expect_err("the replay stops").message
}

#[test]
fn a_recorded_run_that_stops_and_its_replays_free_the_channels_and_the_trace_is_the_same() {
    let _s = serial();
    let _bound = common::Bound::new("the recorded runs that stop", common::WAIT_BOUND);
    let ws = workspace(&[("t.rift", &program(&stopped(true)))]);
    // The trace of the run on one thread: the entry's send on each channel it made, and
    // the stopped record naming the entry and each task whose call never started.
    let mut lines = vec![format!(
        "{{\"rift_trace\":1,\"version\":\"{}\",\"entry\":\"t.main\",\"program\":\"p\"}}",
        env!("CARGO_PKG_VERSION")
    )];
    for k in 1..=CYCLES {
        lines.push(format!("{{\"channel\":\"#{k}\",\"op\":\"send\",\"n\":1}}"));
    }
    let mut tasks_json = vec![format!(
        "{{\"task\":\"\",\"lines\":{CYCLES},\"spawned\":{CYCLES},\"steps\":50000,\"state\":\"running\",\"at\":\"step\"}}"
    )];
    for k in 1..=CYCLES {
        tasks_json.push(format!(
            "{{\"task\":\"{k}\",\"lines\":0,\"spawned\":0,\"steps\":0,\"state\":\"not_started\"}}"
        ));
    }
    lines.push(format!(
        "{{\"stopped\":{{\"error\":\"the program ran more than 50000 steps\",\"by\":\"\",\"step_limit\":50000,\"steps\":50001,\"frames\":[{{\"function\":\"t.main\",\"file\":\"t.rift\",\"line\":16,\"column\":9}}],\"tasks\":[{}]}}}}",
        tasks_json.join(",")
    ));
    let expected = lines.join("\n") + "\n";
    for mode in MODES {
        let once = || {
            let one = record_a_stop(&ws, mode, 1);
            if one != expected {
                let lines: Vec<&str> = one.lines().collect();
                println!("{} lines; the last: {:?}", lines.len(), lines.last());
            }
            assert!(
                one == expected,
                "{mode:?}: the trace of the run on one thread changed"
            );
            for tasks in [1, 8] {
                let message = replay_a_stop(&ws, mode, tasks, &one);
                assert!(
                    message.starts_with("the program ran more than"),
                    "{mode:?} on {tasks}: {message}"
                );
            }
            // On 8 threads the run stops where a task found no steps left, and a replay
            // of it stops there, or where it differs from the trace.
            let eight = record_a_stop(&ws, mode, 8);
            for tasks in [1, 8] {
                replay_a_stop(&ws, mode, tasks, &eight);
            }
        };
        once();
        once();
        let before = Kept::now();
        once();
        assert_eq!(Kept::now().since(before), NOTHING, "{mode:?}");
    }
}

/// Runs `src`, whose clock is the real one, and gives what the run left.
fn left_by_a_run(src: &str, mode: Native, tasks: usize) -> Kept {
    let ws = workspace(&[("t.rift", &program(src))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let limits = Limits {
        max_steps: None,
        native: mode,
        tasks,
    };
    let run = || {
        let mut host = LiveHost::new(std::io::sink(), false);
        let before = Kept::now();
        let result = vm::run(&ws, main, Vec::new(), &mut host, limits);
        assert!(result.is_ok(), "{mode:?} on {tasks}: {result:?}");
        drop(result);
        Kept::now().since(before)
    };
    run();
    run();
    // As in `measure`: the least of three, since the counts are those of the process.
    (0..3).map(|_| run()).min_by_key(|k| k.allocations).unwrap()
}

#[test]
fn a_stack_run_does_not_keep_the_task_that_was_last_suspended_on_it() {
    let _s = serial();
    // `hold` is suspended in its `receive`, since the task it waits for comes late, and
    // then returns its own task. In the first program it runs on a stack run of its own,
    // which the pool keeps as a spare. In the second the entry's `wait` runs it nested
    // on one thread, on the stack run of the entry.
    let hold = "type Me = record {
  me: Option<Task<Me>>
}

function hold(c: Channel<Task<Me>>) -> Me {
  return Me { me: receive<Task<Me>>(c) }
}
";
    let own = format!(
        "{hold}
function main() -> Unit
effects {{ clock }}
{{
  const c = channel<Task<Me>>(1)
  const t = spawn hold(c)
  sleep_ms(20)
  send<Task<Me>>(c, t)
  const _ = wait<Me>(t)
}}
"
    );
    let nested = format!(
        "{hold}
function feed(c: Channel<Task<Me>>, t: Task<Me>) -> Unit {{
  send<Task<Me>>(c, t)
}}

function main() -> Unit {{
  const c = channel<Task<Me>>(1)
  const t = spawn hold(c)
  const f = spawn feed(c, t)
  const _ = wait<Me>(t)
  wait<Unit>(f)
}}
"
    );
    for (what, src) in [("a stack run of its own", &own), ("nested", &nested)] {
        for mode in MODES {
            for tasks in [1, 2, 8] {
                assert_eq!(
                    left_by_a_run(src, mode, tasks),
                    NOTHING,
                    "{what}, {mode:?} on {tasks}"
                );
            }
        }
    }
}

#[test]
fn a_task_a_wait_ran_is_freed_with_its_result_while_the_run_goes_on() {
    let _turn = serial();
    let body = format!(
        "  var total = 0
  for i in list_range(1, {ROUNDS} + 1) {{
    const a = spawn numbers(i)
    const b = spawn numbers(i)
    total = total + list_length<I64>(wait<List<I64>>(a)) + list_length<I64>(wait<List<I64>>(b))
    if i % {EVERY} == 0 {{ print(\"mark\") }}
  }}
"
    );
    let numbers = "function numbers(from: I64) -> List<I64> {
  return list_map<I64, I64>(list_range(0, 100), fn(i: I64) -> I64 { return from + i })
}
function sends(c: Channel<I64>) -> Unit { send<I64>(c, 1) }
";
    let own_queue = format!("{numbers}function main() -> Unit effects {{ io }} {{\n{body}}}\n");
    // The entry waits in a channel operation first, so the jobs go on the pool's queue on
    // one thread too.
    let pool_queue = format!(
        "{numbers}function main() -> Unit effects {{ io }} {{
  const c = channel<I64>(1)
  const s = spawn sends(c)
  const _ = receive<I64>(c)
  wait<Unit>(s)\n{body}}}\n"
    );
    for src in [own_queue, pool_queue] {
        for mode in MODES {
            for tasks in [1, 2, 8] {
                let m = measure(&src, mode, tasks);
                // A queue that kept one task of each round grew by over 7 MB.
                let most = m.marks.iter().map(|k| k.bytes).max().unwrap();
                assert!(most < 500_000, "{mode:?} on {tasks}: {most} bytes");
            }
        }
    }
}

//! `select` (plan 095): waits for the first of several channel operations, a task, or a
//! time. An arm is `receive<T>(c)`, `send<T>(c, v)`, or `wait<T>(t)`, with `as name` for
//! its result; `after MS` is taken when no arm could go on in that time, and `otherwise`
//! at once when none can. Exactly one arm runs, the first in written order of those that
//! can go on, and the operations of the other arms do not happen.
//!
//! Each program runs in the `off`, `tir`, and `typed` modes on 1, 2, and 8 threads. No
//! test passes or fails by the speed of the machine: a time in a program is far below or
//! far above what the run takes, and a bound is a guard against a hang only. The tests
//! count the timers, the threads, the stacks, and the waiting arms of the whole process,
//! so each takes `serial()` for its whole run.

mod common;
#[path = "common/counting.rs"]
mod counting;

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use common::modes::*;
use counting::all_live;
use rift::host::{Host, LiveHost, ReplayHost, Trace, read_trace, write_trace};
use rift::json::{self, Json};
use rift::observe::{self, Format, Query};
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Limits, Native, Trap};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];
const TASKS: [usize; 3] = [1, 2, 8];

/// The time of the `after` arms of the tasks that wait when a run stops, in
/// milliseconds: an hour, far above the bound on a wait of a test (`common::bounded`),
/// so a run that waited for it would not pass.
const LONG_MS: i64 = 3_600_000;

static SERIAL: Mutex<()> = Mutex::new(());

/// Holds the other tests of this file back while it lives. When it is dropped at the end
/// of a test that passed, no timer is left set, no arm of a `select` is left in a list of
/// a channel or a task, and no thread of the runtime panicked.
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
            rift::tasks::select_arms_linked(),
            0,
            "an arm of a select is left in a list"
        );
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

/// Runs `main` of `ws` in every mode on 1, 2, and 8 threads. The runs on one thread must
/// be the same in every mode; each run on more threads must agree with them
/// (`assert_parallel_agrees`). After each run no arm of a `select` is left in a list.
/// Returns the outcome on one thread.
fn agree_ws(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let main = vm::find_entry(ws, None).expect("the program has a main");
    let (one, _) = run_entry(ws, main, Vec::new(), Native::Off, max_steps);
    for mode in MODES {
        let (o, _) = run_entry(ws, main, Vec::new(), mode, max_steps);
        assert_eq!(one, o, "{mode:?} on one thread differs from off: {what}");
        for tasks in [2, 8] {
            let (many, _) = run_entry_tasks(ws, main, Vec::new(), mode, max_steps, tasks);
            let what = format!("{mode:?} on {tasks} threads: {what}");
            assert_parallel_agrees(&one, &many, &what);
            assert_eq!(rift::tasks::select_arms_linked(), 0, "{what}");
        }
    }
    one
}

fn agree_src(src: &str) -> Outcome {
    let ws = workspace(&[("t.rift", src)]);
    assert_every_function_lowers(&ws, src);
    agree_ws(&ws, STEPS, src)
}

fn assert_every_function_lowers(ws: &Workspace, what: &str) {
    common::assert_every_function_of_t_lowers(ws, what);
}

/// What `main` of `src` prints on every thread count and in every mode, when it ends
/// normally.
fn output(src: &str) -> String {
    let o = agree_src(src);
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

/// Checks that the process has no more threads of a run's pool than `before`, waiting up
/// to 20 seconds for threads that were joined to leave the system's list.
fn no_thread_left(before: i32, what: &str) {
    for _ in 0..2000 {
        if common::threads(Some("rift-task")) <= before {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{what}: threads of a run's pool remain");
}

/// Checks that `run` leaves no allocation behind: two runs more after two runs leave the
/// process with no more live allocations than before them, within five pairs.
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

const FIVE: &str = "function five() -> I64 {
  return 5
}
";

#[test]
fn each_kind_of_arm_is_taken_alone_and_the_first_arm_that_can_go_on_among_others() {
    let _s = serial();
    let src = program(&format!(
        "{FIVE}
function main() -> Unit
effects {{ io, clock }}
{{
  const c = channel<I64>(2)
  send<I64>(c, 7)
  select {{
    receive<I64>(c) as got => {{
      match got {{
        Some(v) => {{
          print(\"received \" + text_of_int(v))
        }}
        None => {{
          print(\"closed\")
        }}
      }}
    }}
  }}
  select {{
    send<I64>(c, 8) => {{
      print(\"sent\")
    }}
  }}
  const t = spawn five()
  select {{
    wait<I64>(t) as r => {{
      print(\"waited \" + text_of_int(r))
    }}
  }}
  const d = channel<I64>(2)
  send<I64>(d, 1)
  select {{
    receive<I64>(d) as _ => {{
      print(\"d first\")
    }}
    receive<I64>(c) as _ => {{
      print(\"c first\")
    }}
  }}
  select {{
    receive<I64>(d) as _ => {{
      print(\"d\")
    }}
    receive<I64>(c) as got => {{
      match got {{
        Some(v) => {{
          print(\"c \" + text_of_int(v))
        }}
        None => {{
          print(\"c closed\")
        }}
      }}
    }}
  }}
  select {{
    receive<I64>(d) as _ => print(\"d\")
    receive<I64>(c) as _ => print(\"c\")
    otherwise => print(\"otherwise\")
  }}
  select {{
    receive<I64>(d) as _ => print(\"d\")
    after 20 => print(\"after\")
  }}
  send<I64>(d, 2)
  select {{
    receive<I64>(d) as _ => print(\"d before after\")
    after 0 => print(\"after 0\")
  }}
  select {{
    receive<I64>(d) as _ => print(\"d\")
    after 0 - 5 => print(\"after a negative time\")
  }}
  send<I64>(d, 3)
  select {{
    otherwise => print(\"otherwise first\")
    receive<I64>(d) as _ => print(\"d before otherwise\")
  }}
  close<I64>(d)
  select {{
    receive<I64>(d) as got => {{
      match got {{
        Some(_) => {{
          print(\"a value\")
        }}
        None => {{
          print(\"none from a closed channel\")
        }}
      }}
    }}
    otherwise => print(\"otherwise\")
  }}
  const full = channel<I64>(1)
  send<I64>(full, 1)
  select {{
    send<I64>(full, 2) => print(\"sent to a full channel\")
    wait<I64>(t) as r => print(\"the task that finished: \" + text_of_int(r))
  }}
  select {{
    after 1 => print(\"only after\")
  }}
  select {{
    otherwise => print(\"only otherwise\")
  }}
}}
"
    ));
    assert_eq!(
        output(&src),
        "received 7
sent
waited 5
d first
c 8
otherwise
after
d before after
after a negative time
d before otherwise
none from a closed channel
the task that finished: 5
only after
only otherwise
"
    );
}

#[test]
fn a_select_used_as_a_value_gives_the_value_of_the_arm_it_takes() {
    let _s = serial();
    let src = program(
        "function pick(c: Channel<I64>, d: Channel<Text>) -> Text {
  return select {
    receive<I64>(c) as got => match got {
      Some(v) => \"number \" + text_of_int(v)
      None => \"numbers closed\"
    }
    receive<Text>(d) as got => {
      const t = match got {
        Some(s) => s
        None => \"texts closed\"
      }
      \"text \" + t
    }
    otherwise => \"nothing\"
  }
}

function twice(c: Channel<I64>) -> I64
effects { clock }
{
  const n = select {
    receive<I64>(c) as got => {
      match got {
        Some(v) => {
          v * 2
        }
        None => {
          return 0 - 2
        }
      }
    }
    after 10 => 0 - 1
  }
  return n + 1
}

function main() -> Unit
effects { io, clock }
{
  const c = channel<I64>(2)
  const d = channel<Text>(2)
  print(pick(c, d))
  send<Text>(d, \"t\")
  print(pick(c, d))
  send<I64>(c, 4)
  send<Text>(d, \"u\")
  print(pick(c, d))
  print(pick(c, d))
  close<I64>(c)
  print(pick(c, d))
  const e = channel<I64>(1)
  print(text_of_int(twice(e)))
  send<I64>(e, 20)
  print(text_of_int(twice(e)))
  close<I64>(e)
  print(text_of_int(twice(e)))
  const unit = select {
    send<I64>(channel<I64>(1), 1) => ()
  }
  print(text_of_int(list_length<Unit>([unit])))
  var total = 0
  for i in list_range(0, 4) {
    total = total + select {
      otherwise => i
    }
  }
  print(text_of_int(total))
}
",
    );
    assert_eq!(
        output(&src),
        "nothing\ntext t\nnumber 4\ntext u\nnumbers closed\n0\n41\n-2\n1\n6\n"
    );
}

#[test]
fn a_send_arm_that_is_not_taken_sends_nothing() {
    let _s = serial();
    let src = program(
        "function later(a: Channel<I64>, go: Channel<I64>) -> I64 {
  const _ = receive<I64>(go)
  send<I64>(a, 9)
  return 0
}

function show(c: Channel<I64>, name: Text) -> Unit
effects { io }
{
  var line = name
  var going = true
  while going {
    select {
      receive<I64>(c) as got => {
        match got {
          Some(v) => {
            line = line + \" \" + text_of_int(v)
          }
          None => {
            going = false
          }
        }
      }
      otherwise => {
        going = false
      }
    }
  }
  print(line)
}

function main() -> Unit
effects { io }
{
  const a = channel<I64>(1)
  const b = channel<I64>(1)
  send<I64>(a, 1)
  // Both arms can go on: the first is taken.
  select {
    receive<I64>(a) as _ => print(\"received\")
    send<I64>(b, 2) => print(\"sent\")
  }
  show(b, \"b holds\")
  // The select waits: `a` is empty and `b` is full. A value on `a` wakes it.
  send<I64>(b, 5)
  const go = channel<I64>(1)
  const t = spawn later(a, go)
  send<I64>(go, 0)
  select {
    receive<I64>(a) as got => {
      match got {
        Some(v) => {
          print(\"received \" + text_of_int(v))
        }
        None => {
          print(\"closed\")
        }
      }
    }
    send<I64>(b, 6) => print(\"sent\")
  }
  show(b, \"b holds\")
  print(text_of_int(wait<I64>(t)))
  // A send arm is taken when its channel has room, and its value is sent once.
  select {
    receive<I64>(a) as _ => print(\"received\")
    send<I64>(b, 7) => print(\"sent\")
  }
  show(b, \"b holds\")
}
",
    );
    assert_eq!(
        output(&src),
        "received\nb holds\nreceived 9\nb holds 5\n0\nsent\nb holds 7\n"
    );
}

/// Two feeders send `n` values each on a channel of their own, and `main` takes them with
/// `2 * n` selects over the two channels.
fn two_feeders(n: i64) -> String {
    program(&format!(
        "function feed(c: Channel<I64>, from: I64, n: I64) -> I64 {{
  var i = 0
  while i < n {{
    send<I64>(c, from + i)
    i = i + 1
  }}
  return n
}}

function main() -> Unit
effects {{ io }}
{{
  const a = channel<I64>(8)
  const b = channel<I64>(8)
  const fa = spawn feed(a, 0, {n})
  const fb = spawn feed(b, 1000000, {n})
  var na = 0
  var nb = 0
  var sum = 0
  var in_order = true
  while na + nb < 2 * {n} {{
    select {{
      receive<I64>(a) as got => {{
        match got {{
          Some(v) => {{
            if v != na {{
              in_order = false
            }}
            na = na + 1
            sum = sum + v
          }}
          None => {{
            in_order = false
          }}
        }}
      }}
      receive<I64>(b) as got => {{
        match got {{
          Some(v) => {{
            if v != 1000000 + nb {{
              in_order = false
            }}
            nb = nb + 1
            sum = sum + v
          }}
          None => {{
            in_order = false
          }}
        }}
      }}
    }}
  }}
  const order = if in_order {{ \"in order\" }} else {{ \"out of order\" }}
  print(text_of_int(na) + \" \" + text_of_int(nb) + \" \" + text_of_int(sum) + \" \" + order)
  print(text_of_int(wait<I64>(fa) + wait<I64>(fb)))
  select {{
    receive<I64>(a) as _ => print(\"a value is left in a\")
    receive<I64>(b) as _ => print(\"a value is left in b\")
    otherwise => print(\"both are empty\")
  }}
}}
"
    ))
}

#[test]
fn a_hundred_thousand_selects_over_two_channels_take_every_value_once_and_leave_no_waiter() {
    let _s = serial();
    // Each feeder's half of the selects.
    let n: i64 = if cfg!(debug_assertions) {
        5_000
    } else {
        50_000
    };
    let sum = n * (n - 1) + n * 1_000_000;
    let want = format!("{n} {n} {sum} in order\n{}\nboth are empty\n", 2 * n);
    assert_eq!(output(&two_feeders(n)), want);
    assert_eq!(rift::tasks::select_arms_linked(), 0);
}

/// A source sends `n` numbers with a select over two channels; two relays take them with
/// selects over the same two channels in opposite order and pass each on with a select
/// over two more channels, in opposite order too; a sink takes them with a select.
fn crossed(n: i64) -> String {
    program(&format!(
        "function source(a: Channel<I64>, b: Channel<I64>, n: I64) -> I64 {{
  var i = 0
  while i < n {{
    select {{
      send<I64>(a, i) => {{
        i = i + 1
      }}
      send<I64>(b, i) => {{
        i = i + 1
      }}
    }}
  }}
  return n
}}

function relay(first: Channel<I64>, second: Channel<I64>, out: Channel<I64>, other: Channel<I64>, n: I64) -> I64 {{
  var sum = 0
  var k = 0
  while k < n {{
    var v = 0 - 1
    select {{
      receive<I64>(first) as got => {{
        match got {{
          Some(x) => {{
            v = x
          }}
          None => {{
            v = 0 - 1
          }}
        }}
      }}
      receive<I64>(second) as got => {{
        match got {{
          Some(x) => {{
            v = x
          }}
          None => {{
            v = 0 - 1
          }}
        }}
      }}
    }}
    select {{
      send<I64>(out, v) => {{
        sum = sum + v
      }}
      send<I64>(other, v) => {{
        sum = sum + v
      }}
    }}
    k = k + 1
  }}
  return sum
}}

function sink(c: Channel<I64>, d: Channel<I64>, n: I64) -> I64 {{
  var sum = 0
  var k = 0
  while k < n {{
    select {{
      receive<I64>(c) as got => {{
        match got {{
          Some(x) => {{
            sum = sum + x
          }}
          None => {{
            sum = sum - 1000000000
          }}
        }}
      }}
      receive<I64>(d) as got => {{
        match got {{
          Some(x) => {{
            sum = sum + x
          }}
          None => {{
            sum = sum - 1000000000
          }}
        }}
      }}
    }}
    k = k + 1
  }}
  return sum
}}

function main() -> Unit
effects {{ io }}
{{
  const a = channel<I64>(1)
  const b = channel<I64>(1)
  const c = channel<I64>(1)
  const d = channel<I64>(1)
  const x = spawn relay(a, b, c, d, {half})
  const y = spawn relay(b, a, d, c, {half})
  const k = spawn sink(c, d, {n})
  const s = spawn source(a, b, {n})
  print(text_of_int(wait<I64>(s)))
  print(text_of_int(wait<I64>(x) + wait<I64>(y)))
  print(text_of_int(wait<I64>(k)))
}}
",
        half = n / 2,
    ))
}

#[test]
fn two_tasks_that_select_on_the_same_two_channels_in_opposite_order_lose_no_value() {
    let _s = serial();
    let check = |n: i64, mode: Native, tasks: usize| {
        let ws = workspace(&[("t.rift", &crossed(n))]);
        let main = vm::find_entry(&ws, None).unwrap();
        let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, STEPS, tasks);
        let sum = n * (n - 1) / 2;
        assert_eq!(
            (
                o.result.as_ref().ok().map(String::as_str),
                o.output.as_str()
            ),
            (Some("Unit"), format!("{n}\n{sum}\n{sum}\n").as_str()),
            "{n} rounds in {mode:?} on {tasks}"
        );
        assert_eq!(rift::tasks::select_arms_linked(), 0);
    };
    let small: i64 = if cfg!(debug_assertions) {
        2_000
    } else {
        40_000
    };
    for mode in MODES {
        for tasks in TASKS {
            check(small, mode, tasks);
        }
    }
    // A million rounds of the relays on 8 threads, as machine code.
    let many: i64 = if cfg!(debug_assertions) {
        20_000
    } else {
        1_000_000
    };
    check(many, Native::Typed, 8);
}

/// Two feeders and a `main` that takes their values with a select that does not wait,
/// and, when neither channel has a value, with one that does. What `main` prints is the
/// order of the arms it took. Its first select runs before any other task exists, so it
/// takes `otherwise` on every thread count.
const RACE: &str = "function feed(c: Channel<I64>, n: I64) -> I64 {
  var i = 0
  while i < n {
    send<I64>(c, i)
    i = i + 1
  }
  return n
}

function main() -> Unit
effects { io }
{
  const a = channel<I64>(2)
  const b = channel<I64>(3)
  var line = \"\"
  select {
    receive<I64>(a) as _ => {
      line = line + \"!\"
    }
    otherwise => {
      line = line + \"-\"
    }
  }
  const fa = spawn feed(a, 40)
  const fb = spawn feed(b, 40)
  var got = 0
  while got < 80 {
    select {
      receive<I64>(a) as _ => {
        line = line + \"a\"
        got = got + 1
      }
      receive<I64>(b) as _ => {
        line = line + \"b\"
        got = got + 1
      }
      otherwise => {
        line = line + \".\"
        select {
          receive<I64>(b) as _ => {
            line = line + \"B\"
            got = got + 1
          }
          receive<I64>(a) as _ => {
            line = line + \"A\"
            got = got + 1
          }
        }
      }
    }
  }
  print(line)
  print(text_of_int(wait<I64>(fa) + wait<I64>(fb)))
}
";

/// A bound on the steps of a run of these tests, far above what each takes: a program
/// that would spin stops.
const STEPS: Option<u64> = Some(2_000_000_000);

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
/// the error, if any, the trace, and the steps.
fn record(ws: &Workspace, mode: Native, tasks: usize) -> (String, Option<String>, String, u64) {
    let main = vm::find_entry(ws, None).unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    let (r, stats) =
        vm::run_with_stats(ws, main, Vec::new(), &mut host, limits(mode, STEPS, tasks));
    let trace = trace_of(host.recorded.take().unwrap(), &r);
    drop(host);
    let error = r.err().map(|t| t.message);
    (String::from_utf8(out).unwrap(), error, trace, stats.steps)
}

/// Replays `trace` of `ws` in `mode` on `tasks` threads: the output and the error, or
/// that it diverged. The replay sets no timer.
fn replay_on(
    ws: &Workspace,
    mode: Native,
    tasks: usize,
    trace: &str,
) -> Result<(String, Option<String>), String> {
    let main = vm::find_entry(ws, None).unwrap();
    let trace = read_trace(trace).unwrap();
    let mut out = Vec::new();
    let timers = rift::poller::timers_ever_set();
    let mut host = ReplayHost::new(&mut out, trace);
    let r = vm::run(ws, main, Vec::new(), &mut host, limits(mode, STEPS, tasks));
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

#[test]
fn one_thread_takes_the_arms_in_the_same_order_on_twenty_runs() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(RACE))]);
    let mut first: Option<(String, Option<String>, String, u64)> = None;
    for mode in MODES {
        for _ in 0..20 {
            let run = record(&ws, mode, 1);
            assert_eq!(run.1, None, "{mode:?}");
            match &first {
                Some(f) => assert_eq!(&run, f, "{mode:?}"),
                None => first = Some(run),
            }
        }
    }
    let (out, _, trace, _) = first.unwrap();
    assert!(out.ends_with("\n80\n"), "{out}");
    assert!(trace.contains("\"effect\":\"select\",\"args\":[\"otherwise\"]"));
}

/// A select over two channels, a task, and a time, whose arms are taken in an order that
/// depends on how the threads run; then a second select with `otherwise`.
const RACE_OF_ALL: &str = "function feed(c: Channel<I64>, n: I64) -> I64 {
  var i = 0
  while i < n {
    send<I64>(c, i)
    i = i + 1
  }
  return n
}

function slow(go: Channel<I64>) -> I64 {
  const _ = receive<I64>(go)
  return 5
}

function main() -> Unit
effects { io, clock }
{
  const a = channel<I64>(2)
  const b = channel<I64>(2)
  const out = channel<I64>(4)
  const go = channel<I64>(1)
  const fa = spawn feed(a, 25)
  const fb = spawn feed(b, 25)
  const s = spawn slow(go)
  var got = 0
  var line = \"\"
  var waited = false
  while !waited {
    select {
      receive<I64>(a) as _ => {
        line = line + \"a\"
        got = got + 1
      }
      send<I64>(out, got) => {
        line = line + \"s\"
      }
      receive<I64>(b) as _ => {
        line = line + \"b\"
        got = got + 1
      }
      wait<I64>(s) as r => {
        line = line + \"w\" + text_of_int(r)
        waited = true
      }
      after 1 => {
        line = line + \"t\"
        select {
          send<I64>(go, 1) => {
            line = line + \"g\"
          }
          otherwise => {
            line = line + \"-\"
          }
        }
      }
    }
  }
  while got < 50 {
    select {
      receive<I64>(a) as _ => {
        line = line + \"a\"
        got = got + 1
      }
      receive<I64>(b) as _ => {
        line = line + \"b\"
        got = got + 1
      }
      otherwise => {
        line = line + \".\"
        select {
          receive<I64>(b) as _ => {
            line = line + \"B\"
            got = got + 1
          }
          receive<I64>(a) as _ => {
            line = line + \"A\"
            got = got + 1
          }
        }
      }
    }
  }
  print(line)
  print(text_of_int(wait<I64>(fa) + wait<I64>(fb)))
}
";

#[test]
fn a_recording_on_eight_threads_replays_on_one_and_on_eight_threads_to_its_output() {
    let _s = serial();
    let rounds = if cfg!(debug_assertions) { 6 } else { 40 };
    for src in [RACE, RACE_OF_ALL] {
        let ws = workspace(&[("t.rift", &program(src))]);
        let mut orders = BTreeSet::new();
        for mode in MODES {
            for i in 0..rounds {
                let (out, error, trace, _) = record(&ws, mode, 8);
                assert_eq!(error, None, "{mode:?}, recording {i}");
                for tasks in [1, 8] {
                    // A recording of one mode replays in every mode.
                    for replayed in MODES {
                        assert_eq!(
                            replay_on(&ws, replayed, tasks, &trace),
                            Ok((out.clone(), None)),
                            "{mode:?} replayed in {replayed:?}, recording {i}, on {tasks}"
                        );
                    }
                }
                orders.insert(out);
            }
        }
        assert!(
            orders.len() >= 2,
            "the recordings on 8 threads gave one order, so the replay was not tested"
        );
    }
}

#[test]
fn a_trace_whose_select_line_names_another_arm_diverges_in_replay() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(RACE))]);
    let (_, _, trace, _) = record(&ws, Native::Typed, 1);
    let line = "{\"effect\":\"select\",\"args\":[\"otherwise\"],\"result\":null}";
    assert!(trace.contains(line), "{trace}");
    // `main` has no `after` arm, no `wait` arm, and no third arm.
    for with in [
        "{\"effect\":\"select\",\"args\":[\"after\"],\"result\":null}",
        "{\"effect\":\"select\",\"args\":[\"wait\",1],\"result\":null}",
        "{\"effect\":\"select\",\"args\":[\"wait\",3],\"result\":null}",
        "{\"channel\":\"#3\",\"op\":\"receive\",\"n\":1}",
        "{\"channel\":\"#1\",\"op\":\"send\",\"n\":1}",
        "{\"effect\":\"print\",\"args\":[\"x\"],\"result\":null}",
    ] {
        let edited = trace.replacen(line, with, 1);
        for mode in MODES {
            for tasks in [1, 8] {
                let e = replay_on(&ws, mode, tasks, &edited).expect_err("the replay diverges");
                assert!(
                    e.contains("replay diverged"),
                    "{with}, {mode:?} on {tasks}: {e}"
                );
            }
        }
    }
    // Without the line, the next line of the task is no line of a select either way.
    let cut = trace.replacen(&format!("{line}\n"), "", 1);
    for mode in MODES {
        let e = replay_on(&ws, mode, 1, &cut).expect_err("the replay diverges");
        assert!(e.contains("replay diverged"), "{mode:?}: {e}");
    }
}

/// The events of a replay of `trace` in `mode` on `tasks` threads, one JSON line each.
fn events(ws: &Workspace, trace: &str, mode: Native, tasks: usize) -> Vec<String> {
    let main = vm::find_entry(ws, None).unwrap();
    let trace = read_trace(trace).unwrap();
    let listing = observe::replay(
        ws,
        main,
        trace,
        limits(mode, STEPS, tasks),
        observe::VALUE_BYTES,
    );
    let q = Query {
        context: observe::CONTEXT,
        ..Query::default()
    };
    observe::lines(&listing, &q, Format::Json)
}

fn field(j: &Json, key: &str) -> String {
    match j.get(key) {
        Some(Json::Str(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

#[test]
fn rift_trace_shows_a_select_as_one_event_with_the_arm_it_took() {
    let _s = serial();
    let src = program(&format!(
        "{FIVE}
function main() -> Unit
effects {{ io, clock }}
{{
  const c = channel<I64>(2)
  const d = channel<Text>(2)
  send<I64>(c, 7)
  const t = spawn five()
  select {{
    receive<Text>(d) as _ => print(\"d\")
    receive<I64>(c) as _ => print(\"c\")
  }}
  select {{
    receive<I64>(c) as _ => print(\"c\")
    send<Text>(d, \"sent in a select\") => print(\"sent\")
  }}
  select {{
    receive<I64>(c) as _ => print(\"c\")
    wait<I64>(t) as r => print(text_of_int(r))
  }}
  select {{
    receive<I64>(c) as _ => print(\"c\")
    after 5 => print(\"after\")
  }}
  select {{
    receive<I64>(c) as _ => print(\"c\")
    otherwise => print(\"otherwise\")
  }}
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    let (out, error, trace, _) = record(&ws, Native::Typed, 8);
    assert_eq!(
        (out.as_str(), error),
        ("c\nsent\n5\nafter\notherwise\n", None)
    );
    let mut first: Option<Vec<String>> = None;
    for mode in MODES {
        for tasks in [1, 8] {
            let lines = events(&ws, &trace, mode, tasks);
            match &first {
                Some(f) => assert_eq!(&lines, f, "{mode:?} on {tasks}"),
                None => first = Some(lines),
            }
        }
    }
    let lines = first.unwrap();
    let all: Vec<Json> = lines.iter().map(|l| json::parse(l).unwrap()).collect();
    // The events of the entry that come from a select, in order.
    let of_selects: Vec<&Json> = (all.iter())
        .filter(|j| j.get("select_arm").is_some())
        .collect();
    let shown: Vec<String> = (of_selects.iter())
        .map(|j| {
            let line = match j.get("at") {
                Some(at) => field(at, "line"),
                None => String::new(),
            };
            [
                field(j, "kind"),
                field(j, "select_arm"),
                field(j, "channel"),
                field(j, "value"),
                field(j, "waited"),
                field(j, "took"),
                line,
            ]
            .join("|")
        })
        .collect();
    let line_of = |needle: &str| position(&src, needle, 0).0.to_string();
    assert_eq!(
        shown,
        [
            format!("receive|2|#1|7|||{}", line_of("receive<I64>(c) as _")),
            format!(
                "send|2|#2|\"sent in a select\"|||{}",
                line_of("send<Text>(d, ")
            ),
            format!("wait|2|||1||{}", line_of("wait<I64>(t) as r")),
            format!("select|2||||after|{}", line_of("after 5")),
            format!("select|2||||otherwise|{}", line_of("otherwise =>")),
        ],
        "{lines:#?}"
    );
    // One event for each select: the entry has no other `wait` and no other channel
    // event but the first send.
    let kinds: Vec<String> = (all.iter())
        .filter(|j| field(j, "task").is_empty())
        .map(|j| field(j, "kind"))
        .collect();
    assert_eq!(
        kinds,
        [
            "send", "spawn", "receive", "effect", "send", "effect", "wait", "effect", "select",
            "effect", "select", "effect", "return"
        ],
        "{lines:#?}"
    );
    // The text form names the arm too.
    let main = vm::find_entry(&ws, None).unwrap();
    let listing = observe::replay(
        &ws,
        main,
        read_trace(&trace).unwrap(),
        limits(Native::Typed, None, 1),
        observe::VALUE_BYTES,
    );
    let q = Query {
        context: observe::CONTEXT,
        ..Query::default()
    };
    let text = observe::lines(&listing, &q, Format::Text).join("\n");
    assert!(text.contains("(select arm 2)"), "{text}");
    assert!(text.contains(" select  after"), "{text}");
    assert!(text.contains(" select  otherwise"), "{text}");
}

/// Each task that waits when every task waits, as text: its id, what it waits for (the
/// arms of a select in parentheses), and its frames, `spawn` lines marked.
fn waiting(ws: &Workspace, trap: &Trap) -> Vec<String> {
    trap.waiting
        .iter()
        .map(|w| {
            let frames: Vec<String> = (w.trap.frames.iter().enumerate())
                .map(|(i, &(id, span))| {
                    let at = ws.locate_span(id, span).unwrap();
                    let what = if w.trap.spawns.contains(&i) {
                        "spawned at "
                    } else {
                        ""
                    };
                    format!("{what}{}:{}:{}", ws.qualified_name(id), at.line, at.col)
                })
                .collect();
            let arms = match w.waits {
                vm::Waits::Select(arms) => {
                    format!("({})", arms.names().collect::<Vec<_>>().join(","))
                }
                _ => String::new(),
            };
            format!("{} {}{arms} {}", w.task, w.waits, frames.join(" "))
        })
        .collect()
}

/// The list of waiting tasks of `main` of `src`, which stops because every task waits:
/// the same in every mode and on 1 and 8 threads, live and in a replay of each run. Also
/// returns the lines `rift run` prints and its JSON for the last run.
fn every_task_waits(src: &str) -> (Vec<String>, Vec<String>, Json) {
    let ws = workspace(&[("t.rift", src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    let mut seen: Option<Vec<String>> = None;
    let mut shown = (Vec::new(), Json::Null);
    for mode in MODES {
        for tasks in [1, 8] {
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, true);
            let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, STEPS, tasks));
            let trace = trace_of(host.recorded.take().unwrap(), &r);
            drop(host);
            let trap = r.expect_err("every task waits");
            assert_eq!(trap.message, "every task is waiting", "{mode:?} on {tasks}");
            let list = waiting(&ws, &trap);
            match &seen {
                Some(s) => assert_eq!(&list, s, "{mode:?} on {tasks}"),
                None => seen = Some(list.clone()),
            }
            shown = (
                rift::report::waiting_lines(&ws, &trap),
                rift::report::waiting(&ws, &trap),
            );
            // The replay stops the same way, with the same list.
            for replay_tasks in [1, 8] {
                let mut out = Vec::new();
                let mut host = ReplayHost::new(&mut out, read_trace(&trace).unwrap());
                let limits = limits(mode, STEPS, replay_tasks);
                let r = vm::run(&ws, main, Vec::new(), &mut host, limits);
                assert!(host.divergence.is_none(), "{mode:?} on {replay_tasks}");
                drop(host);
                let trap = r.expect_err("every task waits in the replay");
                assert_eq!(trap.message, "every task is waiting");
                assert_eq!(waiting(&ws, &trap), list, "the replay on {replay_tasks}");
            }
        }
    }
    (seen.unwrap(), shown.0, shown.1)
}

#[test]
fn a_run_in_which_every_task_waits_lists_a_task_in_a_select_with_its_arms() {
    let _s = serial();
    let alone = program(
        "function main() -> Unit {
  const c = channel<I64>(1)
  const full = channel<Text>(1)
  send<Text>(full, \"x\")
  select {
    receive<I64>(c) as _ => {
      send<Text>(full, \"y\")
    }
    send<Text>(full, \"z\") => {
      send<Text>(full, \"y\")
    }
  }
}
",
    );
    let (l, c) = position(&alone, "select {", 0);
    let (list, lines, shown) = every_task_waits(&alone);
    assert_eq!(list, [format!(" select(receive,send) t.main:{l}:{c}")]);
    assert_eq!(lines[0], "  the entry waits in a `select` (receive, send)");
    let first = match &shown {
        Json::Array(items) => &items[0],
        other => panic!("{other}"),
    };
    assert_eq!(field(first, "waits"), "select");
    assert_eq!(
        first.get("arms").map(ToString::to_string),
        Some("[\"receive\",\"send\"]".to_string())
    );
    let tasks = program(
        "function stuck(c: Channel<I64>) -> I64 {
  const got = receive<I64>(c)
  return 1
}

function chooses(c: Channel<I64>, t: Task<I64>) -> I64
effects { clock }
{
  return select {
    wait<I64>(t) as r => r
    receive<I64>(c) as _ => 2
    after 9223372036854775807 => 3
  }
}

function main() -> Unit
effects { io, clock }
{
  const c = channel<I64>(1)
  const t = spawn stuck(c)
  const u = spawn chooses(c, t)
  print(\"main ends\")
}
",
    );
    let (l, c) = position(&tasks, "receive<I64>(c)\n", 0);
    let (sl1, sc1) = position(&tasks, "spawn stuck(c)", 0);
    let (sel_l, sel_c) = position(&tasks, "select {", 0);
    let (sl2, sc2) = position(&tasks, "spawn chooses(c, t)", 0);
    let (list, lines, _) = every_task_waits(&tasks);
    assert_eq!(
        list,
        [
            format!("1 receive t.stuck:{l}:{c} spawned at t.main:{sl1}:{sc1}"),
            format!(
                "2 select(wait,receive) t.chooses:{sel_l}:{sel_c} spawned at t.main:{sl2}:{sc2}"
            ),
        ]
    );
    assert!(
        lines.contains(&"  task 2 waits in a `select` (wait, receive)".to_string()),
        "{lines:#?}"
    );
}

/// Sixteen tasks wait in a select over a channel that stays empty and a channel that
/// stays full, half of them with a time of `ms` milliseconds. Each says that it started,
/// and `main` does `last` once all sixteen did.
fn idle(ms: i64, last: &str) -> String {
    program(&format!(
        "function idle(a: Channel<I64>, b: Channel<I64>, ms: I64, ready: Channel<I64>) -> I64
effects {{ clock }}
{{
  send<I64>(ready, 1)
  var n = 0
  while n >= 0 {{
    if ms > 0 {{
      select {{
        receive<I64>(a) as _ => {{
          n = n + 1
        }}
        send<I64>(b, n) => {{
          n = n + 1
        }}
        after ms => {{
          n = n + 1
        }}
      }}
    }} else {{
      select {{
        receive<I64>(a) as _ => {{
          n = n + 1
        }}
        send<I64>(b, n) => {{
          n = n + 1
        }}
      }}
    }}
  }}
  return n
}}

function main() -> Unit
effects {{ io, clock }}
{{
  const a = channel<I64>(1)
  const b = channel<I64>(1)
  const ready = channel<I64>(16)
  send<I64>(b, 0)
  var ts: List<Task<I64>> = []
  for i in list_range(0, 16) {{
    ts = list_push<Task<I64>>(ts, spawn idle(a, b, (i % 2) * {ms}, ready))
  }}
  for _ in list_range(0, 16) {{
    const _ = receive<I64>(ready)
  }}
{last}
}}
"
    ))
}

#[test]
fn the_step_limit_while_tasks_wait_in_a_select_with_and_without_a_time_ends_the_run_at_once() {
    let _s = serial();
    // `main` counts steps to the limit while the others wait.
    let src = idle(LONG_MS, "  var i = 0\n  while i >= 0 {\n    i = i + 1\n  }");
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let run = || {
                let (o, _) = common::bounded("a run that stops at the step limit", || {
                    run_entry_tasks(&ws, main, Vec::new(), mode, Some(20_000), tasks)
                });
                assert!(by_step_limit(&o), "{mode:?} on {tasks}: {:?}", o.result);
                assert_eq!(rift::tasks::select_arms_linked(), 0, "{mode:?} on {tasks}");
                assert_eq!(rift::poller::timers_set(), 0, "{mode:?} on {tasks}");
            };
            let before = common::threads(Some("rift-task"));
            no_growth(run, &format!("{mode:?} on {tasks} at the step limit"));
            no_thread_left(before, "the step limit while tasks wait in a select");
            every_stack_unmapped("the step limit while tasks wait in a select");
        }
    }
}

/// A host that panics at `print`. The run keeps the times itself, as with `LiveHost`.
struct Panics;

impl Host for Panics {
    fn effect(
        &mut self,
        _task: &rift::tasks::TaskId,
        name: &str,
        _args: &[Value],
    ) -> Result<Value, String> {
        match name {
            "print" => panic!("the host cannot perform {name}"),
            _ => Ok(Value::Unit),
        }
    }

    fn sockets(&self) -> rift::host::Sockets {
        rift::host::Sockets::Live { record: false }
    }
}

#[test]
fn a_panic_while_tasks_wait_in_a_select_reaches_the_caller_and_leaves_nothing() {
    let _s = serial();
    let src = idle(LONG_MS, "  print(\"waiting\")");
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let panic_once = || {
                let r = common::bounded("a run whose host panics", || {
                    catch_unwind(AssertUnwindSafe(|| {
                        vm::run(
                            &ws,
                            main,
                            Vec::new(),
                            &mut Panics,
                            limits(mode, STEPS, tasks),
                        )
                    }))
                });
                let payload = r.expect_err("the run panics");
                let message = payload.downcast::<String>().map(|m| *m).unwrap_or_default();
                assert_eq!(
                    message, "the host cannot perform print",
                    "{mode:?} on {tasks}"
                );
                assert_eq!(rift::tasks::select_arms_linked(), 0, "{mode:?} on {tasks}");
            };
            let before = common::threads(Some("rift-task"));
            no_growth(panic_once, &format!("{mode:?} on {tasks} after a panic"));
            no_thread_left(before, "a panic while tasks wait in a select");
            every_stack_unmapped("a panic while tasks wait in a select");
        }
    }
}

#[test]
fn a_run_whose_entry_returned_goes_on_until_the_time_of_a_select_ends() {
    let _s = serial();
    let src = program(
        "function late(c: Channel<I64>) -> Unit
effects { io, clock }
{
  select {
    receive<I64>(c) as _ => print(\"a value\")
    after 40 => print(\"late\")
  }
}

function main() -> Unit
effects { io, clock }
{
  const c = channel<I64>(1)
  const t = spawn late(c)
  print(\"main ends\")
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    for mode in MODES {
        for tasks in TASKS {
            let (out, error, trace, _) = record(&ws, mode, tasks);
            assert_eq!(
                (out.as_str(), &error),
                ("main ends\nlate\n", &None),
                "{mode:?} on {tasks}"
            );
            for replay_tasks in [1, 8] {
                assert_eq!(
                    replay_on(&ws, mode, replay_tasks, &trace),
                    Ok((out.clone(), None)),
                    "{mode:?} on {tasks}, replayed on {replay_tasks}"
                );
            }
        }
    }
}

#[test]
fn a_select_waits_for_a_task_that_has_not_started_without_running_it_itself() {
    let _s = serial();
    let src = program(
        "function work(go: Channel<I64>, name: Text) -> I64
effects { io }
{
  print(name + \" starts\")
  const _ = receive<I64>(go)
  print(name + \" ends\")
  return 5
}

function main() -> Unit
effects { io }
{
  const go = channel<I64>(1)
  const other = channel<I64>(1)
  const t = spawn work(go, \"t\")
  // The task cannot finish: `otherwise` is taken, and the select does not run the
  // task in its own frames. On one thread the task gets a turn first, and starts.
  select {
    wait<I64>(t) as r => print(\"waited \" + text_of_int(r))
    otherwise => print(\"not finished\")
  }
  send<I64>(go, 1)
  // The select waits for the task or the channel: the task runs as a task of its own.
  select {
    receive<I64>(other) as _ => print(\"a value\")
    wait<I64>(t) as r => print(\"waited \" + text_of_int(r))
  }
  // A task a select waits for can be waited for again, and by a `wait` alone.
  select {
    wait<I64>(t) as r => print(\"again \" + text_of_int(r))
  }
  print(text_of_int(wait<I64>(t)))
  // Two selects wait for one task that has not started.
  const go2 = channel<I64>(1)
  const u = spawn work(go2, \"u\")
  const v = spawn watch(u, other)
  send<I64>(go2, 1)
  const first = select {
    wait<I64>(u) as r => r
    receive<I64>(other) as _ => 0
  }
  print(text_of_int(first + wait<I64>(v)))
}

function watch(u: Task<I64>, other: Channel<I64>) -> I64 {
  return select {
    receive<I64>(other) as _ => 0
    wait<I64>(u) as r => r * 10
  }
}
",
    );
    let o = agree_src(&src);
    assert_eq!(o.result, Ok("Unit".into()), "{}", o.output);
    // On one thread the order is the program's.
    assert_eq!(
        o.output,
        "t starts\nnot finished\nt ends\nwaited 5\nagain 5\n5\nu starts\nu ends\n55\n"
    );
}

/// A frame of an error: its function, and its line and column.
type Frame = (String, Option<(u32, u32)>);

/// The message and the frames of the error that stops `main` of `src`, the same in every
/// mode and on every thread count.
fn error_of(src: &str) -> (String, Vec<Frame>) {
    let o = agree_src(src);
    let f = o.result.expect_err("the program stops");
    (f.message, f.frames)
}

#[test]
fn a_send_arm_to_a_closed_channel_and_a_wait_arm_for_a_task_that_failed_stop_the_program_at_the_arm()
 {
    let _s = serial();
    let closed = program(
        "function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  const d = channel<I64>(1)
  close<I64>(d)
  select {
    receive<I64>(c) as _ => print(\"c\")
    send<I64>(d, 1 + 2) => print(\"sent\")
  }
}
",
    );
    let (message, frames) = error_of(&closed);
    assert_eq!(message, "send to a closed channel");
    assert_eq!(
        frames,
        [(
            "t.main".to_string(),
            Some(position(&closed, "send<I64>(d, 1 + 2)", 0))
        )]
    );
    // A send arm whose channel closes while the select waits.
    let closes = program(
        "function closer(d: Channel<I64>, go: Channel<I64>) -> I64 {
  const _ = receive<I64>(go)
  close<I64>(d)
  return 0
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  const d = channel<I64>(1)
  const go = channel<I64>(1)
  send<I64>(d, 0)
  const t = spawn closer(d, go)
  send<I64>(go, 1)
  select {
    receive<I64>(c) as _ => print(\"c\")
    send<I64>(d, 1) => print(\"sent\")
  }
}
",
    );
    let (message, frames) = error_of(&closes);
    assert_eq!(message, "send to a closed channel");
    assert_eq!(
        frames[0],
        (
            "t.main".to_string(),
            Some(position(&closes, "send<I64>(d, 1)", 0))
        )
    );
    // An earlier arm that can go on is taken, and the closed channel stops nothing.
    let earlier = closed.replace(
        "const c = channel<I64>(1)",
        "const c = channel<I64>(1)\n  send<I64>(c, 4)",
    );
    assert_eq!(output(&earlier), "c\n");
    let failed = program(
        "function fails(n: I64) -> I64 {
  return 10 / n
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  const t = spawn fails(0)
  select {
    receive<I64>(c) as _ => print(\"c\")
    wait<I64>(t) as r => print(text_of_int(r))
  }
}
",
    );
    let (message, frames) = error_of(&failed);
    assert_eq!(message, "division by zero");
    assert_eq!(
        frames,
        [
            ("t.fails".to_string(), Some(position(&failed, "10 / n", 0))),
            (
                "t.main".to_string(),
                Some(position(&failed, "spawn fails(0)", 0))
            ),
            (
                "t.main".to_string(),
                Some(position(&failed, "wait<I64>(t) as r", 0))
            ),
        ]
    );
}

#[test]
fn break_continue_and_return_leave_the_arm_of_a_select_statement_and_a_select_nests_in_an_arm() {
    let _s = serial();
    let src = program(
        "function drain(c: Channel<I64>, stop: Channel<Text>) -> Text
effects { io }
{
  var sum = 0
  while true {
    select {
      receive<Text>(stop) as why => {
        match why {
          Some(text) => {
            return text + \" at \" + text_of_int(sum)
          }
          None => {
            break
          }
        }
      }
      receive<I64>(c) as got => {
        match got {
          Some(v) => {
            if v % 2 == 0 {
              continue
            }
            sum = sum + v
          }
          None => {
            print(\"numbers closed\")
            select {
              receive<Text>(stop) as why => {
                match why {
                  Some(text) => {
                    return \"then \" + text
                  }
                  None => {
                    break
                  }
                }
              }
              otherwise => {
                return \"nothing more at \" + text_of_int(sum)
              }
            }
          }
        }
      }
    }
  }
  return \"stop closed at \" + text_of_int(sum)
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(8)
  const stop = channel<Text>(1)
  for i in list_range(1, 6) {
    send<I64>(c, i)
  }
  close<I64>(c)
  print(drain(c, stop))
  const d = channel<I64>(8)
  send<I64>(d, 3)
  send<Text>(stop, \"told\")
  print(drain(d, stop))
  close<Text>(stop)
  print(drain(d, stop))
}
",
    );
    assert_eq!(
        output(&src),
        "numbers closed\nnothing more at 9\ntold at 0\nstop closed at 0\n"
    );
}

#[test]
fn function_values_written_in_the_heads_and_the_bodies_of_a_select_are_numbered_as_in_bytecode() {
    let _s = serial();
    let src = program(
        "function apply(f: fn(I64) -> I64, x: I64) -> I64 {
  return f(x)
}

function main() -> Unit
effects { io }
{
  const fs = channel<fn(I64) -> I64>(2)
  const out = channel<I64>(4)
  const k = 3
  select {
    send<fn(I64) -> I64>(fs, fn(x: I64) -> I64 { return x + k }) => {
      const g = fn(x: I64) -> I64 { return x * 2 }
      print(text_of_int(apply(g, 10)))
      const n = select {
        send<I64>(out, apply(fn(x: I64) -> I64 { return x - 1 }, 5)) => apply(fn(x: I64) -> I64 { return x * x }, 4)
        otherwise => apply(fn(x: I64) -> I64 { return 0 - x }, 4)
      }
      print(text_of_int(n))
    }
    send<I64>(out, apply(fn(x: I64) -> I64 { return x - 100 }, 5)) => {
      print(\"second\")
    }
  }
  select {
    receive<fn(I64) -> I64>(fs) as got => {
      match got {
        Some(f) => {
          print(text_of_int(f(41)))
        }
        None => {
          print(\"closed\")
        }
      }
    }
  }
  select {
    receive<I64>(out) as got => {
      match got {
        Some(v) => {
          print(text_of_int(v))
        }
        None => {
          print(\"closed\")
        }
      }
    }
  }
}
",
    );
    assert_eq!(output(&src), "20\n16\n44\n4\n");
}

#[test]
fn every_step_limit_stops_a_program_of_selects_at_the_same_place_in_every_mode() {
    let _s = serial();
    let src = program(&format!(
        "{FIVE}
function echo(from: Channel<I64>, to: Channel<I64>) -> I64 {{
  var n = 0
  var going = true
  while going {{
    select {{
      receive<I64>(from) as got => {{
        match got {{
          Some(v) => {{
            send<I64>(to, v + 1)
            n = n + 1
          }}
          None => {{
            going = false
          }}
        }}
      }}
    }}
  }}
  return n
}}

function main() -> Unit
effects {{ io }}
{{
  const a = channel<I64>(1)
  const b = channel<I64>(1)
  const e = spawn echo(a, b)
  const t = spawn five()
  var sum = 0
  var i = 0
  var got = 0
  while i < 6 {{
    select {{
      send<I64>(a, i) => {{
        i = i + 1
      }}
      receive<I64>(b) as v => {{
        match v {{
          Some(x) => {{
            sum = sum + x
            got = got + 1
          }}
          None => {{
            sum = 0 - 1
          }}
        }}
      }}
    }}
  }}
  close<I64>(a)
  while got < 6 {{
    match receive<I64>(b) {{
      Some(x) => {{
        sum = sum + x
        got = got + 1
      }}
      None => {{
        got = 6
      }}
    }}
  }}
  const r = select {{
    wait<I64>(t) as r => r
    otherwise => 0
  }}
  print(text_of_int(sum + r + wait<I64>(e)))
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    let (whole, _) = run_entry(&ws, main, Vec::new(), Native::Off, STEPS);
    assert_eq!(whole.result, Ok("Unit".into()), "{}", whole.output);
    assert!(whole.steps > 20, "{}", whole.steps);
    for limit in 1..=whole.steps + 2 {
        let (off, _) = run_entry(&ws, main, Vec::new(), Native::Off, Some(limit));
        for mode in [Native::Tir, Native::Typed] {
            let (o, _) = run_entry(&ws, main, Vec::new(), mode, Some(limit));
            assert_eq!(off, o, "{mode:?} at {limit} steps");
        }
        assert_eq!(by_step_limit(&off), limit < whole.steps, "{limit}");
    }
    assert_eq!(rift::tasks::select_arms_linked(), 0);
}

/// The diagnostics of `body` in a module: each code and message.
fn refused(body: &str) -> Vec<(&'static str, String)> {
    common::diags(&program(body))
        .into_iter()
        .map(|d| (d.code, d.message))
        .collect()
}

/// A `main` whose body is one select with `arms`, over the channels `c` and `d` of `I64`
/// and the task `t` of `I64`, with the effects written.
fn selecting(effects: &str, arms: &str) -> String {
    format!(
        "{FIVE}
function main() -> Unit
effects {{ {effects} }}
{{
  const c = channel<I64>(1)
  const d = channel<I64>(1)
  const t = spawn five()
  select {{
{arms}
  }}
  const _ = wait<I64>(t)
}}
"
    )
}

#[test]
fn a_select_the_checker_refuses_says_why() {
    let _s = serial();
    let arm = "an arm of `select` is `receive<T>(channel)`, `send<T>(channel, value)`, `wait<T>(task)`, `net_accept(listener)`, `net_read(conn, max)`, `udp_recv(socket, max)`, `after MS`, or `otherwise`";
    let cases: Vec<(String, &str, String)> = vec![
        (
            selecting(
                "io, clock",
                "    after 5 => print(\"a\")\n    receive<I64>(c) as _ => print(\"c\")\n    after 6 => print(\"b\")",
            ),
            "SEL002",
            "a `select` has one `after` arm at most".into(),
        ),
        (
            selecting(
                "io",
                "    otherwise => print(\"a\")\n    otherwise => print(\"b\")",
            ),
            "SEL002",
            "a `select` has one `otherwise` arm at most".into(),
        ),
        (
            selecting(
                "io, clock",
                "    receive<I64>(c) as _ => print(\"c\")\n    after 5 => print(\"a\")\n    otherwise => print(\"b\")",
            ),
            "SEL002",
            "a `select` has `after` or `otherwise`, not both: `otherwise` never waits, so the time of `after` would never end".into(),
        ),
        (
            selecting("io", "    close<I64>(c) => print(\"closed\")"),
            "SEL001",
            arm.into(),
        ),
        (
            selecting("io", "    five() => print(\"five\")"),
            "SEL001",
            arm.into(),
        ),
        (
            selecting("io", "    c => print(\"c\")"),
            "SEL001",
            arm.into(),
        ),
        (
            selecting("io", "    1 + 2 => print(\"three\")"),
            "SEL001",
            arm.into(),
        ),
        (
            selecting("io", "    send<I64>(c, 1) as sent => print(\"sent\")"),
            "SEL003",
            "`as` names the result of a `receive`, `wait`, `net_accept`, `net_read`, or `udp_recv`; a `send` has none".into(),
        ),
        (
            selecting("io, clock", "    after 5 as time => print(\"late\")"),
            "SEL003",
            "`as` names the result of a `receive`, `wait`, `net_accept`, `net_read`, or `udp_recv`; `after` has none".into(),
        ),
        (
            selecting("io", "    otherwise as nothing => print(\"none\")"),
            "SEL003",
            "`as` names the result of a `receive`, `wait`, `net_accept`, `net_read`, or `udp_recv`; `otherwise` has none".into(),
        ),
        (
            selecting("io", ""),
            "SEL004",
            "this `select` has no arm; it would wait for nothing".into(),
        ),
        (
            selecting(
                "io",
                "    receive<I64>(c) as _ => print(\"c\")\n    after 5 => print(\"late\")",
            ),
            "EFF001",
            "`after` uses effect `clock`, which `main` does not declare".into(),
        ),
        (
            selecting(
                "io, clock",
                "    receive<I64>(c) as _ => print(\"c\")\n    after \"soon\" => print(\"late\")",
            ),
            "TYP001",
            "expected `I64`, found `Text`".into(),
        ),
    ];
    for (src, code, message) in cases {
        let found = refused(&src);
        assert!(
            found.iter().any(|(c, m)| *c == code && *m == message),
            "{src}\nwanted {code}: {message}\nfound {found:#?}"
        );
        assert_eq!(found.len(), 1, "{src}\n{found:#?}");
    }
    // The arms of a select used as a value have one type.
    let value = |arms: &str| {
        format!(
            "function main() -> Unit
effects {{ io, clock }}
{{
  const c = channel<I64>(1)
  const d = channel<Text>(1)
  const x = select {{
{arms}
  }}
  print(text_of_int(list_length<I64>([x])))
}}
"
        )
    };
    let found = refused(&value(
        "    receive<I64>(c) as _ => 1\n    receive<Text>(d) as _ => \"two\"",
    ));
    assert_eq!(
        found.iter().map(|d| d.0).collect::<Vec<_>>(),
        ["TYP001"],
        "{found:#?}"
    );
    assert_eq!(found[0].1, "expected `I64`, found `Text`");
    let found = refused(&value(
        "    receive<I64>(c) as _ => 1\n    otherwise => {\n      var n = 0\n      n = n + 1\n    }",
    ));
    assert_eq!(
        found,
        [(
            "TYP001",
            "arm 2 ends in a statement, so it gives no value; end it with the `I64` value it gives"
                .to_string()
        )]
    );
    // A `break` cannot leave the block of an arm used as a value.
    let found = refused(
        "function main() -> Unit {
  const c = channel<I64>(1)
  var n = 0
  while n < 3 {
    n = n + select {
      receive<I64>(c) as _ => {
        break
      }
      otherwise => 1
    }
  }
}
",
    );
    assert_eq!(
        found.first(),
        Some(&(
            "LOP001",
            "`break` cannot leave the block of an arm or a branch used as a value; it affects only loops inside the block"
                .to_string()
        )),
        "{found:#?}"
    );
    // The result of an arm is the type its name gets.
    let found = refused(
        "function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  select {
    receive<I64>(c) as got => print(text_of_int(got))
  }
}
",
    );
    assert_eq!(
        found,
        [("TYP001", "expected `I64`, found `Option<I64>`".to_string())]
    );
    // A name that is never read is a lint, as for any other name.
    let found = refused(
        "function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  send<I64>(c, 1)
  select {
    receive<I64>(c) as got => print(\"c\")
  }
}
",
    );
    assert_eq!(found, [("LNT001", "`got` is never used".to_string())]);
    // `select` is a keyword; `after`, `otherwise`, and `as` are names anywhere else.
    let names = program(
        "function main() -> Unit
effects { io }
{
  const after = 1
  const otherwise = 2
  const as = 3
  print(text_of_int(after + otherwise + as))
}
",
    );
    assert_eq!(common::codes(&names), Vec::<&str>::new());
    let keyword = program(
        "function main() -> Unit {
  const select = 1
}
",
    );
    assert_eq!(common::codes(&keyword), ["SYN001"]);
}

#[test]
fn the_formatter_lays_a_select_out_and_is_stable() {
    let _s = serial();
    let src = "function f(asks:Channel<Ask>,out:Channel<I64>,t:Task<I64>)->Unit\neffects {io,clock}\n{\nvar sent=0\nselect{\nreceive < Ask > (asks)  as  got=>{\nserve(got)\n}\n  send<I64>( out,sent )=>{\nsent=sent+1\n}\nwait<I64>(t)as r=>{\nprint(text_of_int(r))\n}\nafter   500=>{\nprint(\"idle\")\n}\n}\nconst x=select{\nreceive<I64>(out) as v=>1\notherwise=>0\n}\n}";
    let want = "function f(asks: Channel<Ask>, out: Channel<I64>, t: Task<I64>) -> Unit\neffects { io, clock }\n{\n  var sent = 0\n  select {\n    receive<Ask>(asks) as got => {\n      serve(got)\n    }\n    send<I64>(out, sent) => {\n      sent = sent + 1\n    }\n    wait<I64>(t) as r => {\n      print(text_of_int(r))\n    }\n    after 500 => {\n      print(\"idle\")\n    }\n  }\n  const x = select {\n    receive<I64>(out) as v => 1\n    otherwise => 0\n  }\n}";
    assert_eq!(rift::format::format_chunk(src), want);
    assert_eq!(rift::format::format_chunk(want), want);
}

// The review of plan 095.

#[test]
fn after_starts_the_time_arm_whatever_its_time_starts_with_and_is_a_name_elsewhere() {
    let _s = serial();
    let src = program(
        "function after(x: I64) -> I64 {
  return x + 1
}

function main() -> Unit
effects { io, clock }
{
  const c = channel<I64>(1)
  const a = 1
  const b = 2
  select {
    receive<I64>(c) as _ => print(\"value\")
    after (5) => print(\"first\")
  }
  select {
    receive<I64>(c) as _ => print(\"value\")
    after (a + b) * 2 => print(\"second\")
  }
  const after_all = after(41)
  print(text_of_int(after_all))
  select {
    otherwise => print(text_of_int(after(1)))
  }
}
",
    );
    assert_eq!(output(&src), "first\nsecond\n42\n2\n");
    // The formatter keeps the time arm apart from a call.
    assert_eq!(rift::format::format_file(&src), src);
    let tight = src
        .replace("after (5)", "after(5)")
        .replace("after (a + b)", "after(a+b)");
    assert_ne!(tight, src);
    assert_eq!(rift::format::format_file(&tight), src);
}

/// Eight tasks wait in a select on `a` (`#1`). `main` sends a value for each, which
/// wakes each, and then does `last` without waiting.
fn woken_then(last: &str) -> String {
    program(&format!(
        "function waiter(a: Channel<I64>, never: Channel<I64>, ready: Channel<I64>) -> I64 {{
  send<I64>(ready, 1)
  return select {{
    receive<I64>(a) as _ => 1
    receive<I64>(never) as _ => 2
  }}
}}

function main() -> Unit
effects {{ io }}
{{
  const a = channel<I64>(8)
  const never = channel<I64>(1)
  const ready = channel<I64>(8)
  var ts: List<Task<I64>> = []
  for _ in list_range(0, 8) {{
    ts = list_push<Task<I64>>(ts, spawn waiter(a, never, ready))
  }}
  for _ in list_range(0, 8) {{
    const _ = receive<I64>(ready)
  }}
  for i in list_range(0, 8) {{
    send<I64>(a, i)
  }}
{last}
}}
"
    ))
}

/// A host that notes each channel operation the run tells it of, and panics at `print`.
struct Notes(std::sync::Arc<Mutex<Vec<String>>>);

impl Host for Notes {
    fn effect(
        &mut self,
        _task: &rift::tasks::TaskId,
        name: &str,
        _args: &[Value],
    ) -> Result<Value, String> {
        match name {
            "print" => panic!("the host cannot perform {name}"),
            _ => Ok(Value::Unit),
        }
    }

    fn orders_channels(&self) -> bool {
        true
    }

    fn channel_done(
        &mut self,
        _task: &rift::tasks::TaskId,
        channel: &rift::channel::ChannelId,
        kind: rift::channel::Kind,
        _n: u64,
    ) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.push(format!("{channel} {}", kind.name()));
    }

    fn sockets(&self) -> rift::host::Sockets {
        rift::host::Sockets::Live { record: false }
    }
}

#[test]
fn a_select_that_a_stop_wakes_takes_no_arm_and_writes_no_line_though_an_arm_can_go_on() {
    let _s = serial();
    // The step limit: `main` counts to it after its sends.
    let spins = woken_then("  var i = 0\n  while i >= 0 {\n    i = i + 1\n  }");
    let ws = workspace(&[("t.rift", &spins)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in [1, 8] {
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, true);
            let (r, _) = common::bounded("a run that stops at the step limit", || {
                let limits = limits(mode, Some(20_000), tasks);
                vm::run_with_stats(&ws, main, Vec::new(), &mut host, limits)
            });
            let trace = trace_of(host.recorded.take().unwrap(), &r);
            drop(host);
            let message = r.expect_err("the run stops").message;
            assert!(
                message.starts_with("the program ran more than"),
                "{mode:?} on {tasks}: {message}"
            );
            let lines = |op: &str| {
                let of = format!("\"channel\":\"#1\",\"op\":\"{op}\"");
                trace.lines().filter(|l| l.contains(&of)).count()
            };
            assert_eq!(lines("send"), 8, "{mode:?} on {tasks}:\n{trace}");
            // On one thread no waiter ran between its wakeup and the stop: none took
            // its arm after the stop. On more, a waiter that ran before the stop did.
            if tasks == 1 {
                assert_eq!(lines("receive"), 0, "{mode:?}:\n{trace}");
            }
            assert_eq!(rift::tasks::select_arms_linked(), 0, "{mode:?} on {tasks}");
        }
    }
    // A panic: `main` prints after its sends, and the host panics.
    let prints = woken_then("  print(\"sent\")");
    let ws = workspace(&[("t.rift", &prints)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in [1, 8] {
            let notes = std::sync::Arc::new(Mutex::new(Vec::new()));
            let r = common::bounded("a run whose host panics", || {
                catch_unwind(AssertUnwindSafe(|| {
                    let mut host = Notes(notes.clone());
                    vm::run(&ws, main, Vec::new(), &mut host, limits(mode, STEPS, tasks))
                }))
            });
            assert!(r.is_err(), "{mode:?} on {tasks}: the run panics");
            let all = notes.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let count = |line: &str| all.iter().filter(|l| *l == line).count();
            assert_eq!(count("#1 send"), 8, "{mode:?} on {tasks}: {all:?}");
            if tasks == 1 {
                assert_eq!(count("#1 receive"), 0, "{mode:?}: {all:?}");
            }
            assert_eq!(rift::tasks::select_arms_linked(), 0, "{mode:?} on {tasks}");
        }
    }
    every_stack_unmapped("a stop that wakes selects whose arm can go on");
}

/// Runs `main` of `src` in every mode on one thread and, `rounds` times, on 8: each run
/// ends with `Unit`, and `check` holds for what it printed and the number of threads.
fn under_load(src: &str, rounds: usize, check: impl Fn(&str, usize) -> bool) {
    let src = program(src);
    let ws = workspace(&[("t.rift", &src)]);
    assert_every_function_lowers(&ws, &src);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for (tasks, rounds) in [(1, 1), (8, rounds)] {
            for round in 0..rounds {
                let what = format!("{mode:?} on {tasks}, round {round}");
                let (o, _) = common::bounded("a run of selects under load", || {
                    run_entry_tasks(&ws, main, Vec::new(), mode, STEPS, tasks)
                });
                assert_eq!(o.result, Ok("Unit".into()), "{what}: {}", o.output);
                assert!(check(&o.output, tasks), "{what}: {}", o.output);
                assert_eq!(rift::tasks::select_arms_linked(), 0, "{what}");
                assert_eq!(rift::poller::timers_set(), 0, "{what}");
            }
        }
    }
}

#[test]
fn a_loop_of_selects_that_never_wait_lets_the_tasks_it_polls_run_on_one_thread() {
    let _s = serial();
    // A `wait` arm for a task whose job is queued: on one thread the job runs when the
    // select gives it a turn, before the first `otherwise`.
    under_load(
        "function five() -> I64 {
  return 5
}

function main() -> Unit
effects { io }
{
  const t = spawn five()
  var misses = 0
  var going = true
  while going {
    select {
      wait<I64>(t) as r => {
        print(text_of_int(r))
        going = false
      }
      otherwise => {
        misses = misses + 1
      }
    }
  }
  if misses == 0 {
    print(\"no miss\")
  }
}
",
        10,
        |out, tasks| match tasks {
            1 => out == "5\nno miss\n",
            _ => out.starts_with("5\n"),
        },
    );
    // A `receive` arm against a feeder that fills a small channel and waits: each
    // `otherwise` on one thread comes after the feeder had its turn.
    under_load(
        "function feed(c: Channel<I64>, n: I64) -> I64 {
  var i = 0
  while i < n {
    send<I64>(c, i)
    i = i + 1
  }
  close<I64>(c)
  return n
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(2)
  const f = spawn feed(c, 50)
  var sum = 0
  var going = true
  while going {
    select {
      receive<I64>(c) as v => {
        match v {
          Some(x) => {
            sum = sum + x
          }
          None => {
            going = false
          }
        }
      }
      otherwise => {}
    }
  }
  print(text_of_int(sum + wait<I64>(f)))
}
",
        10,
        |out, _| out == "1275\n",
    );
    // An `after` whose time is over when the select starts, with a real clock.
    under_load(
        "function five() -> I64 {
  return 5
}

function main() -> Unit
effects { io, clock }
{
  const t = spawn five()
  var going = true
  while going {
    select {
      wait<I64>(t) as r => {
        print(text_of_int(r))
        going = false
      }
      after 0 => {}
    }
  }
}
",
        10,
        |out, _| out == "5\n",
    );
}

#[test]
fn a_recording_of_selects_that_never_wait_replays_on_one_and_on_eight_threads() {
    let _s = serial();
    let src = program(
        "function feed(c: Channel<I64>, n: I64) -> I64 {
  var i = 0
  while i < n {
    send<I64>(c, i)
    i = i + 1
  }
  close<I64>(c)
  return n
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(2)
  const f = spawn feed(c, 30)
  var line = \"\"
  var going = true
  while going {
    select {
      receive<I64>(c) as v => {
        match v {
          Some(x) => {
            line = line + text_of_int(x % 10)
          }
          None => {
            going = false
          }
        }
      }
      wait<I64>(f) as _ => {
        line = line + \"w\"
      }
      otherwise => {
        line = line + \".\"
      }
    }
  }
  print(line)
}
",
    );
    replays_everywhere(&src);
}

/// Records `main` of `src` in every mode on 1 and on 8 threads, and replays each
/// recording in every mode on 1 and on 8 threads: every replay prints what the recorded
/// run printed. The runs on one thread print the same in every mode.
fn replays_everywhere(src: &str) {
    let ws = workspace(&[("t.rift", src)]);
    let mut on_one: Option<String> = None;
    for mode in MODES {
        for recorded_on in [1, 8] {
            let (out, error, trace, _) =
                common::bounded("a recording", || record(&ws, mode, recorded_on));
            assert_eq!(error, None, "{mode:?} on {recorded_on}: {out}");
            // One thread takes the arms in one order, in every mode.
            if recorded_on == 1 {
                match &on_one {
                    Some(first) => assert_eq!(&out, first, "{mode:?}"),
                    None => on_one = Some(out.clone()),
                }
            }
            for replayed_in in MODES {
                for tasks in [1, 8] {
                    let got =
                        common::bounded("a replay", || replay_on(&ws, replayed_in, tasks, &trace));
                    let what = format!(
                        "recorded in {mode:?} on {recorded_on}, replayed in {replayed_in:?} on {tasks}"
                    );
                    assert_eq!(got, Ok((out.clone(), None)), "{what}\n{trace}");
                }
            }
        }
    }
}

#[test]
fn a_close_wakes_every_select_that_waits_on_the_channel() {
    let _s = serial();
    under_load(
        "function watch(c: Channel<I64>, never: Channel<I64>, ready: Channel<I64>) -> I64 {
  send<I64>(ready, 1)
  var got = 0
  select {
    receive<I64>(never) as _ => {
      got = 1000
    }
    receive<I64>(c) as v => {
      match v {
        Some(_) => {
          got = 100
        }
        None => {
          got = 1
        }
      }
    }
  }
  return got
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  const never = channel<I64>(1)
  const ready = channel<I64>(12)
  var ts: List<Task<I64>> = []
  for _ in list_range(0, 12) {
    ts = list_push<Task<I64>>(ts, spawn watch(c, never, ready))
  }
  for _ in list_range(0, 12) {
    const _ = receive<I64>(ready)
  }
  close<I64>(c)
  var sum = 0
  for t in ts {
    sum = sum + wait<I64>(t)
  }
  print(text_of_int(sum))
}
",
        30,
        |out, _| out == "12\n",
    );
}

#[test]
fn selects_and_plain_waiters_on_one_channel_lose_no_value_and_no_wakeup() {
    let _s = serial();
    under_load(
        "function plain_send(c: Channel<I64>, from: I64, n: I64) -> I64 {
  var i = 0
  var sum = 0
  while i < n {
    send<I64>(c, from + i)
    sum = sum + from + i
    i = i + 1
  }
  return sum
}

function select_send(c: Channel<I64>, idle: Channel<I64>, from: I64, n: I64) -> I64 {
  var i = 0
  var sum = 0
  while i < n {
    select {
      receive<I64>(idle) as _ => {}
      send<I64>(c, from + i) => {
        sum = sum + from + i
        i = i + 1
      }
    }
  }
  return sum
}

function plain_receive(c: Channel<I64>) -> I64 {
  var sum = 0
  var going = true
  while going {
    match receive<I64>(c) {
      Some(x) => {
        sum = sum + x
      }
      None => {
        going = false
      }
    }
  }
  return sum
}

function select_receive(c: Channel<I64>, idle: Channel<I64>) -> I64 {
  var sum = 0
  var going = true
  while going {
    select {
      receive<I64>(idle) as _ => {}
      receive<I64>(c) as v => {
        match v {
          Some(x) => {
            sum = sum + x
          }
          None => {
            going = false
          }
        }
      }
    }
  }
  return sum
}

function timed_receive(c: Channel<I64>) -> I64
effects { clock }
{
  var sum = 0
  var going = true
  while going {
    match receive_within<I64>(c, 3600000) {
      Ok(v) => {
        match v {
          Some(x) => {
            sum = sum + x
          }
          None => {
            going = false
          }
        }
      }
      Err(_) => {
        going = false
      }
    }
  }
  return sum
}

function main() -> Unit
effects { io, clock }
{
  const c = channel<I64>(1)
  const idle = channel<I64>(1)
  var senders: List<Task<I64>> = []
  var receivers: List<Task<I64>> = []
  for k in list_range(0, 2) {
    senders = list_push<Task<I64>>(senders, spawn plain_send(c, k * 1000, 300))
    senders = list_push<Task<I64>>(senders, spawn select_send(c, idle, 5000 + k * 1000, 300))
    receivers = list_push<Task<I64>>(receivers, spawn plain_receive(c))
    receivers = list_push<Task<I64>>(receivers, spawn select_receive(c, idle))
    receivers = list_push<Task<I64>>(receivers, spawn timed_receive(c))
  }
  var sent = 0
  for t in senders {
    sent = sent + wait<I64>(t)
  }
  close<I64>(c)
  var got = 0
  for t in receivers {
    got = got + wait<I64>(t)
  }
  print(text_of_int(sent - got) + \" \" + text_of_int(sent))
}
",
        20,
        |out, _| out == "0 3779400\n",
    );
}

#[test]
fn selects_that_wait_for_one_task_all_see_it_finish_while_other_arms_wake_them() {
    let _s = serial();
    under_load(
        "function slow(go: Channel<I64>) -> I64 {
  const _ = receive<I64>(go)
  return 5
}

function watcher(t: Task<I64>, tick: Channel<I64>, ready: Channel<I64>) -> I64 {
  send<I64>(ready, 1)
  var r = 0
  var going = true
  while going {
    select {
      receive<I64>(tick) as _ => {}
      wait<I64>(t) as got => {
        r = got
        going = false
      }
    }
  }
  return r
}

function main() -> Unit
effects { io }
{
  const go = channel<I64>(1)
  const tick = channel<I64>(12)
  const ready = channel<I64>(12)
  const t = spawn slow(go)
  var ts: List<Task<I64>> = []
  for _ in list_range(0, 12) {
    ts = list_push<Task<I64>>(ts, spawn watcher(t, tick, ready))
  }
  for _ in list_range(0, 12) {
    const _ = receive<I64>(ready)
  }
  for i in list_range(0, 12) {
    send<I64>(tick, i)
  }
  send<I64>(go, 1)
  for i in list_range(0, 12) {
    select {
      send<I64>(tick, i) => {}
      otherwise => {}
    }
  }
  var sum = 0
  for w in ts {
    sum = sum + wait<I64>(w)
  }
  print(text_of_int(sum + wait<I64>(t)))
}
",
        30,
        |out, _| out == "65\n",
    );
}

#[test]
fn a_short_after_against_a_busy_channel_loses_no_value_and_leaves_no_timer() {
    let _s = serial();
    under_load(
        "function feed(c: Channel<I64>, n: I64) -> I64 {
  var i = 0
  while i < n {
    send<I64>(c, i)
    i = i + 1
  }
  close<I64>(c)
  return n
}

function take(c: Channel<I64>) -> I64
effects { clock }
{
  var sum = 0
  var going = true
  while going {
    select {
      receive<I64>(c) as v => {
        match v {
          Some(x) => {
            sum = sum + x
          }
          None => {
            going = false
          }
        }
      }
      after 1 => {}
    }
  }
  return sum
}

function main() -> Unit
effects { io, clock }
{
  const c = channel<I64>(2)
  const f = spawn feed(c, 3000)
  var ts: List<Task<I64>> = []
  for _ in list_range(0, 4) {
    ts = list_push<Task<I64>>(ts, spawn take(c))
  }
  var sum = 0
  for t in ts {
    sum = sum + wait<I64>(t)
  }
  print(text_of_int(sum) + \" \" + text_of_int(wait<I64>(f)))
}
",
        10,
        |out, _| out == "4498500 3000\n",
    );
}

#[test]
fn receive_and_send_arms_on_the_same_channel_in_one_select_keep_the_count_of_its_values() {
    let _s = serial();
    under_load(
        "function both(c: Channel<I64>, n: I64) -> I64 {
  var k = 0
  var net = 0
  while k < n {
    select {
      receive<I64>(c) as _ => {
        net = net - 1
      }
      send<I64>(c, k) => {
        net = net + 1
      }
    }
    k = k + 1
  }
  return net
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(4)
  var ts: List<Task<I64>> = []
  for _ in list_range(0, 8) {
    ts = list_push<Task<I64>>(ts, spawn both(c, 2000))
  }
  var net = 0
  for t in ts {
    net = net + wait<I64>(t)
  }
  close<I64>(c)
  var left = 0
  var going = true
  while going {
    match receive<I64>(c) {
      Some(_) => {
        left = left + 1
      }
      None => {
        going = false
      }
    }
  }
  print(text_of_int(net - left))
}
",
        20,
        |out, _| out == "0\n",
    );
}

#[test]
fn a_stop_while_the_carrier_of_a_task_a_select_waits_for_is_queued_leaves_nothing() {
    let _s = serial();
    // On one thread: `watch` runs first, spawns `t`, and waits for it in a select, so
    // the job of `t` goes to the end of the queue in a carrier, behind `hog`, which
    // counts to the step limit.
    let src = program(
        "function spin() -> I64 {
  var i = 0
  while i >= 0 {
    i = i + 1
  }
  return i
}

function watch(never: Channel<I64>) -> I64 {
  const t = spawn spin()
  return select {
    receive<I64>(never) as _ => 0
    wait<I64>(t) as r => r
  }
}

function main() -> Unit {
  const never = channel<I64>(1)
  const w = spawn watch(never)
  const hog = spawn spin()
  const _ = receive<I64>(never)
  const _ = wait<I64>(w) + wait<I64>(hog)
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in [1, 8] {
            let run = || {
                let (o, _) = common::bounded("a run that stops at the step limit", || {
                    run_entry_tasks(&ws, main, Vec::new(), mode, Some(20_000), tasks)
                });
                assert!(by_step_limit(&o), "{mode:?} on {tasks}: {:?}", o.result);
                assert_eq!(rift::tasks::select_arms_linked(), 0, "{mode:?} on {tasks}");
            };
            let before = common::threads(Some("rift-task"));
            no_growth(run, &format!("{mode:?} on {tasks} with a carrier queued"));
            no_thread_left(before, "a stop while a carrier is queued");
            every_stack_unmapped("a stop while a carrier is queued");
        }
    }
}

#[test]
fn a_law_with_a_select_runs_and_is_never_proved_by_what_the_select_gave() {
    let _s = serial();
    // The checker takes a `select` in a law as in a function: the law runs on its
    // inputs, and the engine knows nothing of what an arm received, so the verdict is
    // `tried`.
    let src = "module t

law a_select_takes_the_value_sent(x: I64)
{
  const c = channel<I64>(1)
  send<I64>(c, x)
  const got = select {
    receive<I64>(c) as v => v
    otherwise => None
  }
  return got == Some(x)
}

law a_bool_from_a_select_is_not_read_again(x: I64)
{
  const c = channel<I64>(1)
  const empty = select {
    receive<I64>(c) as _ => false
    otherwise => true
  }
  if empty {
    return true
  }
  return x != x
}

law a_return_in_an_arm_is_a_return_of_the_law(x: I64)
{
  const c = channel<I64>(1)
  select {
    receive<I64>(c) as _ => {
      return false
    }
    otherwise => {}
  }
  return x == x
}
";
    let dir = common::TestDir::with_files("select-in-a-law", &[("t.rift", src)]);
    let out = common::bounded("rift check", || {
        std::process::Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["check", "--json"])
            .arg(&dir)
            .output()
            .unwrap()
    });
    let text = String::from_utf8(out.stdout).unwrap();
    let j = json::parse(text.trim()).unwrap();
    assert!(out.status.success(), "{text}");
    assert_eq!(field(&j, "errors"), "0", "{text}");
    let laws = j.get("laws").expect("the laws ran");
    assert_eq!(
        (field(laws, "run"), field(laws, "failed")),
        ("3".to_string(), "0".to_string()),
        "{text}"
    );
    let Some(Json::Array(verdicts)) = j.get("law_verdicts") else {
        panic!("no verdicts: {text}");
    };
    assert_eq!(verdicts.len(), 3, "{text}");
    for v in verdicts {
        assert_eq!(field(v, "verdict"), "tried", "{text}");
        assert_eq!(field(v, "run"), "passed", "{text}");
    }
}

/// A task that gave the others a turn while another task that did so is aside: `main`
/// waits for `echo`, spawns `idle`, and wakes `echo`, which is ready when `main` gives
/// its turn and gives one itself before `main` goes on.
const TWO_TURNS: &str =
    "function echo(ready: Channel<I64>, x: Channel<I64>, y: Channel<I64>) -> I64 {
  send<I64>(ready, 1)
  const _ = receive<I64>(x)
  select {
    receive<I64>(y) as _ => {}
    otherwise => {}
  }
  return 1
}

function idle() -> I64 {
  return 0
}

function main() -> Unit
effects { io }
{
  const ready = channel<I64>(1)
  const x = channel<I64>(1)
  const y = channel<I64>(1)
  const z = channel<I64>(1)
  const b = spawn echo(ready, x, y)
  const _ = receive<I64>(ready)
  const w = spawn idle()
  send<I64>(x, 1)
  select {
    receive<I64>(z) as _ => {}
    otherwise => {}
  }
  print(text_of_int(wait<I64>(b) + wait<I64>(w)))
}
";

/// Two tasks that only poll: `main` until `x` has a value, `poll` five times on a
/// channel that never has one, and then it sends on `x`.
const TWO_POLL: &str = "function poll(never: Channel<I64>, out: Channel<I64>, n: I64) -> I64 {
  var k = 0
  while k < n {
    select {
      receive<I64>(never) as _ => {}
      otherwise => {}
    }
    k = k + 1
  }
  send<I64>(out, 1)
  return k
}

function main() -> Unit
effects { io }
{
  const x = channel<I64>(1)
  const never = channel<I64>(1)
  const b = spawn poll(never, x, 5)
  var going = true
  while going {
    select {
      receive<I64>(x) as _ => {
        going = false
      }
      otherwise => {}
    }
  }
  print(text_of_int(wait<I64>(b)))
}
";

/// Three tasks that only poll, in a chain: `first` polls five times and sends on `y`,
/// `pass` polls `y` until it has a value and sends on `x`, and `main` polls `x`.
const THREE_POLL: &str = "function first(never: Channel<I64>, out: Channel<I64>, n: I64) -> I64 {
  var k = 0
  while k < n {
    select {
      receive<I64>(never) as _ => {}
      otherwise => {}
    }
    k = k + 1
  }
  send<I64>(out, 1)
  return k
}

function pass(from: Channel<I64>, out: Channel<I64>) -> I64 {
  var going = true
  while going {
    select {
      receive<I64>(from) as _ => {
        going = false
      }
      otherwise => {}
    }
  }
  send<I64>(out, 1)
  return 10
}

function main() -> Unit
effects { io }
{
  const x = channel<I64>(1)
  const y = channel<I64>(1)
  const never = channel<I64>(1)
  const b = spawn pass(y, x)
  const c = spawn first(never, y, 5)
  var going = true
  while going {
    select {
      receive<I64>(x) as _ => {
        going = false
      }
      otherwise => {}
    }
  }
  print(text_of_int(wait<I64>(b) + wait<I64>(c)))
}
";

#[test]
fn tasks_that_all_poll_with_otherwise_each_go_on_and_none_is_left_aside() {
    let _s = serial();
    under_load(TWO_TURNS, 10, |out, _| out == "1\n");
    under_load(TWO_POLL, 10, |out, _| out == "5\n");
    under_load(THREE_POLL, 10, |out, _| out == "15\n");
    every_stack_unmapped("tasks that all poll with otherwise");
}

#[test]
fn recordings_of_tasks_that_all_poll_replay_on_one_and_on_eight_threads() {
    let _s = serial();
    for src in [TWO_TURNS, TWO_POLL, THREE_POLL] {
        replays_everywhere(&program(src));
    }
}

#[test]
fn a_name_as_is_the_time_of_an_after_arm_and_a_call_of_after_keeps_its_layout() {
    let _s = serial();
    // `as` is a name anywhere but after the head of an arm: here it is the time.
    let src = program(
        "function after(x: I64) -> I64 {
  return x + 1
}

function main() -> Unit
effects { io, clock }
{
  const c = channel<I64>(1)
  const as = 5
  select {
    receive<I64>(c) as _ => print(\"value\")
    after as => print(\"timed out\")
  }
  const n = select {
    receive<I64>(c) as _ => 0
    otherwise => {
      after(1)
    }
  }
  const m = select {
    receive<I64>(c) as _ => 0
    after (as) => after(2)
  }
  print(text_of_int(n + m))
}
",
    );
    assert_eq!(output(&src), "timed out\n5\n");
    // The formatter writes a space after the `after` of a time arm, which the parser
    // names, and none after the name of a function that a line starts with.
    assert_eq!(rift::format::format_file(&src), src);
    let tight = src.replace("after (as)", "after(as)");
    assert_ne!(tight, src);
    assert_eq!(rift::format::format_file(&tight), src);
    let apart = src.replace("      after(1)", "      after (1)");
    assert_ne!(apart, src);
    assert_eq!(rift::format::format_file(&apart), src);
}

/// Two arms with the same operation on one channel, which has two names so that the
/// checker does not see it (`SEL005`), against feeders on other threads: `main` prints
/// which arm took each value.
const TWO_ARMS_ONE_CHANNEL: &str = "function feed(c: Channel<I64>, n: I64) -> I64 {
  var i = 0
  while i < n {
    send<I64>(c, i)
    i = i + 1
  }
  return n
}

function drain(c: Channel<I64>, n: I64) -> I64 {
  var sum = 0
  var i = 0
  while i < n {
    match receive<I64>(c) {
      Some(v) => {
        sum = sum + v
      }
      None => {}
    }
    i = i + 1
  }
  return sum
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  const out = channel<I64>(1)
  const c2 = c
  const out2 = out
  const f = spawn feed(c, 300)
  const d = spawn drain(out, 300)
  var line = \"\"
  var got = 0
  while got < 300 {
    select {
      receive<I64>(c) as _ => {
        line = line + \"a\"
        got = got + 1
      }
      receive<I64>(c2) as _ => {
        line = line + \"B\"
        got = got + 1
      }
    }
  }
  var sent = 0
  while sent < 300 {
    select {
      send<I64>(out, 1) => {
        line = line + \"c\"
        sent = sent + 1
      }
      send<I64>(out2, 1000) => {
        line = line + \"D\"
        sent = sent + 1
      }
    }
  }
  print(line)
  print(text_of_int(wait<I64>(f) + wait<I64>(d)))
}
";

#[test]
fn of_two_arms_with_one_operation_on_one_channel_the_first_is_the_one_taken_and_replayed() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(TWO_ARMS_ONE_CHANNEL))]);
    let want = format!("{}{}\n600\n", "a".repeat(300), "c".repeat(300));
    for mode in MODES {
        for round in 0..15 {
            let (out, error, trace, _) = common::bounded("a recording", || record(&ws, mode, 8));
            assert_eq!(error, None, "{mode:?}, round {round}: {out}");
            for tasks in [1, 8] {
                let got = common::bounded("a replay", || replay_on(&ws, mode, tasks, &trace));
                assert_eq!(
                    got,
                    Ok((out.clone(), None)),
                    "{mode:?}, round {round}, replayed on {tasks}"
                );
            }
            assert_eq!(out, want, "{mode:?}, round {round}");
        }
    }
}

#[test]
fn a_second_arm_with_the_operation_and_the_channel_name_of_an_earlier_arm_is_refused() {
    let _s = serial();
    let with = |arms: &str| {
        program(&format!(
            "function main() -> Unit {{
  const c = channel<I64>(1)
  const d = channel<I64>(1)
  select {{
{arms}
  }}
}}
"
        ))
    };
    let twice = with("    receive<I64>(c) as _ => {}\n    receive<I64>(c) as _ => {}");
    let found = common::diags(&twice);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].code, "SEL005");
    assert_eq!(
        found[0].message,
        "an earlier arm is a `receive` on `c`: this arm is never taken, because the first arm that can go on is"
    );
    let sends = with(
        "    send<I64>(c, 1) => {}\n    receive<I64>(d) as _ => {}\n    send<I64>(c, 2) => {}",
    );
    assert_eq!(common::codes(&sends), ["SEL005"]);
    // Another operation on the channel, or the operation on another channel, is an arm
    // of its own.
    let apart = with(
        "    send<I64>(c, 1) => {}\n    receive<I64>(c) as _ => {}\n    receive<I64>(d) as _ => {}\n    send<I64>(d, 1) => {}",
    );
    assert_eq!(common::codes(&apart), [] as [&str; 0]);
}

#[test]
fn select_multiplexes_tcp_accept_read_shutdown_channel_and_after_with_replay() {
    let _s = serial();
    let src = program(
        r#"function client(addr: Text, msg: Text) -> Text
effects { net }
{
  match net_connect(addr) {
    Err(e) => return "connect:" + e
    Ok(c) => {
      const _ = net_write(c, bytes_of_text(msg))
      const reply = match net_read(c, 1024) {
        Ok(b) => text_of_bytes_lossy(b)
        Err(e) => "read:" + e
      }
      net_close(c)
      return reply
    }
  }
}

function serve_conn(c: Conn, stop: Channel<I64>) -> Text
effects { net, clock }
{
  var out = ""
  var going = true
  while going {
    select {
      receive<I64>(stop) as _ => {
        out = out + "|stop"
        going = false
      }
      net_read(c, 1024) as res => {
        match res {
          Ok(b) => {
            if bytes_length(b) == 0 {
              going = false
            } else {
              const s = text_of_bytes_lossy(b)
              out = out + s
              const _ = net_write(c, bytes_of_text("echo:" + s))
              going = false
            }
          }
          Err(e) => {
            out = out + "|err:" + e
            going = false
          }
        }
      }
      after 2000 => {
        out = out + "|timeout"
        going = false
      }
    }
  }
  net_close(c)
  return out
}

function server(l: Listener, stop: Channel<I64>) -> Text
effects { net, clock }
{
  var seen = ""
  var running = true
  while running {
    select {
      receive<I64>(stop) as _ => {
        seen = seen + "|shutdown"
        running = false
      }
      net_accept(l) as res => {
        match res {
          Ok(c) => {
            const handled = serve_conn(c, stop)
            seen = seen + handled
          }
          Err(_) => {
            running = false
          }
        }
      }
      after 2000 => {
        seen = seen + "|idle"
        running = false
      }
    }
  }
  net_close_listener(l)
  return seen
}

function main() -> Unit
effects { io, net, clock }
{
  const l = match net_listen("127.0.0.1:0") {
    Ok(l) => l
    Err(e) => {
      print("listen:" + e)
      return ()
    }
  }
  const addr = net_listener_address(l)
  const stop = channel<I64>(1)
  const srv = spawn server(l, stop)
  const r1 = wait<Text>(spawn client(addr, "hello"))
  const r2 = wait<Text>(spawn client(addr, "world"))
  send<I64>(stop, 1)
  const summary = wait<Text>(srv)
  print(r1 + "," + r2 + "," + summary)
}
"#,
    );
    let ws = workspace(&[("t.rift", &src)]);
    for mode in MODES {
        let (out, error, trace, _) = common::bounded("tcp select record", || record(&ws, mode, 4));
        assert_eq!(error, None, "{mode:?}: {out}");
        assert_eq!(
            out, "echo:hello,echo:world,helloworld|shutdown\n",
            "{mode:?}"
        );
        for tasks in [1, 4] {
            let got = common::bounded("tcp select replay", || replay_on(&ws, mode, tasks, &trace));
            assert_eq!(
                got,
                Ok((out.clone(), None)),
                "{mode:?}, replayed on {tasks}"
            );
        }
    }
}

#[test]
fn select_multiplexes_udp_recv_timeout_and_cancel_with_replay() {
    let _s = serial();
    let src = program(
        r#"function wait_forever_on_udp(u: UdpSocket) -> Text
effects { net }
{
  select {
    udp_recv(u, 1024) as res => {
      return match res {
        Ok(p) => text_of_bytes_lossy(p.data)
        Err(e) => "err:" + e
      }
    }
  }
}

function sender(addr: Text) -> Unit
effects { net, clock }
{
  sleep_ms(15)
  match udp_bind("127.0.0.1:0") {
    Ok(s) => {
      const _ = udp_send(s, addr, bytes_of_text("ping"))
      udp_close(s)
    }
    Err(_) => {}
  }
}

function main() -> Unit
effects { io, net, clock }
{
  const u = match udp_bind("127.0.0.1:0") {
    Ok(u) => u
    Err(e) => {
      print("bind:" + e)
      return ()
    }
  }
  const addr = udp_address(u)
  // First verify `after` wins before any packet arrives.
  const first = select {
    udp_recv(u, 1024) as _ => "unexpected"
    after 15 => "timed"
  }
  // Now spawn a sender and receive the datagram via `select`.
  const s = spawn sender(addr)
  const second = select {
    udp_recv(u, 1024) as res => match res {
      Ok(p) => text_of_bytes_lossy(p.data)
      Err(e) => "err:" + e
    }
    after 2000 => "late"
  }
  wait<Unit>(s)
  // Verify cancelling a task parked on a socket `select` wakes and cleans up cleanly.
  const hung = spawn wait_forever_on_udp(u)
  sleep_ms(10)
  const _ = cancel<Text>(hung)
  // Verify `otherwise` does not block when no datagram is queued.
  const third = select {
    udp_recv(u, 1024) as _ => "got"
    otherwise => "empty"
  }
  udp_close(u)
  // Verify reading a closed socket in `select` immediately yields Err.
  const fourth = select {
    udp_recv(u, 1024) as res => match res {
      Ok(_) => "ok"
      Err(_) => "closed"
    }
    after 1000 => "timeout"
  }
  print(first + "," + second + "," + third + "," + fourth)
}
"#,
    );
    let ws = workspace(&[("t.rift", &src)]);
    for mode in MODES {
        let (out, error, trace, _) = common::bounded("udp select record", || record(&ws, mode, 4));
        assert_eq!(error, None, "{mode:?}: {out}");
        assert_eq!(out, "timed,ping,empty,closed\n", "{mode:?}");
        for tasks in [1, 4] {
            let got = common::bounded("udp select replay", || replay_on(&ws, mode, tasks, &trace));
            assert_eq!(
                got,
                Ok((out.clone(), None)),
                "{mode:?}, replayed on {tasks}"
            );
        }
    }
}

#[test]
fn select_socket_arms_check_duplicate_and_bad_max() {
    let _s = serial();
    let dup = program(
        r#"function f(l: Listener) -> Unit
effects { net }
{
  select {
    net_accept(l) as _ => {}
    net_accept(l) as _ => {}
  }
}
"#,
    );
    assert_eq!(common::codes(&dup), ["SEL005"]);
    let bad_max = program(
        r#"function main() -> Unit
effects { net }
{
  match udp_bind("127.0.0.1:0") {
    Ok(u) => {
      select {
        udp_recv(u, 0) as _ => {}
        otherwise => {}
      }
      udp_close(u)
    }
    Err(_) => {}
  }
}
"#,
    );
    let ws = workspace(&[("t.rift", &bad_max)]);
    let main = vm::find_entry(&ws, None).expect("main");
    for mode in MODES {
        let (outcome, _) = run_entry(&ws, main, Vec::new(), mode, None);
        let msg = match outcome.result {
            Err(m) => m,
            Ok(_) => panic!("{mode:?}: max=0 must stop"),
        };
        assert!(msg.message.contains("udp_recv"), "{mode:?}: {msg:?}");
    }
}

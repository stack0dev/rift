//! Channels (plan 082): `channel<T>(capacity)` makes a channel that holds up to `capacity`
//! values, `send<T>(c, v)` puts a value at its end and waits while it is full,
//! `receive<T>(c)` takes the first value and waits while it is empty and open, and gives
//! `None` once it is closed and empty, and `close<T>(c)` closes it. A task that waits in
//! `send`, `receive`, or `wait` leaves its thread in every mode and on every thread count.
//!
//! Each program runs in the `off`, `tir`, and `typed` modes on 1, 2, and 8 threads. On one
//! thread the run is one order fixed by the program, so the modes print the same output
//! and count the same steps. On more threads each run gives the result and the steps of
//! one thread. A recording on 8 threads replays on 1 and on 8 threads to the output of
//! the recorded run.
//!
//! The tests count the live allocations and the stacks of the whole process, so each
//! takes `SERIAL` for its whole run (see `serial`).

mod common;
#[path = "common/counting.rs"]
mod counting;

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Mutex, MutexGuard, PoisonError};

use common::codes;
use common::modes::*;
use counting::all_live;
use rift::host::{Host, LiveHost, ReplayHost, Trace, read_trace, write_trace};
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Limits, Native, Trap};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];
const TASKS: [usize; 3] = [1, 2, 8];

static SERIAL: Mutex<()> = Mutex::new(());

/// Holds the other tests of this file back while it lives. Every test of the file takes it,
/// also those that count nothing: `no_growth` and `no_thread_left` count the live
/// allocations and the threads of the whole process, and a test that builds a workspace
/// or runs a program meanwhile, on any thread, moves those counts.
fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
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

/// Runs `main` of `ws` in every mode on 1, 2, and 8 threads. The runs on one thread must
/// be the same in every mode; each run on more threads must agree with them
/// (`assert_parallel_agrees`). Returns the outcome on one thread.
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
        }
    }
    one
}

fn agree_src(src: &str) -> Outcome {
    let ws = workspace(&[("t.rift", src)]);
    agree_ws(&ws, None, src)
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

const PRODUCE: &str = "function produce(c: Channel<I64>, n: I64) -> I64 {
  var i = 0
  while i < n {
    send<I64>(c, i)
    i = i + 1
  }
  close<I64>(c)
  return n
}
";

/// One producer, one consumer (`main`), `n` values through a channel of `capacity`.
fn one_to_one(capacity: i64, n: i64) -> String {
    program(&format!(
        "{PRODUCE}
function main() -> Unit
effects {{ io }}
{{
  const c = channel<I64>({capacity})
  const p = spawn produce(c, {n})
  var count = 0
  var sum = 0
  var in_order = true
  var going = true
  while going {{
    match receive<I64>(c) {{
      Some(v) => {{
        if v != count {{
          in_order = false
        }}
        sum = sum + v
        count = count + 1
      }}
      None => {{
        going = false
      }}
    }}
  }}
  const order = if in_order {{ \"in order\" }} else {{ \"out of order\" }}
  print(text_of_int(count) + \" \" + text_of_int(sum) + \" \" + order)
  print(text_of_int(wait<I64>(p)))
}}
"
    ))
}

#[test]

fn one_producer_and_one_consumer_pass_ten_thousand_values_in_order() {
    let _s = serial();
    for capacity in [0, 1, 16] {
        let src = one_to_one(capacity, 10_000);
        assert_eq!(
            output(&src),
            "10000 49995000 in order\n10000\n",
            "capacity {capacity}"
        );
    }
}

#[test]

fn eight_producers_and_eight_consumers_pass_every_value_exactly_once() {
    let _s = serial();
    let src = program(
        "function produce(c: Channel<I64>, p: I64, n: I64) -> I64 {
  var i = 0
  while i < n {
    send<I64>(c, p * 1000000 + i)
    i = i + 1
  }
  return n
}

function consume(c: Channel<I64>) -> List<I64> {
  // A count per producer, then the sum of the values.
  var counts: List<I64> = [0, 0, 0, 0, 0, 0, 0, 0, 0]
  var going = true
  while going {
    match receive<I64>(c) {
      Some(v) => {
        const p = v / 1000000
        counts = list_set<I64>(counts, p, counts[p] + 1)
        counts = list_set<I64>(counts, 8, counts[8] + v)
      }
      None => {
        going = false
      }
    }
  }
  return counts
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(64)
  var producers: List<Task<I64>> = []
  var consumers: List<Task<List<I64>>> = []
  for p in list_range(0, 8) {
    producers = list_push<Task<I64>>(producers, spawn produce(c, p, 12500))
    consumers = list_push<Task<List<I64>>>(consumers, spawn consume(c))
  }
  var sent = 0
  for t in producers {
    sent = sent + wait<I64>(t)
  }
  close<I64>(c)
  var totals: List<I64> = [0, 0, 0, 0, 0, 0, 0, 0, 0]
  for t in consumers {
    const counts = wait<List<I64>>(t)
    for i in list_range(0, 9) {
      totals = list_set<I64>(totals, i, totals[i] + counts[i])
    }
  }
  var shown: List<Text> = []
  for x in totals {
    shown = list_push<Text>(shown, text_of_int(x))
  }
  print(text_of_int(sent))
  print(text_join(shown, \",\"))
}
",
    );
    // Producer p sends p * 1000000 + i for i below 12500: its values sum to
    // 12500 * p * 1000000 + 12500 * 12499 / 2.
    let sum: i64 = (0..8)
        .map(|p| 12_500 * p * 1_000_000 + 12_500 * 12_499 / 2)
        .sum();
    let counts = ["12500"; 8].join(",");
    assert_eq!(output(&src), format!("100000\n{counts},{sum}\n"));
}

#[test]

fn a_pipeline_of_five_stages_each_with_its_own_channel_passes_every_value() {
    let _s = serial();
    let src = program(
        "function feed(c: Channel<I64>, n: I64) -> I64 {
  for i in list_range(1, n + 1) {
    send<I64>(c, i)
  }
  close<I64>(c)
  return n
}

function stage(from: Channel<I64>, to: Channel<I64>, k: I64) -> I64 {
  var passed = 0
  var going = true
  while going {
    match receive<I64>(from) {
      Some(v) => {
        send<I64>(to, v * 2 + k)
        passed = passed + 1
      }
      None => {
        going = false
      }
    }
  }
  close<I64>(to)
  return passed
}

function main() -> Unit
effects { io }
{
  var chans: List<Channel<I64>> = []
  for _ in list_range(0, 6) {
    chans = list_push<Channel<I64>>(chans, channel<I64>(4))
  }
  const f = spawn feed(chans[0], 1000)
  var stages: List<Task<I64>> = []
  for k in list_range(0, 5) {
    stages = list_push<Task<I64>>(stages, spawn stage(chans[k], chans[k + 1], k))
  }
  var sum = 0
  var count = 0
  var going = true
  while going {
    match receive<I64>(chans[5]) {
      Some(v) => {
        sum = sum + v
        count = count + 1
      }
      None => {
        going = false
      }
    }
  }
  var passed = 0
  for t in stages {
    passed = passed + wait<I64>(t)
  }
  print(text_of_int(wait<I64>(f)) + \" \" + text_of_int(count) + \" \" + text_of_int(sum))
  print(text_of_int(passed))
}
",
    );
    // Each stage maps v to 2v + k: five stages map v to 32v + (16*0 + 8*1 + 4*2 + 2*3 + 4).
    let sum: i64 = (1..=1000).map(|v| 32 * v + 26).sum();
    assert_eq!(output(&src), format!("1000 1000 {sum}\n5000\n"));
}

const POOL: &str = "function worker(jobs: Channel<I64>) -> I64 {
  var done = 0
  var going = true
  while going {
    match receive<I64>(jobs) {
      Some(_) => {
        done = done + 1
      }
      None => {
        going = false
      }
    }
  }
  return done
}

function main() -> Unit
effects { io }
{
  const jobs = channel<I64>(16)
  var workers: List<Task<I64>> = []
  for _ in list_range(0, 8) {
    workers = list_push<Task<I64>>(workers, spawn worker(jobs))
  }
  for j in list_range(0, 1000) {
    send<I64>(jobs, j)
  }
  close<I64>(jobs)
  var total = 0
  for w in workers {
    total = total + wait<I64>(w)
  }
  print(text_of_int(total))
}
";

#[test]

fn a_worker_pool_of_eight_does_a_thousand_jobs() {
    let _s = serial();
    assert_eq!(output(&program(POOL)), "1000\n");
}

#[test]
fn a_channel_that_holds_a_task_whose_job_holds_the_channel_is_freed_when_the_run_stops() {
    let _s = serial();
    // Values are counted, so a cycle is never freed by its counts. Here the cycle is
    // through a task that has not started: the channel holds the task, and the task's job
    // holds the channel. A run that ends runs every job, which gives up its arguments; a
    // run that stops first drops the jobs left on its queue when it ends
    // (`Run::drop_jobs_left`, plan 108), which gives them up too. Until then such a run
    // left five allocations. A value sent on a channel that holds that channel is a
    // cycle that stays (`a_request_that_holds_its_own_channel_...`).
    let src = program(
        "function f(c: Channel<Task<I64>>) -> I64 {
  return 1
}

function main() -> Unit {
  const c = channel<Task<I64>>(1)
  const t = spawn f(c)
  send<Task<I64>>(c, t)
  var i = 0
  while i >= 0 {
    i = i + 1
  }
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    // On one thread the job waits in the queue until the entry returns, which it never
    // does; on more threads another thread most often runs it first.
    for mode in MODES {
        {
            let tasks = 1;
            let run = || {
                let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, Some(10_000), tasks);
                assert!(by_step_limit(&o), "{mode:?} on {tasks}: {:?}", o.result);
            };
            run();
            run();
            // The counts are the whole process's, and other threads free memory at any
            // time; a run that left the cycle would leave four allocations, so ten runs
            // that leave fewer than ten in one of five tries freed it.
            let freed = (0..5).any(|_| {
                let before = all_live();
                for _ in 0..10 {
                    run();
                }
                all_live() - before < 10
            });
            assert!(freed, "{mode:?} on {tasks}: the cycle was left");
        }
    }
    // The process goes on, and the next run that does not stop frees everything.
    assert_eq!(output(&program(POOL)), "1000\n");
}

#[test]
fn a_step_limit_equal_to_the_steps_of_one_thread_is_never_reached_on_eight_threads() {
    let _s = serial();
    // Each wait in a channel operation gives back the task's steps and stops holding
    // steps; a task that finds the budget empty meanwhile must not take the run as over.
    let ws = workspace(&[("t.rift", &program(POOL))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        let (one, _) = run_entry(&ws, main, Vec::new(), mode, None);
        assert_eq!(one.result, Ok("Unit".into()), "{mode:?}");
        for _ in 0..200 {
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, Some(one.steps), 8);
            assert_eq!(o.result, Ok("Unit".into()), "{mode:?} at {}", one.steps);
            assert_eq!(o.steps, one.steps, "{mode:?}");
        }
        for _ in 0..20 {
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, Some(one.steps - 1), 8);
            assert!(
                by_step_limit(&o),
                "{mode:?} at {}: {:?}",
                one.steps - 1,
                o.result
            );
        }
    }
}

#[test]

fn a_closed_channel_gives_the_values_sent_before_the_close_and_then_none() {
    let _s = serial();
    let src = program(
        "function show(o: Option<I64>) -> Text {
  return match o {
    Some(v) => text_of_int(v)
    None => \"none\"
  }
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(4)
  send<I64>(c, 1)
  send<I64>(c, 2)
  close<I64>(c)
  print(show(receive<I64>(c)))
  print(show(receive<I64>(c)))
  print(show(receive<I64>(c)))
  print(show(receive<I64>(c)))
}
",
    );
    assert_eq!(output(&src), "1\n2\nnone\nnone\n");
}

/// A `receive` whose result goes straight to a `match` that only tests its case and reads
/// the value of `Some` builds no `Option` in the typed form (plan 083); every other
/// `receive` builds one. Both give the same values, steps, and output in every mode.
const RECEIVES: &str = "function show(o: Option<I64>) -> Text {
  return match o {
    Some(v) => text_of_int(v)
    None => \"none\"
  }
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(8)
  for i in list_range(1, 8) {
    send<I64>(c, i)
  }
  close<I64>(c)
  match receive<I64>(c) {
    Some(v) => print(\"match \" + text_of_int(v))
    None => print(\"match none\")
  }
  match receive<I64>(c) {
    None => print(\"none first: none\")
    Some(v) => print(\"none first: \" + text_of_int(v))
  }
  match receive<I64>(c) {
    Some(2) | Some(3) => print(\"two or three\")
    _ => print(\"other\")
  }
  match receive<I64>(c) {
    Some(_) => print(\"some\")
    None => print(\"none\")
  }
  const kept = receive<I64>(c)
  print(\"kept \" + show(kept) + \" \" + show(kept))
  print(\"passed \" + show(receive<I64>(c)))
  match receive<I64>(c) {
    whole => print(\"whole \" + show(whole))
  }
  const label = match receive<I64>(c) {
    Some(v) => \"value \" + text_of_int(v)
    None => \"value none\"
  }
  print(label)
  match receive<I64>(c) {
    Some(v) => print(\"closed \" + text_of_int(v))
    None => print(\"closed none\")
  }
  print(\"closed kept \" + show(receive<I64>(c)))
  const texts = channel<Text>(2)
  send<Text>(texts, \"a\")
  close<Text>(texts)
  for _ in list_range(0, 2) {
    match receive<Text>(texts) {
      Some(t) => print(\"text \" + t + t)
      None => print(\"text none\")
    }
  }
  const nested = channel<Option<I64>>(4)
  send<Option<I64>>(nested, Some(5))
  send<Option<I64>>(nested, None)
  close<Option<I64>>(nested)
  for _ in list_range(0, 3) {
    match receive<Option<I64>>(nested) {
      Some(Some(v)) => print(\"nested \" + text_of_int(v))
      Some(None) => print(\"nested inner none\")
      None => print(\"nested none\")
    }
  }
}
";

#[test]
fn a_receive_in_a_match_kept_as_a_value_passed_to_a_function_and_on_a_closed_channel_agree_in_every_mode()
 {
    let _s = serial();
    assert_eq!(
        output(&program(RECEIVES)),
        "match 1\nnone first: 2\ntwo or three\nsome\nkept 5 5\npassed 6\nwhole 7\n\
         value none\nclosed none\nclosed kept none\ntext aa\ntext none\nnested 5\n\
         nested inner none\nnested none\n"
    );
}

/// A consumer that receives `n` values in a `match` from a producer on one thread.
fn consumed(n: i64) -> String {
    program(&format!(
        "{PRODUCE}
function main() -> Unit
effects {{ io }}
{{
  const c = channel<I64>(16)
  const p = spawn produce(c, {n})
  var sum = 0
  var going = true
  while going {{
    match receive<I64>(c) {{
      Some(v) => {{
        sum = sum + v
      }}
      None => {{
        going = false
      }}
    }}
  }}
  print(text_of_int(sum + wait<I64>(p)))
}}
"
    ))
}

#[test]
fn a_receive_in_a_match_allocates_nothing_per_value_in_the_typed_form() {
    let _s = serial();
    // Counted with a host that does not record, as a recording makes a trace line of each
    // operation.
    let made = |n: i64, mode: Native| {
        let ws = workspace(&[("t.rift", &consumed(n))]);
        let main = vm::find_entry(&ws, None).unwrap();
        let run = || {
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, false);
            vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, 1)).unwrap();
        };
        // The first run builds the code; the second is counted.
        run();
        counting::made_by(run).1
    };
    for mode in [Native::Tir, Native::Typed] {
        let (small, large) = (made(1_000, mode), made(4_000, mode));
        assert!(
            large < small + 100,
            "{mode:?}: 3,000 values more made {} allocations more",
            large as i64 - small as i64
        );
    }
    // Bytecode builds the `Option` of each value it receives.
    let (small, large) = (made(1_000, Native::Off), made(4_000, Native::Off));
    assert!(large >= small + 3_000, "off: {small} and {large}");
}

/// The message and the position of the innermost frame of the error that stops `main` of
/// `src`, the same in every mode and on every thread count.
fn error_at(src: &str) -> (String, Option<(u32, u32)>) {
    let o = agree_src(src);
    let f = o.result.expect_err("the program stops");
    (f.message, f.frames[0].1)
}

#[test]

fn a_send_on_a_closed_channel_a_send_that_waits_when_the_channel_closes_and_a_second_close_stop_the_program()
 {
    let _s = serial();
    let after = program(
        "function main() -> Unit {
  const c = channel<I64>(2)
  close<I64>(c)
  send<I64>(c, 1)
}
",
    );
    assert_eq!(
        error_at(&after),
        (
            "send to a closed channel".to_string(),
            Some(position(&after, "send<I64>(c, 1)", 0))
        )
    );
    let waiting = program(
        "function closer(c: Channel<I64>) -> I64 {
  close<I64>(c)
  return 0
}

function main() -> Unit {
  const c = channel<I64>(1)
  send<I64>(c, 1)
  const t = spawn closer(c)
  send<I64>(c, 2)
  const _ = wait<I64>(t)
}
",
    );
    assert_eq!(
        error_at(&waiting),
        (
            "send to a closed channel".to_string(),
            Some(position(&waiting, "send<I64>(c, 2)", 0))
        )
    );
    let twice = program(
        "function main() -> Unit {
  const c = channel<I64>(1)
  close<I64>(c)
  close<I64>(c)
}
",
    );
    assert_eq!(
        error_at(&twice),
        (
            "close of a channel that is closed".to_string(),
            Some(position(&twice, "close<I64>(c)\n}", 0))
        )
    );
    for (n, written) in [
        (-1, "list_length<I64>([]) - 1"),
        (-5, "list_length<I64>([]) - 5"),
    ] {
        let src = program(&format!(
            "function main() -> Unit {{
  const c = channel<I64>({written})
  close<I64>(c)
}}
"
        ));
        assert_eq!(
            error_at(&src),
            (
                format!("a channel needs a capacity of at least 0, not {n}"),
                Some(position(&src, "channel<I64>(", 0))
            )
        );
    }
}

/// Each task that waits when every task waits, as text: its id, what it waits for, and
/// its frames, `spawn` lines marked.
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
            format!("{} {} {}", w.task, w.waits, frames.join(" "))
        })
        .collect()
}

/// The error of `main` of `src` and its list of waiting tasks, which must be the same in
/// every mode and on 1 and 8 threads.
fn every_task_waits(src: &str) -> Vec<String> {
    let ws = workspace(&[("t.rift", src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    let mut seen: Option<Vec<String>> = None;
    for mode in MODES {
        for tasks in [1, 8] {
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, false);
            let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks));
            let trap = r.expect_err("every task waits");
            assert_eq!(trap.message, "every task is waiting", "{mode:?} on {tasks}");
            let list = waiting(&ws, &trap);
            match &seen {
                Some(s) => assert_eq!(&list, s, "{mode:?} on {tasks}"),
                None => seen = Some(list),
            }
        }
    }
    seen.unwrap()
}

#[test]

fn a_run_in_which_every_task_waits_stops_and_lists_each_waiting_task() {
    let _s = serial();
    let alone = program(
        "function main() -> Unit {
  const c = channel<I64>(1)
  const _ = receive<I64>(c)
}
",
    );
    let (l, c) = position(&alone, "receive<I64>(c)", 0);
    assert_eq!(
        every_task_waits(&alone),
        [format!(" receive t.main:{l}:{c}")]
    );
    let crossed = program(
        "function swap(mine: Channel<I64>, other: Channel<I64>) -> I64 {
  const got = receive<I64>(mine)
  send<I64>(other, 1)
  return 0
}

function main() -> Unit {
  const a = channel<I64>(1)
  const b = channel<I64>(1)
  const x = spawn swap(a, b)
  const y = spawn swap(b, a)
}
",
    );
    let (l, c) = position(&crossed, "receive<I64>(mine)", 0);
    let (sl1, sc1) = position(&crossed, "spawn swap(a, b)", 0);
    let (sl2, sc2) = position(&crossed, "spawn swap(b, a)", 0);
    assert_eq!(
        every_task_waits(&crossed),
        [
            format!("1 receive t.swap:{l}:{c} spawned at t.main:{sl1}:{sc1}"),
            format!("2 receive t.swap:{l}:{c} spawned at t.main:{sl2}:{sc2}"),
        ]
    );
    let left = program(
        "function worker(c: Channel<I64>) -> I64 {
  var n = 0
  while n >= 0 {
    const _ = receive<I64>(c)
    n = n + 1
  }
  return n
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(2)
  const w = spawn worker(c)
  send<I64>(c, 1)
  print(\"main ends\")
}
",
    );
    let (l, c) = position(&left, "receive<I64>(c)", 0);
    let (sl, sc) = position(&left, "spawn worker(c)", 0);
    assert_eq!(
        every_task_waits(&left),
        [format!(
            "1 receive t.worker:{l}:{c} spawned at t.main:{sl}:{sc}"
        )]
    );
}

/// Four producers each send their number 300 times; `main` prints each value as it gets
/// it, so what it prints depends on which producer gets its value in first.
const RACE: &str = "function produce(c: Channel<I64>, p: I64) -> I64 {
  for _ in list_range(0, 300) {
    send<I64>(c, p)
  }
  return p
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(2)
  var ps: List<Task<I64>> = []
  for p in list_range(0, 4) {
    ps = list_push<Task<I64>>(ps, spawn produce(c, p))
  }
  var line = \"\"
  for _ in list_range(0, 1200) {
    match receive<I64>(c) {
      Some(v) => {
        line = line + text_of_int(v)
      }
      None => {
        line = line + \"-\"
      }
    }
    if text_length(line) == 60 {
      print(line)
      line = \"\"
    }
  }
  for t in ps {
    const _ = wait<I64>(t)
  }
}
";

/// Runs `main` of `ws` in `mode` on `tasks` threads with a recording host: the output,
/// the trace, and the steps.
fn record(ws: &Workspace, mode: Native, tasks: usize) -> (Vec<u8>, String, u64) {
    let main = vm::find_entry(ws, None).unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    let (r, stats) = vm::run_with_stats(ws, main, Vec::new(), &mut host, limits(mode, None, tasks));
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
    (out, write_trace(&trace), stats.steps)
}

/// Replays `trace` of `ws` in `mode` on `tasks` threads: the output, or the error.
fn replay_on(ws: &Workspace, mode: Native, tasks: usize, trace: &str) -> Result<Vec<u8>, String> {
    let main = vm::find_entry(ws, None).unwrap();
    let trace = read_trace(trace).unwrap();
    let mut out = Vec::new();
    let mut host = ReplayHost::new(&mut out, trace);
    let r = vm::run(ws, main, Vec::new(), &mut host, limits(mode, None, tasks));
    let diverged = host.divergence.is_some();
    drop(host);
    match r {
        Ok(_) if !diverged => Ok(out),
        Ok(_) => Err("the replay diverged".into()),
        Err(t) => Err(t.message),
    }
}

#[test]

fn one_thread_gives_the_same_output_trace_and_steps_fifty_times() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(RACE))]);
    for mode in MODES {
        let first = record(&ws, mode, 1);
        for _ in 0..50 {
            assert_eq!(record(&ws, mode, 1), first, "{mode:?}");
        }
    }
    let pool = workspace(&[("t.rift", &program(POOL))]);
    for mode in MODES {
        let first = record(&pool, mode, 1);
        for _ in 0..50 {
            assert_eq!(record(&pool, mode, 1), first, "{mode:?}");
        }
    }
}

#[test]

fn a_recording_on_eight_threads_replays_on_one_and_on_eight_threads_to_its_output() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(RACE))]);
    for mode in MODES {
        let mut orders = BTreeSet::new();
        for i in 0..100 {
            let (out, trace, _) = record(&ws, mode, 8);
            for tasks in [1, 8] {
                let replayed = replay_on(&ws, mode, tasks, &trace);
                assert_eq!(
                    replayed.as_ref(),
                    Ok(&out),
                    "{mode:?}, recording {i}, on {tasks}"
                );
            }
            orders.insert(out);
        }
        assert!(
            orders.len() >= 2,
            "{mode:?}: 100 recordings on 8 threads gave one order, so replay was not tested"
        );
    }
}

#[test]

fn a_trace_with_another_number_for_a_receive_diverges_in_replay() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(RACE))]);
    for mode in MODES {
        let (_, trace, _) = record(&ws, mode, 8);
        // The tenth receive of `main` claims to be the eleventh.
        let mut seen = 0;
        let edited: Vec<String> = (trace.lines())
            .map(|line| {
                if line.contains("\"op\":\"receive\"") && !line.contains("\"task\"") {
                    seen += 1;
                    if seen == 10 {
                        return line.replace("\"n\":10", "\"n\":11");
                    }
                }
                line.to_string()
            })
            .collect();
        assert!(seen > 10, "{trace}");
        let edited = edited.join("\n") + "\n";
        assert_ne!(edited, trace);
        for tasks in [1, 8] {
            let r = replay_on(&ws, mode, tasks, &edited);
            let e = r.expect_err("the replay diverges");
            assert!(e.contains("replay diverged"), "{mode:?} on {tasks}: {e}");
        }
    }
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

/// Checks that every stack the process mapped is unmapped but for the spares this thread
/// keeps.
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

#[test]

fn the_step_limit_while_tasks_wait_on_channels_stops_the_run_and_leaves_nothing() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(POOL))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let run = || {
                let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, Some(3_000), tasks);
                assert!(by_step_limit(&o), "{mode:?} on {tasks}: {:?}", o.result);
            };
            let before = threads();
            no_growth(run, &format!("{mode:?} on {tasks} at the step limit"));
            no_thread_left(before, "the step limit while tasks wait");
            every_stack_unmapped("the step limit while tasks wait");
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

#[test]

fn a_panic_while_tasks_wait_on_channels_reaches_the_caller_and_leaves_nothing() {
    let _s = serial();
    // Main prints after it sent the jobs, while the workers wait for more.
    let src = program(&POOL.replace(
        "  close<I64>(jobs)\n",
        "  print(\"sent\")\n  close<I64>(jobs)\n",
    ));
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let panic_once = || {
                let r = catch_unwind(AssertUnwindSafe(|| {
                    vm::run(
                        &ws,
                        main,
                        Vec::new(),
                        &mut Panics,
                        limits(mode, None, tasks),
                    )
                }));
                let payload = r.expect_err("the run panics");
                let message = payload.downcast::<String>().map(|m| *m).unwrap_or_default();
                assert_eq!(
                    message, "the host cannot perform print",
                    "{mode:?} on {tasks}"
                );
            };
            let before = threads();
            no_growth(panic_once, &format!("{mode:?} on {tasks} after a panic"));
            no_thread_left(before, "a panic while tasks wait");
            every_stack_unmapped("a panic while tasks wait");
        }
    }
}

#[test]

fn a_channel_dropped_with_values_in_it_frees_them() {
    let _s = serial();
    let src = program(
        "function fill(n: I64) -> I64 {
  const c = channel<List<Text>>(n)
  for i in list_range(0, n) {
    send<List<Text>>(c, [text_of_int(i), \"x\"])
  }
  return n
}

function main() -> Unit
effects { io }
{
  print(text_of_int(fill(100)))
}
",
    );
    assert_eq!(output(&src), "100\n");
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let run = || {
                run_entry_tasks(&ws, main, Vec::new(), mode, None, tasks);
            };
            no_growth(run, &format!("{mode:?} on {tasks}"));
        }
    }
}

#[test]

fn a_channel_of_tasks_and_a_channel_of_channels_carry_their_values() {
    let _s = serial();
    let src = program(
        "function square(n: I64) -> I64 {
  return n * n
}

function waiter(c: Channel<Task<I64>>) -> I64 {
  var s = 0
  var going = true
  while going {
    match receive<Task<I64>>(c) {
      Some(t) => {
        s = s + wait<I64>(t)
      }
      None => {
        going = false
      }
    }
  }
  return s
}

function answer(cc: Channel<Channel<I64>>) -> I64 {
  var n = 0
  var going = true
  while going {
    match receive<Channel<I64>>(cc) {
      Some(reply) => {
        send<I64>(reply, n)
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
  const tasks = channel<Task<I64>>(2)
  const w = spawn waiter(tasks)
  for i in list_range(0, 10) {
    send<Task<I64>>(tasks, spawn square(i))
  }
  close<Task<I64>>(tasks)
  print(text_of_int(wait<I64>(w)))
  const requests = channel<Channel<I64>>(1)
  const a = spawn answer(requests)
  var got: List<Text> = []
  for _ in list_range(0, 3) {
    const reply = channel<I64>(1)
    send<Channel<I64>>(requests, reply)
    match receive<I64>(reply) {
      Some(v) => {
        got = list_push<Text>(got, text_of_int(v))
      }
      None => {
        got = list_push<Text>(got, \"none\")
      }
    }
  }
  close<Channel<I64>>(requests)
  print(text_join(got, \",\") + \" \" + text_of_int(wait<I64>(a)))
}
",
    );
    assert_eq!(output(&src), "285\n0,1,2 3\n");
}

/// A store task answers requests that each carry their own reply channel (plan 092): 8
/// clients send `per` requests each, and the store answers each with its count of
/// requests so far. `main` prints the sum of the answers, which does not depend on the
/// order, and with `hashes` also a hash of each client's answers in order, which does.
fn requests(per: i64, hashes: bool) -> String {
    let shown = if hashes {
        "    print(text_of_int(r.hash))\n"
    } else {
        ""
    };
    program(&format!(
        "type Ask = record {{
  reply: Channel<I64>
}}

type Got = record {{
  sum: I64
  hash: I64
}}

function store(asks: Channel<Ask>) -> I64 {{
  var count = 0
  var going = true
  while going {{
    match receive<Ask>(asks) {{
      Some(a) => {{
        count = count + 1
        send<I64>(a.reply, count)
      }}
      None => {{
        going = false
      }}
    }}
  }}
  return count
}}

function ask(asks: Channel<Ask>, reply: Channel<I64>) -> I64 {{
  send<Ask>(asks, Ask {{ reply: reply }})
  return match receive<I64>(reply) {{
    Some(v) => v
    None => -1
  }}
}}

function client(asks: Channel<Ask>) -> Got {{
  const reply = channel<I64>(1)
  var sum = 0
  var hash = 0
  for _ in list_range(0, {per}) {{
    const v = ask(asks, reply)
    sum = sum + v
    hash = int_add_wrapping(int_mul_wrapping(hash, 31), v)
  }}
  return Got {{ sum: sum, hash: hash }}
}}

function main() -> Unit
effects {{ io }}
{{
  const asks = channel<Ask>(16)
  const s = spawn store(asks)
  var clients: List<Task<Got>> = []
  for _ in list_range(0, 8) {{
    clients = list_push<Task<Got>>(clients, spawn client(asks))
  }}
  var total = 0
  for c in clients {{
    const r = wait<Got>(c)
    total = total + r.sum
{shown}  }}
  close<Ask>(asks)
  print(text_of_int(total) + \" in \" + text_of_int(wait<I64>(s)))
}}
"
    ))
}

#[test]
fn a_hundred_thousand_requests_that_carry_their_reply_channel_are_each_answered_once() {
    let _s = serial();
    let n: i64 = 100_000;
    let want = format!("{} in {n}\n", n * (n + 1) / 2);
    assert_eq!(output(&requests(n / 8, false)), want);
    // Recordings on 8 threads, whose order of answers differs from run to run, replay
    // byte-equal on 1 and 8 threads.
    let ws = workspace(&[("t.rift", &requests(n / 8, true))]);
    for mode in MODES {
        let (out, trace, _) = record(&ws, mode, 8);
        assert!(String::from_utf8_lossy(&out).ends_with(&want), "{mode:?}");
        for tasks in [1, 8] {
            assert_eq!(
                replay_on(&ws, mode, tasks, &trace).as_ref(),
                Ok(&out),
                "{mode:?} replayed on {tasks}"
            );
        }
    }
}

#[test]
fn a_request_that_holds_its_own_channel_is_a_cycle_that_leaks_only_its_memory() {
    let _s = serial();
    // A message that holds the channel it is sent on is a cycle of counted values, which
    // is never freed (the known limit of plan 082, wider since plan 092). The run is
    // right and the next run frees what it made.
    let src = program(
        "type Msg = record {
  n: I64
  back: Channel<Msg>
}

function main() -> Unit
effects { io }
{
  const c = channel<Msg>(1)
  send<Msg>(c, Msg { n: 7, back: c })
  print(\"sent\")
}
",
    );
    assert_eq!(output(&src), "sent\n");
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        let run = || {
            let (o, _) = run_entry(&ws, main, Vec::new(), mode, None);
            assert_eq!(o.result, Ok("Unit".into()), "{mode:?}");
        };
        run();
        let grew = (0..5).any(|_| {
            let before = all_live();
            for _ in 0..10 {
                run();
            }
            all_live() - before >= 10
        });
        assert!(grew, "{mode:?}: the cycle was freed");
    }
    assert_eq!(output(&program(POOL)), "1000\n");
}

/// The code of each diagnostic of `body` in module `t`, with the lints.
fn all_codes(body: &str) -> Vec<&'static str> {
    codes(&program(body))
}

#[test]

fn a_channel_type_is_allowed_wherever_a_value_may_be() {
    let _s = serial();
    // Plan 092: these were `CHN001` before.
    let allowed = [
        "function f() -> Channel<I64> {\n  return channel<I64>(1)\n}\n",
        "type R = record {\n  c: Channel<I64>\n}\n",
        "type U = union {\n  Has(Channel<I64>)\n}\n",
        "type N = nominal Channel<I64>\n",
        "function f(m: Map<Text, Channel<I64>>) -> I64 {\n  return 0\n}\n",
        "function f(o: Option<Channel<I64>>) -> I64 {\n  return 0\n}\n",
        "function f(l: List<List<Channel<I64>>>) -> I64 {\n  return 0\n}\n",
        "function f() -> I64 {\n  const c = channel<I64>(1)\n  const g = fn() -> Unit {\n    close<I64>(c)\n  }\n  g()\n  return 0\n}\n",
        "function f(c: Channel<List<Channel<I64>>>) -> I64 {\n  return 0\n}\n",
        "function id<T>(x: T) -> T {\n  return x\n}\n\nfunction f() -> I64 {\n  const c = id<Channel<I64>>(channel<I64>(1))\n  close<I64>(c)\n  return 0\n}\n",
    ];
    for body in allowed {
        assert_eq!(all_codes(body), Vec::<&str>::new(), "{body}");
    }
    let allowed = "function f(c: Channel<I64>, cs: List<Channel<I64>>, t: Channel<Task<I64>>, cc: Channel<Channel<I64>>) -> I64 {
  const all: List<Channel<I64>> = list_push<Channel<I64>>(cs, c)
  send<Channel<I64>>(cc, all[0])
  close<Task<I64>>(t)
  return list_length<Channel<I64>>(all)
}
";
    assert_eq!(all_codes(allowed), Vec::<&str>::new());
}

#[test]

fn a_channel_with_a_negative_literal_capacity_is_refused() {
    let _s = serial();
    for capacity in ["-1", "-20"] {
        let body = format!(
            "function f() -> I64 {{\n  const c = channel<I64>({capacity})\n  close<I64>(c)\n  return 0\n}}\n"
        );
        assert_eq!(all_codes(&body), ["CHN002"], "{capacity}");
    }
    let body = "function f(n: I64) -> I64 {\n  const z = channel<I64>(0)\n  const c = channel<I64>(1)\n  const d = channel<I64>(n)\n  close<I64>(z)\n  close<I64>(c)\n  close<I64>(d)\n  return 0\n}\n";
    assert_eq!(all_codes(body), Vec::<&str>::new());
}

#[test]

fn a_channel_cannot_be_compared_ordered_or_a_map_key() {
    let _s = serial();
    let compared = "function f(a: Channel<I64>, b: Channel<I64>) -> Bool {\n  return a == b\n}\n";
    assert_eq!(all_codes(compared), ["TYP008"]);
    let sorted = "function f(cs: List<Channel<I64>>) -> List<Channel<I64>> {\n  return list_sort<Channel<I64>>(cs)\n}\n";
    assert!(all_codes(sorted).contains(&"TYP014"));
    let key = "function f(m: Map<Channel<I64>, I64>) -> I64 {\n  return 0\n}\n";
    assert!(all_codes(key).contains(&"TYP013"));
    let law = "law l(c: Channel<I64>) {\n  return true\n}\n";
    assert!(all_codes(law).contains(&"LAW004"), "{:?}", all_codes(law));
}

#[test]

fn replay_takes_the_number_of_threads_given_and_one_by_default() {
    let _s = serial();
    let dir = common::TestDir::with_files("channels-replay", &[("t.rift", &program(RACE))]);
    let rift = env!("CARGO_BIN_EXE_rift");
    let file = dir.join("t.rift");
    let trace = dir.join("run.trace");
    let recorded = std::process::Command::new(rift)
        .args(["run", "--tasks", "8", "--record"])
        .arg(&trace)
        .arg(&file)
        .output()
        .unwrap();
    assert!(recorded.status.success(), "{recorded:?}");
    for tasks in [None, Some("1"), Some("8")] {
        let mut cmd = std::process::Command::new(rift);
        cmd.arg("run");
        if let Some(n) = tasks {
            cmd.args(["--tasks", n]);
        }
        let replayed = cmd.arg("--replay").arg(&trace).arg(&file).output().unwrap();
        assert!(replayed.status.success(), "{tasks:?}: {replayed:?}");
        assert_eq!(replayed.stdout, recorded.stdout, "{tasks:?}");
    }
    // A replay reads `--tasks`: 0 threads is refused there as everywhere.
    let refused = std::process::Command::new(rift)
        .args(["run", "--tasks", "0", "--replay"])
        .arg(&trace)
        .arg(&file)
        .output()
        .unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(said.contains("--tasks needs at least 1 thread"), "{said}");
}

/// 998 tasks, each a short burst of channel operations: 499 producers that send 3
/// values each and 499 consumers that receive 3 each, on one channel of 4, and a task
/// that prints in the middle of its burst (for a host that panics at an effect). Not
/// the 1,000 of plan 083, which with `main` are 1,001 tasks alive at once: the count is
/// held under 1,000 live tasks until plan 090: each task that waits holds a mapping of
/// its own, and 10,000 of them made the kernel of macOS panic on 2026-11-15.
const BURSTS: &str = "function produce(c: Channel<I64>, k: I64) -> I64
effects { io }
{
  for i in list_range(0, 3) {
    send<I64>(c, k * 3 + i)
    if k == 250 && i == 1 {
      print(\"half\")
    }
  }
  return 3
}

function consume(c: Channel<I64>) -> I64 {
  var sum = 0
  for _ in list_range(0, 3) {
    match receive<I64>(c) {
      Some(v) => {
        sum = sum + v
      }
      None => {
        sum = sum - 1000000
      }
    }
  }
  return sum
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(4)
  var tasks: List<Task<I64>> = []
  for k in list_range(0, 499) {
    tasks = list_push<Task<I64>>(tasks, spawn produce(c, k))
    tasks = list_push<Task<I64>>(tasks, spawn consume(c))
  }
  var total = 0
  for t in tasks {
    total = total + wait<I64>(t)
  }
  print(text_of_int(total))
}
";

#[test]
fn short_bursts_of_998_tasks_on_28_threads_meet_a_step_limit_equal_to_their_steps() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(BURSTS))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for (mode, runs) in [(Native::Typed, 200), (Native::Tir, 20), (Native::Off, 20)] {
        let (one, _) = run_entry(&ws, main, Vec::new(), mode, None);
        assert_eq!(one.result, Ok("Unit".into()), "{mode:?}");
        assert_eq!(one.output, "half\n1121253\n", "{mode:?}");
        for _ in 0..runs {
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, Some(one.steps), 28);
            assert_eq!(o.result, Ok("Unit".into()), "{mode:?} at {}", one.steps);
            assert_eq!(o.steps, one.steps, "{mode:?}");
            assert_parallel_agrees(&one, &o, &format!("{mode:?} on 28 threads"));
        }
    }
}

#[test]
fn a_stop_at_any_point_of_998_tasks_on_28_threads_unmaps_every_stack_and_joins_every_thread() {
    let _s = serial();
    // The step limits fall all over the run, so the stop finds stack runs parked, ready
    // on a thread's queue, kept by a thread for itself, and running; a host that panics
    // stops the run at the print in the middle.
    let ws = workspace(&[("t.rift", &program(BURSTS))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        let (one, _) = run_entry(&ws, main, Vec::new(), mode, None);
        let limits_at: Vec<u64> = (1..=12).map(|i| one.steps * i / 13).collect();
        let before = threads();
        let run = || {
            for &limit in &limits_at {
                let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, Some(limit), 28);
                assert!(by_step_limit(&o), "{mode:?} at {limit}: {:?}", o.result);
            }
        };
        no_growth(run, &format!("{mode:?} at the step limits"));
        let panic_once = || {
            let r = catch_unwind(AssertUnwindSafe(|| {
                vm::run(&ws, main, Vec::new(), &mut Panics, limits(mode, None, 28))
            }));
            let payload = r.expect_err("the run panics");
            let message = payload.downcast::<String>().map(|m| *m).unwrap_or_default();
            assert_eq!(message, "the host cannot perform print", "{mode:?}");
        };
        no_growth(panic_once, &format!("{mode:?} after a panic"));
        no_thread_left(before, "a stop of 998 tasks");
        every_stack_unmapped("a stop of 998 tasks");
    }
}

#[test]
fn every_task_waits_on_28_threads_gives_the_same_list_each_of_500_times() {
    let _s = serial();
    // No task waits for a task: whether a `wait` runs a job nested or waits for it on
    // another thread changes the frames of the list, and that depends on timing.
    let src = program(
        "function hold(c: Channel<I64>, k: I64) -> I64 {
  if k > 0 {
    const _ = spawn hold(c, k - 1)
  }
  const _ = receive<I64>(c)
  return 0
}

function main() -> Unit {
  const c = channel<I64>(1)
  for k in list_range(0, 6) {
    const _ = spawn hold(c, k)
  }
  const _ = receive<I64>(c)
}
",
    );
    let expected = every_task_waits(&src);
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for (mode, runs) in [(Native::Typed, 500), (Native::Tir, 50), (Native::Off, 50)] {
        for _ in 0..runs {
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, false);
            let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, 28));
            let trap = r.expect_err("every task waits");
            assert_eq!(trap.message, "every task is waiting", "{mode:?}");
            assert_eq!(waiting(&ws, &trap), expected, "{mode:?}");
        }
    }
}

#[test]
fn a_run_whose_last_sender_is_slow_never_reports_every_task_waiting_on_28_threads() {
    let _s = serial();
    // Every task but one waits for most of the run: receivers on a channel and the
    // entry, which waits for them. The one sender counts first, and sends at the end.
    let src = program(
        "function slow(c: Channel<I64>, n: I64) -> I64 {
  var i = 0
  var s = 0
  while i < 20000 {
    s = (s + i) % 7
    i = i + 1
  }
  for k in list_range(0, n) {
    send<I64>(c, k + s - s)
  }
  return n
}

function take(c: Channel<I64>) -> I64 {
  return match receive<I64>(c) {
    Some(v) => v
    None => -1
  }
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  var takers: List<Task<I64>> = []
  for _ in list_range(0, 30) {
    takers = list_push<Task<I64>>(takers, spawn take(c))
  }
  const s = spawn slow(c, 30)
  var sum = 0
  for t in takers {
    sum = sum + wait<I64>(t)
  }
  print(text_of_int(sum + wait<I64>(s)))
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for (mode, runs) in [(Native::Typed, 500), (Native::Tir, 30), (Native::Off, 30)] {
        for _ in 0..runs {
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, None, 28);
            assert_eq!(o.result, Ok("Unit".into()), "{mode:?}");
            assert_eq!(o.output, "465\n", "{mode:?}");
        }
    }
}

/// `main` wakes a worker with a send, so the worker's stack run waits in the `next` slot
/// of `main`'s thread (`Here::ready_next`), and then counts as long as the worker does:
/// `spin(n)`.
fn behind_a_computation(n: i64) -> String {
    program(&format!(
        "function spin(n: I64) -> I64 {{
  var i = 0
  var s = 0
  while i < n {{
    s = (s + i) % 7
    i = i + 1
  }}
  return s
}}

function worker(c: Channel<I64>, n: I64) -> I64 {{
  var got = 0
  match receive<I64>(c) {{
    Some(v) => {{
      got = v
    }}
    None => {{
      got = 0
    }}
  }}
  return spin(n) + got
}}

function main() -> Unit
effects {{ io }}
{{
  const c = channel<I64>(1)
  const t = spawn worker(c, {n})
  const _ = spin(10000)
  send<I64>(c, 1)
  const a = spin({n})
  print(text_of_int(a + wait<I64>(t)))
}}
"
    ))
}

#[test]
fn a_run_in_a_threads_next_slot_behind_a_long_computation_is_taken_by_another_thread() {
    let _s = serial();
    // On a 2-vCPU (1 physical core) runner, two CPU-bound loops share a single core and
    // cannot reliably finish in under 1.8x the wall time of one.
    if std::thread::available_parallelism().map_or(1, |n| n.get()) <= 2 {
        return;
    }
    // One `spin` alone, and the program, which runs two: the second takes about the time
    // of one when another thread takes the worker from the slot, and twice it when the
    // worker waits there for `main`'s `spin` to end.
    let n = 20_000_000;
    let alone = workspace(&[(
        "t.rift",
        &behind_a_computation(n).replace("spawn worker(c, ", "spawn worker(c, 0 * "),
    )]);
    let both = workspace(&[("t.rift", &behind_a_computation(n))]);
    let wall = |ws: &Workspace| {
        let main = vm::find_entry(ws, None).unwrap();
        (0..3)
            .map(|_| {
                let t = std::time::Instant::now();
                let (o, _) = run_entry_tasks(ws, main, Vec::new(), Native::Typed, None, 8);
                assert_eq!(o.result, Ok("Unit".into()));
                t.elapsed()
            })
            .min()
            .unwrap()
    };
    let (one, two) = (wall(&alone), wall(&both));
    assert!(
        two.as_secs_f64() < 1.8 * one.as_secs_f64(),
        "two computations took {two:?}, one {one:?}"
    );
}

#[test]
fn a_stop_while_a_run_waits_in_a_threads_next_slot_unmaps_every_stack_and_joins_every_thread() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &behind_a_computation(200_000))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        let (one, _) = run_entry(&ws, main, Vec::new(), mode, None);
        // The limits fall in `main`'s second `spin`, while the worker may wait in the
        // slot, and around it.
        let limits_at: Vec<u64> = (1..=9).map(|i| one.steps * i / 10).collect();
        let before = threads();
        let run = || {
            for &limit in &limits_at {
                for tasks in [2, 8] {
                    let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, Some(limit), tasks);
                    assert!(by_step_limit(&o), "{mode:?} at {limit}: {:?}", o.result);
                }
            }
        };
        no_growth(run, &format!("{mode:?} at the step limits"));
        no_thread_left(before, "a stop while a run waits in a next slot");
        every_stack_unmapped("a stop while a run waits in a next slot");
    }
}

#[test]
fn a_task_the_entry_spawns_last_after_it_waited_in_a_channel_runs_on_one_thread_too() {
    let _s = serial();
    // The entry waits once, so the run on one thread moves to stack runs; the task it
    // spawns after that, and never waits for, runs before the program ends.
    let src = program(
        "function sender(c: Channel<I64>) -> Unit {
  send<I64>(c, 1)
}

function say() -> Unit
effects { io }
{
  print(\"the last task ran\")
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  const s = spawn sender(c)
  match receive<I64>(c) {
    Some(_) => {}
    None => {}
  }
  wait<Unit>(s)
  const t = spawn say()
  print(\"main returns\")
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in [1, 8] {
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, None, tasks);
            assert_eq!(o.result, Ok("Unit".into()), "{mode:?} on {tasks}");
            let mut lines: Vec<&str> = o.output.lines().collect();
            lines.sort();
            assert_eq!(
                lines,
                ["main returns", "the last task ran"],
                "{mode:?} on {tasks}"
            );
        }
    }
}

/// A task that sends a list of 200 numbers twice on a channel of capacity 1 that nobody
/// receives from, and a task that works until the step limit.
const HELD: &str = "function sender(c: Channel<List<I64>>) -> I64 {
  var xs: List<I64> = []
  var i = 0
  while i < 200 {
    xs = list_push<I64>(xs, i)
    i = i + 1
  }
  send<List<I64>>(c, xs)
  send<List<I64>>(c, xs)
  return list_length<I64>(xs)
}

function spin(n: I64) -> I64 {
  var i = 0
  while i < n {
    i = i + 1
  }
  return i
}

function main() -> Unit
effects { io }
{
  const c = channel<List<I64>>(1)
  const w = spawn spin(1000000)
  const s = spawn sender(c)
  print(text_of_int(wait<I64>(s) + wait<I64>(w)))
}
";

#[test]
fn a_send_that_waits_for_the_end_of_a_replay_frees_the_value_it_holds() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(HELD))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        // The run stops at its step limit while the second send waits with the list.
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, true);
        let r = vm::run(
            &ws,
            main,
            Vec::new(),
            &mut host,
            limits(mode, Some(5000), 1),
        );
        let trap = r.expect_err("the run stops at its step limit");
        let entries = host.recorded.take().unwrap();
        let stopped = rift::report::stopped(&ws, Some(&trap), host.stop.take(), &entries);
        let listed = stopped.as_ref().expect("the run did not end well");
        let sender = (listed.stop.tasks.iter()).find(|t| t.state == "send");
        assert!(sender.is_some(), "{mode:?}: {listed:?}");
        drop(host);
        let with = |stopped| {
            write_trace(&Trace {
                entry: "t.main".into(),
                program: "p".into(),
                entries: entries.clone(),
                returned: None,
                waiting: false,
                stopped,
            })
        };
        // With the record of the stop, and as a trace that does not have it.
        for trace in [with(stopped.clone()), with(None)] {
            for tasks in TASKS {
                let replay = || {
                    let mut out = Vec::new();
                    let mut host = ReplayHost::new(&mut out, read_trace(&trace).unwrap());
                    let limits = limits(mode, Some(5000), tasks);
                    let r = vm::run(&ws, main, Vec::new(), &mut host, limits);
                    let said = r.expect_err("the replay stops").message;
                    assert!(said.contains("more than 5000 steps"), "{mode:?}: {said}");
                    assert!(host.divergence.is_none(), "{mode:?} on {tasks}");
                };
                no_growth(
                    replay,
                    &format!("{mode:?} on {tasks}: a replay with a send that waits"),
                );
                every_stack_unmapped(&format!("{mode:?} on {tasks}"));
            }
        }
    }
}

#[test]
fn live_rendezvous_preserve_order_and_release_their_stacks_on_a_stop() {
    let _s = serial();
    let _bound = common::Bound::new("live channel handoffs", common::WAIT_BOUND);
    // The normal comparison helper records. Use a live host here to
    // exercise direct handoffs across many turns of the worker queue.
    let src = one_to_one(0, 1024);
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in [2, 8] {
            let before = threads();
            for budget in [None, Some(500)] {
                let mut out = Vec::new();
                let mut host = LiveHost::new(&mut out, false);
                let result = vm::run(
                    &ws,
                    main,
                    Vec::new(),
                    &mut host,
                    limits(mode, budget, tasks),
                );
                drop(host);
                match budget {
                    None => {
                        result.unwrap();
                        assert_eq!(out, b"1024 523776 in order\n1024\n", "{mode:?} on {tasks}");
                    }
                    Some(_) => {
                        let message = result.unwrap_err().message;
                        assert!(
                            message.contains("more than 500 steps"),
                            "{mode:?} on {tasks}: {message}"
                        );
                    }
                }
                every_stack_unmapped("after a live rendezvous");
                no_thread_left(before, "after a live rendezvous");
            }
        }
    }
}

#[test]
fn a_live_buffered_transfer_counts_each_step_once_with_and_without_a_limit() {
    let _s = serial();
    let _bound = common::Bound::new("live channel steps", common::WAIT_BOUND);
    let src = one_to_one(1, 1024);
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        let mut expected = None;
        for tasks in [1, 2, 8] {
            let run = |budget| {
                let mut out = Vec::new();
                let mut host = LiveHost::new(&mut out, false);
                let (result, stats) = vm::run_with_stats(
                    &ws,
                    main,
                    Vec::new(),
                    &mut host,
                    limits(mode, budget, tasks),
                );
                drop(host);
                every_stack_unmapped("after a buffered transfer");
                if result.is_ok() {
                    assert_eq!(out, b"1024 523776 in order\n1024\n", "{mode:?} on {tasks}");
                }
                (result, stats.steps)
            };
            let (result, steps) = run(None);
            result.unwrap();
            assert_eq!(*expected.get_or_insert(steps), steps, "{mode:?} on {tasks}");
            for limit in [u64::MAX, steps] {
                let (result, counted) = run(Some(limit));
                result.unwrap();
                assert_eq!(counted, steps, "{mode:?} on {tasks}");
            }
            let (result, counted) = run(Some(steps - 1));
            assert!(
                result
                    .unwrap_err()
                    .message
                    .contains(&format!("more than {} steps", steps - 1))
            );
            assert_eq!(counted, steps, "{mode:?} on {tasks}");
        }
    }
}

#[test]
fn live_readers_receive_every_message_once_across_close() {
    let _s = serial();
    let _bound = common::Bound::new("live channel exchange", common::WAIT_BOUND);
    let src = program(
        r#"type Message = record {
  index: I64
  label: Text
}

function writer(c: Channel<Message>, start: I64) -> Unit {
  for i in list_range(start, start + 128) {
    send<Message>(c, Message { index: i, label: text_of_int(i) })
  }
}

function reader(c: Channel<Message>) -> List<I64> {
  var indices: List<I64> = []
  while true {
    match receive<Message>(c) {
      Some(m) => {
        if m.label != text_of_int(m.index) { return [-1] }
        indices = list_push(indices, m.index)
      }
      None => break
    }
  }
  return indices
}

function main() -> Unit
effects { io }
{
  const c = channel<Message>(0)
  var writers: List<Task<Unit>> = []
  var readers: List<Task<List<I64>>> = []
  for k in list_range(0, 4) {
    readers = list_push(readers, spawn reader(c))
    writers = list_push(writers, spawn writer(c, 128 * k))
  }
  for w in writers { wait<Unit>(w) }
  close<Message>(c)
  var all: List<I64> = []
  for r in readers {
    all = list_concat(all, wait<List<I64>>(r))
  }
  if list_sort(all) == list_range(0, 512) { print("complete") }
}
"#,
    );
    for capacity in [0, 1, 7, 64] {
        let src = src.replace(
            "channel<Message>(0)",
            &format!("channel<Message>({capacity})"),
        );
        let ws = workspace(&[("t.rift", &src)]);
        let main = vm::find_entry(&ws, None).unwrap();
        for mode in MODES {
            for tasks in [2, 8] {
                let mut out = Vec::new();
                let mut host = LiveHost::new(&mut out, false);
                vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks)).unwrap();
                drop(host);
                assert_eq!(out, b"complete\n", "{mode:?} on {tasks} workers");
                every_stack_unmapped("after many readers and writers");
            }
        }
    }
}

#[test]
fn unbuffered_channel_blocks_send_without_receiver_and_detects_deadlock() {
    let _s = serial();
    let src = program(
        r#"function main() -> Unit {
  const c = channel<I64>(0)
  send<I64>(c, 1)
}
"#,
    );
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, false);
            let trap = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks))
                .expect_err("send on channel(0) without receiver must deadlock");
            assert!(
                trap.message.contains("every task is waiting"),
                "{mode:?} on {tasks}: {}",
                trap.message
            );
            assert!(
                waiting(&ws, &trap).iter().any(|w| w.contains("send")),
                "{mode:?} on {tasks}: {:?}",
                waiting(&ws, &trap)
            );
        }
    }
}

#[test]
fn unbuffered_channel_many_to_many_select_timeout_cancel_and_replay() {
    let _s = serial();
    let src = program(
        r#"function producer(c: Channel<I64>, base: I64, count: I64) -> Unit {
  var i = 0
  while i < count {
    send<I64>(c, base + i)
    i = i + 1
  }
}

function select_sender(c: Channel<I64>, v: I64) -> Unit {
  select {
    send<I64>(c, v) => {}
  }
}

function select_receiver(c: Channel<I64>) -> I64 {
  var got = -1
  select {
    receive<I64>(c) as x => {
      match x {
        Some(v) => got = v
        None => got = -2
      }
    }
  }
  return got
}

function main() -> Unit
effects { io, clock }
{
  // 1. Many-to-many rendezvous across 4 producers and 2 consumers.
  const c = channel<I64>(0)
  const p1 = spawn producer(c, 0, 50)
  const p2 = spawn producer(c, 50, 50)
  const p3 = spawn producer(c, 100, 50)
  const p4 = spawn producer(c, 150, 50)
  var total = 0
  var seen = 0
  while seen < 200 {
    match receive<I64>(c) {
      Some(v) => {
        total = total + v
        seen = seen + 1
      }
      None => break
    }
  }
  wait<Unit>(p1)
  wait<Unit>(p2)
  wait<Unit>(p3)
  wait<Unit>(p4)
  close<I64>(c)

  // 2. select send <-> select receive on channel(0).
  const s = channel<I64>(0)
  const sr = spawn select_receiver(s)
  const ss = spawn select_sender(s, 777)
  wait<Unit>(ss)
  const got = wait<I64>(sr)
  close<I64>(s)

  // 3. receive_within timeout on empty channel(0) and handoff when sender arrives.
  const t = channel<I64>(0)
  const timed = match receive_within<I64>(t, 10) {
    Ok(_) => -100
    Err(e) => if e == timed_out() { 1 } else { -200 }
  }
  const ts = spawn select_sender(t, 42)
  const got_timed = match receive_within<I64>(t, 2000) {
    Ok(Some(v)) => v
    _ => -300
  }
  wait<Unit>(ts)

  // 4. cancel wakes a task blocked in send on channel(0).
  const stuck = spawn select_sender(t, 99)
  sleep_ms(10)
  const cancelled = match cancel<Unit>(stuck) {
    None => 1
    Some(_) => -400
  }
  close<I64>(t)

  print(text_of_int(total + got + timed + got_timed + cancelled))
}
"#,
    );
    let expected = format!("{}\n", (0..200i64).sum::<i64>() + 777 + 1 + 42 + 1);
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        // Record on 8 threads, replay on 1 and 8 threads!
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, true);
        let val = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, 8))
            .unwrap_or_else(|t| panic!("{mode:?} live failed: {}", t.message));
        let entries = host.recorded.take().unwrap();
        drop(host);
        let live_out = String::from_utf8(out).unwrap();
        assert_eq!(live_out, expected, "{mode:?} live");
        let trace = write_trace(&Trace {
            entry: "t.main".into(),
            program: "p".into(),
            entries,
            returned: Some(rift::host::Returned::of_value(&val)),
            waiting: false,
            stopped: None,
        });
        for tasks in TASKS {
            let mut rout = Vec::new();
            let mut rhost = ReplayHost::new(&mut rout, read_trace(&trace).unwrap());
            vm::run(&ws, main, Vec::new(), &mut rhost, limits(mode, None, tasks))
                .unwrap_or_else(|t| panic!("{mode:?} replay on {tasks} failed: {}", t.message));
            assert!(rhost.divergence.is_none(), "{mode:?} replay on {tasks}");
            drop(rhost);
            assert_eq!(
                String::from_utf8(rout).unwrap(),
                expected,
                "{mode:?} replay on {tasks}"
            );
        }
    }
}

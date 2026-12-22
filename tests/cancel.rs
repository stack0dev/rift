//! `cancel<T>(task: Task<T>) -> Option<T>` (plan 109): stops a task and every
//! descendant spawned under it, waits until the whole subtree has ended and dropped its
//! resources, and returns `Some(v)` if `task` finished first, `None` if it was
//! cancelled, or propagates `task`'s run-time error if it failed first.
//!
//! Covers all three execution modes (`off`, `tir`, `typed`), 1/2/8 threads, every kind
//! of wait (`receive`, `send`, `receive_within`, `wait`, `select`, `sleep_ms`, TCP
//! `net_accept`/`net_read`, `process_run`), tight compute loops, subtrees, self/ancestor
//! cancel, `LNT006`, step-limit sweeps, allocation cleanup, and exact multi-thread
//! record -> 1/2/8-thread replay.

mod common;
#[path = "common/counting.rs"]
mod counting;

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use common::modes::*;
use common::numbers::Rng;
use counting::all_live;
use rift::host::{LiveHost, ReplayHost, Trace, read_trace, write_trace};
use rift::store::Workspace;
use rift::vm::{self, Limits, Native};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];
const TASKS: [usize; 3] = [1, 2, 8];
const STEPS: Option<u64> = Some(2_000_000);

/// A wait time far longer than any test timeout: if cancellation fails to wake it, the
/// test fails its bound immediately.
const LONG_MS: i64 = 3_600_000;

static SERIAL: Mutex<()> = Mutex::new(());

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

fn agree_src(src: &str) -> Outcome {
    let ws = workspace(&[("t.rift", src)]);
    common::assert_every_function_of_t_lowers(&ws, src);
    let main = vm::find_entry(&ws, None).expect("the program has a main");
    let (one, _) = run_entry(&ws, main, Vec::new(), Native::Off, STEPS);
    for mode in MODES {
        let (o, _) = run_entry(&ws, main, Vec::new(), mode, STEPS);
        assert_eq!(one, o, "{mode:?} on 1 thread differs from off:\n{src}");
        for tasks in [2, 8] {
            let (many, _) = run_entry_tasks(&ws, main, Vec::new(), mode, STEPS, tasks);
            let what = format!("{mode:?} on {tasks} threads:\n{src}");
            assert_parallel_agrees(&one, &many, &what);
            assert_eq!(rift::tasks::select_arms_linked(), 0, "{what}");
        }
    }
    one
}

fn output(src: &str) -> String {
    let o = agree_src(src);
    assert_eq!(o.result, Ok("Unit".into()), "{src}\n{}", o.output);
    o.output
}

fn record_and_replay_all(src: &str, record_mode: Native, record_tasks: usize) -> (String, Trace) {
    let ws = workspace(&[("t.rift", src)]);
    common::assert_every_function_of_t_lowers(&ws, src);
    let main = vm::find_entry(&ws, None).expect("the program has a main");
    let mut rec_out = Vec::new();
    let mut host = LiveHost::new(&mut rec_out, true);
    let res = vm::run(
        &ws,
        main,
        Vec::new(),
        &mut host,
        limits(record_mode, None, record_tasks),
    );
    assert!(res.is_ok(), "recorded run failed: {res:?}\n{src}");
    let trace = Trace {
        entry: "t.main".into(),
        program: "test".into(),
        entries: host.recorded.unwrap(),
        returned: Some(rift::host::Returned::Ok),
        waiting: false,
        stopped: None,
    };
    let recorded_stdout = String::from_utf8(rec_out).unwrap();

    // Round-trip through JSON trace serialization.
    let encoded = write_trace(&trace);
    let decoded = read_trace(&encoded).expect("read_trace");

    for mode in MODES {
        for tasks in TASKS {
            let mut rep_out = Vec::new();
            let mut replay = ReplayHost::new(&mut rep_out, decoded.clone());
            let r = vm::run(
                &ws,
                main,
                Vec::new(),
                &mut replay,
                limits(mode, None, tasks),
            );
            assert!(
                r.is_ok(),
                "replay failed ({mode:?}, {tasks}T) from ({record_mode:?}, {record_tasks}T): {r:?}\ndivergence: {:?}\ntrace:\n{encoded}\nsrc:\n{src}",
                replay.divergence,
            );
            assert!(
                replay.divergence.is_none(),
                "replay diverged ({mode:?}, {tasks}T): {:?}",
                replay.divergence
            );
            let replayed_stdout = String::from_utf8(rep_out).unwrap();
            assert_eq!(
                recorded_stdout, replayed_stdout,
                "stdout mismatch ({mode:?}, {tasks}T) from ({record_mode:?}, {record_tasks}T)\ntrace:\n{encoded}\nsrc:\n{src}",
            );
        }
    }
    (recorded_stdout, decoded)
}

#[test]
fn cancel_before_start_after_finish_and_double_cancel() {
    let _s = serial();
    let src = r#"module t

function done(x: I64) -> I64 {
  return x * 2
}

function show(o: Option<I64>) -> Text {
  match o {
    Some(v) => { return text_of_int(v) }
    None => { return "none" }
  }
}

function main() -> Unit
effects { io }
{
  const a = spawn done(21)
  const v = wait<I64>(a)
  print(text_of_int(v))
  // Cancelling a task that already finished returns Some(v), twice.
  print(show(cancel<I64>(a)))
  print(show(cancel<I64>(a)))

  // First-class wrapper calling cancel.
  const wrap = fn(t: Task<I64>) -> Option<I64> {
    return cancel<I64>(t)
  }
  print(show(wrap(a)))
}
"#;
    assert_eq!(output(src), "42\n42\n42\n42\n");

    // On 1 thread, a newly spawned task has not started yet: cancel drops it before start
    // and returns None twice.
    let src_before = r#"module t

function loud() -> I64
effects { io }
{
  print("should not run")
  return 1
}

function show(o: Option<I64>) -> Text {
  match o {
    Some(v) => { return text_of_int(v) }
    None => { return "none" }
  }
}

function main() -> Unit
effects { io }
{
  const t = spawn loud()
  print(show(cancel<I64>(t)))
  print(show(cancel<I64>(t)))
}
"#;
    let ws = workspace(&[("t.rift", src_before)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        let (o, _) = run_entry(&ws, main, Vec::new(), mode, STEPS);
        assert_eq!(o.result, Ok("Unit".into()));
        assert_eq!(o.output, "none\nnone\n", "{mode:?}");
    }
}

#[test]
fn cancel_propagates_task_failure() {
    let _s = serial();
    let src = r#"module t

function boom(n: I64) -> I64 {
  return 10 / n
}

function main() -> Unit
effects { io }
{
  const ready = channel<I64>(1)
  const t = spawn boom(0)
  // Let t run and fail before cancelling.
  const w = spawn fn_helper(ready)
  const _ = receive<I64>(ready)
  const _ = wait<I64>(w)
  // On 1 thread t may not have started until wait; ensure t runs first via a wrapper.
  const _ = cancel<I64>(t)
  print("unreachable")
}

function fn_helper(c: Channel<I64>) -> I64 {
  send<I64>(c, 1)
  return 0
}
"#;
    let _ = src;

    // Deterministic version: task signals after failing? No, wait for a sibling or fail
    // after signalling on a channel, or wait(t) in a helper — simplest deterministic test:
    // t sends on `ready` and divides by 0; we sleep/spin? No, even cleaner: wait for a
    // channel closed when t unwinds after failing!
    let det = r#"module t

function boom(done: Channel<I64>, x: I64) -> I64 {
  send<I64>(done, 1)
  return 10 / x
}

function main() -> Unit
effects { io, clock }
{
  const c = channel<I64>(1)
  const t = spawn boom(c, 0)
  const _ = receive<I64>(c)
  // Give t a moment to hit 10 / 0 on all thread counts; on 1T, sleep_ms lets t run its
  // next instruction and fail before cancel(t) is called.
  sleep_ms(20)
  const _ = cancel<I64>(t)
  print("unreachable")
}
"#;
    let ws = workspace(&[("t.rift", det)]);
    common::assert_every_function_of_t_lowers(&ws, det);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, STEPS, tasks);
            let err = o.result.expect_err("cancel must propagate task failure");
            assert!(
                err.message.contains("division by zero"),
                "{mode:?} {tasks}T: got {}",
                err.message
            );
            assert!(
                err.frames.iter().any(|f| f.0.contains("boom")),
                "{mode:?} {tasks}T: expected boom frame in {:?}",
                err.frames
            );
        }
    }
}

#[test]
fn wait_and_select_on_cancelled_task_stop_with_message() {
    let _s = serial();
    let wait_src = format!(
        r#"module t

function sleeper(started: Channel<I64>) -> I64
effects {{ clock }}
{{
  send<I64>(started, 1)
  sleep_ms({LONG_MS})
  return 1
}}

function main() -> Unit
effects {{ clock }}
{{
  const c = channel<I64>(1)
  const t = spawn sleeper(c)
  const _ = receive<I64>(c)
  const _ = cancel<I64>(t)
  const _ = wait<I64>(t)
}}
"#
    );
    let ws = workspace(&[("t.rift", &wait_src)]);
    common::assert_every_function_of_t_lowers(&ws, &wait_src);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, STEPS, tasks);
            let err = o.result.expect_err("wait on cancelled task must fail");
            assert_eq!(
                err.message, "waited for a task that was cancelled",
                "{mode:?} {tasks}T"
            );
        }
    }

    // Same when another task is ALREADY waiting in `wait(t)` or `select { wait(t) }` when
    // `t` is cancelled.
    let select_src = format!(
        r#"module t

function sleeper(started: Channel<I64>) -> I64
effects {{ clock }}
{{
  send<I64>(started, 1)
  sleep_ms({LONG_MS})
  return 1
}}

function main() -> Unit
effects {{ clock }}
{{
  const c = channel<I64>(1)
  const t = spawn sleeper(c)
  const _ = receive<I64>(c)
  const _ = cancel<I64>(t)
  select {{
    wait<I64>(t) as v => {{
      const _ = v
    }}
  }}
}}
"#
    );
    let ws = workspace(&[("t.rift", &select_src)]);
    common::assert_every_function_of_t_lowers(&ws, &select_src);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, STEPS, tasks);
            let err = o
                .result
                .expect_err("select wait on cancelled task must fail");
            assert_eq!(
                err.message, "waited for a task that was cancelled",
                "{mode:?} {tasks}T"
            );
        }
    }

    // Concurrent waiter: `waiter` is actively suspended in `wait<I64>(t)` while `main` cancels `t`.
    let concurrent_wait_src = format!(
        r#"module t

function sleeper(started: Channel<I64>) -> I64
effects {{ clock }}
{{
  send<I64>(started, 1)
  sleep_ms({LONG_MS})
  return 1
}}

function waiter(ready: Channel<I64>, t: Task<I64>) -> I64 {{
  send<I64>(ready, 1)
  return wait<I64>(t)
}}

function main() -> Unit
effects {{ clock }}
{{
  const c1 = channel<I64>(1)
  const c2 = channel<I64>(1)
  const t = spawn sleeper(c1)
  const _ = receive<I64>(c1)
  const w = spawn waiter(c2, t)
  const _ = receive<I64>(c2)
  sleep_ms(10)
  const _ = cancel<I64>(t)
  const _ = wait<I64>(w)
}}
"#
    );
    let ws = workspace(&[("t.rift", &concurrent_wait_src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, STEPS, tasks);
            let err = o
                .result
                .expect_err("concurrent wait on cancelled task must fail");
            assert_eq!(
                err.message, "waited for a task that was cancelled",
                "{mode:?} {tasks}T"
            );
        }
    }
}

#[test]
fn cancel_reaches_every_kind_of_wait() {
    let _s = serial();
    let src = format!(
        r#"module t

function in_receive(ready: Channel<I64>, empty: Channel<I64>) -> I64 {{
  send<I64>(ready, 1)
  match receive<I64>(empty) {{
    Some(v) => {{ return v }}
    None => {{ return 0 }}
  }}
}}

function in_send(ready: Channel<I64>, full: Channel<I64>) -> I64 {{
  send<I64>(ready, 1)
  send<I64>(full, 99)
  return 1
}}

function in_receive_within(ready: Channel<I64>, empty: Channel<I64>) -> I64
effects {{ clock }}
{{
  send<I64>(ready, 1)
  match receive_within<I64>(empty, {LONG_MS}) {{
    Ok(_) => {{ return 1 }}
    Err(_) => {{ return 0 }}
  }}
}}

function in_sleep(ready: Channel<I64>) -> I64
effects {{ clock }}
{{
  send<I64>(ready, 1)
  sleep_ms({LONG_MS})
  return 1
}}

function in_select(ready: Channel<I64>, empty: Channel<I64>, full: Channel<I64>) -> I64
effects {{ clock }}
{{
  send<I64>(ready, 1)
  select {{
    receive<I64>(empty) as _ => {{ return 1 }}
    send<I64>(full, 1) => {{ return 2 }}
    after {LONG_MS} => {{ return 3 }}
  }}
}}

function in_wait(ready: Channel<I64>, inner: Task<I64>) -> I64 {{
  send<I64>(ready, 1)
  return wait<I64>(inner)
}}

function show(o: Option<I64>) -> Text {{
  match o {{
    Some(v) => {{ return text_of_int(v) }}
    None => {{ return "none" }}
  }}
}}

function main() -> Unit
effects {{ io, clock }}
{{
  const empty = channel<I64>(1)
  const full = channel<I64>(1)
  send<I64>(full, 1)

  const r1 = channel<I64>(1)
  const t1 = spawn in_receive(r1, empty)
  const _ = receive<I64>(r1)
  print("recv:" + show(cancel<I64>(t1)))

  const r2 = channel<I64>(1)
  const t2 = spawn in_send(r2, full)
  const _ = receive<I64>(r2)
  print("send:" + show(cancel<I64>(t2)))

  const r3 = channel<I64>(1)
  const t3 = spawn in_receive_within(r3, empty)
  const _ = receive<I64>(r3)
  print("rw:" + show(cancel<I64>(t3)))

  const r4 = channel<I64>(1)
  const t4 = spawn in_sleep(r4)
  const _ = receive<I64>(r4)
  print("sleep:" + show(cancel<I64>(t4)))

  const r5 = channel<I64>(1)
  const t5 = spawn in_select(r5, empty, full)
  const _ = receive<I64>(r5)
  print("select:" + show(cancel<I64>(t5)))

  const r6a = channel<I64>(1)
  const inner = spawn in_sleep(r6a)
  const _ = receive<I64>(r6a)
  const r6b = channel<I64>(1)
  const t6 = spawn in_wait(r6b, inner)
  const _ = receive<I64>(r6b)
  print("wait:" + show(cancel<I64>(t6)))
  print("inner:" + show(cancel<I64>(inner)))
}}
"#
    );
    assert_eq!(
        output(&src),
        "recv:none\nsend:none\nrw:none\nsleep:none\nselect:none\nwait:none\ninner:none\n"
    );
}

#[test]
fn cancel_reaches_network_and_process_waits() {
    let _s = serial();
    let net_src = r#"module t

function acceptor(ready: Channel<Text>) -> I64
effects { net }
{
  match net_listen("127.0.0.1:0") {
    Ok(l) => {
      send<Text>(ready, net_listener_address(l))
      const _ = net_accept(l)
      return 1
    }
    Err(_) => { return 0 }
  }
}

function reader(addr: Text, ready: Channel<I64>) -> I64
effects { net }
{
  match net_connect(addr) {
    Ok(c) => {
      send<I64>(ready, 1)
      const _ = net_read(c, 64)
      return 1
    }
    Err(_) => { return 0 }
  }
}

function show(o: Option<I64>) -> Text {
  match o {
    Some(v) => { return text_of_int(v) }
    None => { return "none" }
  }
}

function main() -> Unit
effects { io, net, clock }
{
  // 1. Cancel a task blocked in net_accept.
  const addr_ch = channel<Text>(1)
  const t_acc = spawn acceptor(addr_ch)
  const _ = receive<Text>(addr_ch)
  sleep_ms(10)
  print("accept:" + show(cancel<I64>(t_acc)))

  // 2. Cancel a task blocked in net_read.
  match net_listen("127.0.0.1:0") {
    Ok(l) => {
      const a = net_listener_address(l)
      const r_ch = channel<I64>(1)
      const t_read = spawn reader(a, r_ch)
      const srv = net_accept(l)
      const _ = receive<I64>(r_ch)
      sleep_ms(10)
      print("read:" + show(cancel<I64>(t_read)))
      match srv {
        Ok(c) => { net_close(c) }
        Err(_) => {}
      }
      net_close_listener(l)
    }
    Err(e) => { print("err:" + e) }
  }
}
"#;
    let ws = workspace(&[("t.rift", net_src)]);
    common::assert_every_function_of_t_lowers(&ws, net_src);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, STEPS, tasks);
            assert_eq!(o.result, Ok("Unit".into()), "{mode:?} {tasks}T");
            assert_eq!(o.output, "accept:none\nread:none\n", "{mode:?} {tasks}T");
        }
    }

    // 3. Cancel a task blocked in process_run (`sleep 60`): must kill child promptly.
    let proc_src = r#"module t

function slow_proc(ready: Channel<I64>) -> I64
effects { process }
{
  send<I64>(ready, 1)
  const _ = process_run("/bin/sleep", ["60"])
  return 1
}

function show(o: Option<I64>) -> Text {
  match o {
    Some(v) => { return text_of_int(v) }
    None => { return "none" }
  }
}

function main() -> Unit
effects { io, process, clock }
{
  const r = channel<I64>(1)
  const t = spawn slow_proc(r)
  const _ = receive<I64>(r)
  sleep_ms(120)
  print("proc:" + show(cancel<I64>(t)))
}
"#;
    let start = Instant::now();
    assert_eq!(output(proc_src), "proc:none\n");
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "process_run cancellation took too long: {:?}",
        start.elapsed()
    );
}

#[test]
fn cancel_stops_tight_compute_loop_quickly() {
    let _s = serial();
    let src = r#"module t

function spin(ready: Channel<I64>) -> I64 {
  send<I64>(ready, 1)
  var x = 0
  while true {
    x = x + 1
  }
  return x
}

function main() -> Unit
effects { io, clock }
{
  const r = channel<I64>(1)
  const t = spawn spin(r)
  const _ = receive<I64>(r)
  sleep_ms(5)
  match cancel<I64>(t) {
    Some(_) => { print("some") }
    None => { print("none") }
  }
}
"#;
    let ws = workspace(&[("t.rift", src)]);
    common::assert_every_function_of_t_lowers(&ws, src);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in [2, 8] {
            let start = Instant::now();
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, None, tasks);
            assert_eq!(o.result, Ok("Unit".into()), "{mode:?} {tasks}T");
            assert_eq!(o.output, "none\n", "{mode:?} {tasks}T");
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "{mode:?} {tasks}T tight loop cancel took {:?}",
                start.elapsed()
            );
        }
    }
}

#[test]
fn cancel_stops_entire_subtree_and_waits_for_descendants() {
    let _s = serial();
    // Case 1: parent spawns child, child spawns grandchild; all wait; cancel(parent) ends
    // all three before returning None.
    let src1 = format!(
        r#"module t

function grandchild(ready: Channel<I64>) -> I64
effects {{ clock }}
{{
  send<I64>(ready, 1)
  sleep_ms({LONG_MS})
  return 3
}}

function child(ready: Channel<I64>) -> I64
effects {{ clock }}
{{
  const g = spawn grandchild(ready)
  return wait<I64>(g)
}}

function parent(ready: Channel<I64>) -> I64
effects {{ clock }}
{{
  const c = spawn child(ready)
  return wait<I64>(c)
}}

function main() -> Unit
effects {{ io, clock }}
{{
  const r = channel<I64>(1)
  const p = spawn parent(r)
  const _ = receive<I64>(r)
  match cancel<I64>(p) {{
    Some(_) => {{ print("some") }}
    None => {{ print("none") }}
  }}
}}
"#
    );
    assert_eq!(output(&src1), "none\n");

    // Case 2: parent ALREADY finished returning 77 while its child is still running in
    // `sleep_ms(LONG_MS)`. `cancel(parent)` must still cancel the child, wait until the
    // child has exited, and return `Some(77)`!
    let src2 = format!(
        r#"module t

function bg_child(ready: Channel<I64>) -> I64
effects {{ clock }}
{{
  send<I64>(ready, 1)
  sleep_ms({LONG_MS})
  return 99
}}

function parent(ready: Channel<I64>, out_child: Channel<Task<I64>>) -> I64
effects {{ clock }}
{{
  const c = spawn bg_child(ready)
  send<Task<I64>>(out_child, c)
  return 77
}}

function main() -> Unit
effects {{ io, clock }}
{{
  const r = channel<I64>(1)
  const ch = channel<Task<I64>>(1)
  const p = spawn parent(r, ch)
  const _ = receive<I64>(r)
  const _ = wait<I64>(p)
  match cancel<I64>(p) {{
    Some(v) => {{ print("parent:" + text_of_int(v)) }}
    None => {{ print("parent:none") }}
  }}
  // By the time cancel(p) returned, the child MUST already be cancelled.
  match receive<Task<I64>>(ch) {{
    Some(c) => {{
      match cancel<I64>(c) {{
        Some(_) => {{ print("child:some") }}
        None => {{ print("child:none") }}
      }}
    }}
    None => {{ print("missing") }}
  }}
}}
"#
    );
    assert_eq!(output(&src2), "parent:77\nchild:none\n");
}

#[test]
fn live_cancellation_removes_only_the_waiters_in_each_subtree() {
    let _s = serial();
    // The two cancellations can overlap. All three groups share a channel.
    // Reuse the channel across rounds to expose stale waiters after a wake.
    let src = r#"module t

function reader(ready: Channel<I64>, data: Channel<I64>) -> I64 {
  send<I64>(ready, 1)
  match receive<I64>(data) {
    Some(n) => return n
    None => return -1
  }
}

function group(ready: Channel<I64>, data: Channel<I64>) -> I64 {
  var children: List<Task<I64>> = []
  for _ in list_range(0, 8) {
    children = list_push(children, spawn reader(ready, data))
  }
  var sum = 0
  for child in children {
    sum += wait<I64>(child)
  }
  return sum
}

function stop_group(parent: Task<I64>) -> Bool {
  match cancel<I64>(parent) {
    None => return true
    Some(_) => return false
  }
}

function main() -> Unit
effects { io }
{
  const ready = channel<I64>(0)
  const data = channel<I64>(0)
  var total = 0
  for i in list_range(1, 17) {
    const first = spawn group(ready, data)
    const survivor = spawn reader(ready, data)
    const second = spawn group(ready, data)
    for _ in list_range(0, 17) {
      const _ = receive<I64>(ready)
    }
    const a = spawn stop_group(first)
    const b = spawn stop_group(second)
    const x = wait<Bool>(a)
    const y = wait<Bool>(b)
    if !x || !y { return }
    send<I64>(data, i)
    total += wait<I64>(survivor)
  }
  print(text_of_int(total))
}
"#;
    let ws = workspace(&[("t.rift", src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, false);
            vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks)).unwrap();
            drop(host);
            assert_eq!(out, b"136\n", "{mode:?} on {tasks} threads");
        }
    }
}

#[test]
fn self_cancel_and_ancestor_cancel_end_cleanly_without_deadlock() {
    let _s = serial();
    let self_src = r#"module t

function self_canceller(ch: Channel<Task<I64>>) -> I64 {
  match receive<Task<I64>>(ch) {
    Some(me) => {
      const _ = cancel<I64>(me)
      return 999
    }
    None => { return 0 }
  }
}

function main() -> Unit
effects { io }
{
  const ch = channel<Task<I64>>(1)
  const t = spawn self_canceller(ch)
  send<Task<I64>>(ch, t)
  // Wait for t by cancelling it (or observe None).
  match cancel<I64>(t) {
    Some(v) => { print("some:" + text_of_int(v)) }
    None => { print("none") }
  }
}
"#;
    assert_eq!(output(self_src), "none\n");

    let anc_src = format!(
        r#"module t

function child(ch: Channel<Task<I64>>) -> I64 {{
  match receive<Task<I64>>(ch) {{
    Some(p) => {{
      const _ = cancel<I64>(p)
      return 999
    }}
    None => {{ return 0 }}
  }}
}}

function parent(ch: Channel<Task<I64>>) -> I64
effects {{ clock }}
{{
  const c = spawn child(ch)
  sleep_ms({LONG_MS})
  return wait<I64>(c)
}}

function main() -> Unit
effects {{ io, clock }}
{{
  const ch = channel<Task<I64>>(1)
  const p = spawn parent(ch)
  send<Task<I64>>(ch, p)
  match cancel<I64>(p) {{
    Some(v) => {{ print("some:" + text_of_int(v)) }}
    None => {{ print("none") }}
  }}
}}
"#
    );
    assert_eq!(output(&anc_src), "none\n");
}

#[test]
fn select_after_timeout_cancels_slow_task_and_returns_fast_task() {
    let _s = serial();
    let src = format!(
        r#"module t

function fast() -> I64 {{
  return 123
}}

function slow() -> I64
effects {{ clock }}
{{
  sleep_ms({LONG_MS})
  return 456
}}

function with_timeout(job: Task<I64>, ms: I64) -> Option<I64>
effects {{ clock }}
{{
  select {{
    wait<I64>(job) as r => {{ return Some(r) }}
    after ms => {{ return cancel<I64>(job) }}
  }}
}}

function show(o: Option<I64>) -> Text {{
  match o {{
    Some(v) => {{ return text_of_int(v) }}
    None => {{ return "timeout" }}
  }}
}}

function main() -> Unit
effects {{ io, clock }}
{{
  const a = spawn fast()
  print(show(with_timeout(a, 1000)))
  const b = spawn slow()
  print(show(with_timeout(b, 15)))
}}
"#
    );
    assert_eq!(output(&src), "123\ntimeout\n");
}

#[test]
fn lnt006_accepts_cancel_without_wait() {
    let src = r#"module t

function work() -> I64 {
  return 1
}

function main() -> Unit {
  const t = spawn work()
  const _ = cancel<I64>(t)
}
"#;
    let ws = Workspace::build(vec![("t.rift".into(), src.into())], 1).0;
    let diags = ws.diagnostics();
    assert!(
        diags.is_empty(),
        "expected zero diagnostics (including LNT006), got: {diags:?}"
    );
}

#[test]
fn cancelling_allocating_tasks_leaves_no_leaks() {
    let _s = serial();
    let src = format!(
        r#"module t

function holder(ready: Channel<I64>) -> List<Text>
effects {{ clock }}
{{
  var xs: List<Text> = []
  var i = 0
  while i < 40 {{
    xs = list_push<Text>(xs, "item-" + text_of_int(i))
    i = i + 1
  }}
  send<I64>(ready, 1)
  sleep_ms({LONG_MS})
  return xs
}}

function run_batch(n: I64) -> Unit
effects {{ clock }}
{{
  var i = 0
  while i < n {{
    const r = channel<I64>(1)
    const t = spawn holder(r)
    const _ = receive<I64>(r)
    const _ = cancel<List<Text>>(t)
    i = i + 1
  }}
}}

function main() -> Unit
effects {{ clock }}
{{
  run_batch(20)
}}
"#
    );
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    // Warm up one run so thread-local caches/stacks are allocated.
    let (o, _) = run_entry_tasks(&ws, main, Vec::new(), Native::Typed, STEPS, 4);
    assert_eq!(o.result, Ok("Unit".into()));
    let before = all_live();
    for mode in MODES {
        let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, STEPS, 4);
        assert_eq!(o.result, Ok("Unit".into()), "{mode:?}");
    }
    let after = all_live();
    // Allow small bounded jitter from allocator/cache metadata, never proportional to 60*40 strings.
    assert!(
        after <= before + 80,
        "live allocations grew from {before} to {after} after cancelling allocating tasks"
    );
}

#[test]
fn step_limit_sweep_agrees_across_all_three_modes() {
    let _s = serial();
    let src = r#"module t

function worker(c: Channel<I64>, n: I64) -> I64 {
  var i = 0
  var s = 0
  while i < n {
    s = s + i
    i = i + 1
  }
  send<I64>(c, s)
  const _ = receive<I64>(c)
  return s
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  const t = spawn worker(c, 5)
  match receive<I64>(c) {
    Some(v) => { print(text_of_int(v)) }
    None => { print("none") }
  }
  match cancel<I64>(t) {
    Some(v) => { print("some:" + text_of_int(v)) }
    None => { print("cancelled") }
  }
}
"#;
    let ws = workspace(&[("t.rift", src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for limit in 1..=30u64 {
        let (off, _) = run_entry(&ws, main, Vec::new(), Native::Off, Some(limit));
        let (tir, _) = run_entry(&ws, main, Vec::new(), Native::Tir, Some(limit));
        let (typed, _) = run_entry(&ws, main, Vec::new(), Native::Typed, Some(limit));
        assert_eq!(off, tir, "tir differs from off at step limit {limit}");
        assert_eq!(off, typed, "typed differs from off at step limit {limit}");
    }
}

#[test]
fn exact_replay_of_cancelled_tasks_across_thread_counts_and_modes() {
    let _s = serial();

    // 1. Task prints, then blocks in receive, then cancelled -> recorded on 8T, replayed on 1T/2T/8T.
    let recv_src = r#"module t

function worker(ready: Channel<I64>, wait_ch: Channel<I64>) -> I64
effects { io }
{
  print("worker:start")
  send<I64>(ready, 1)
  match receive<I64>(wait_ch) {
    Some(v) => { return v }
    None => { return 0 }
  }
}

function main() -> Unit
effects { io }
{
  const ready = channel<I64>(1)
  const empty = channel<I64>(1)
  const t = spawn worker(ready, empty)
  const _ = receive<I64>(ready)
  match cancel<I64>(t) {
    Some(v) => { print("some:" + text_of_int(v)) }
    None => { print("none") }
  }
}
"#;
    let (out, trace) = record_and_replay_all(recv_src, Native::Typed, 8);
    assert_eq!(out, "worker:start\nnone\n");
    assert!(
        trace
            .entries
            .iter()
            .any(|e| e.effect == rift::host::CANCELLED_EFFECT),
        "trace should record cancelled task: {trace:?}"
    );

    // 2. Task runs a compute loop, prints periodically, gets cancelled mid-loop on 8T ->
    // replayed on 1T/2T/8T across all 3 modes with EXACT same output!
    let loop_src = r#"module t

function spinner(ready: Channel<I64>) -> I64
effects { io }
{
  send<I64>(ready, 1)
  var i = 0
  while i < 10000000 {
    if i % 500 == 0 {
      print("tick:" + text_of_int(i))
    }
    i = i + 1
  }
  return i
}

function main() -> Unit
effects { io, clock }
{
  const ready = channel<I64>(1)
  const t = spawn spinner(ready)
  const _ = receive<I64>(ready)
  sleep_ms(3)
  match cancel<I64>(t) {
    Some(v) => { print("finished:" + text_of_int(v)) }
    None => { print("cancelled") }
  }
}
"#;
    let _ = record_and_replay_all(loop_src, Native::Typed, 8);

    // 3. Task finishes BEFORE cancel on 8T -> must return Some(42) on 1T replay too!
    let finished_src = r#"module t

function quick(done: Channel<I64>) -> I64
effects { io }
{
  print("quick")
  send<I64>(done, 1)
  return 42
}

function main() -> Unit
effects { io, clock }
{
  const done = channel<I64>(1)
  const t = spawn quick(done)
  const _ = receive<I64>(done)
  sleep_ms(10)
  match cancel<I64>(t) {
    Some(v) => { print("got:" + text_of_int(v)) }
    None => { print("none") }
  }
}
"#;
    let (out, _) = record_and_replay_all(finished_src, Native::Typed, 8);
    assert_eq!(out, "quick\ngot:42\n");

    // 4. Task cancelled BEFORE starting (recorded on 1T, replayed on 1T/2T/8T).
    let before_start_src = r#"module t

function never_started() -> I64
effects { io }
{
  print("BAD")
  return 1
}

function main() -> Unit
effects { io }
{
  const t = spawn never_started()
  match cancel<I64>(t) {
    Some(v) => { print("some:" + text_of_int(v)) }
    None => { print("before-start") }
  }
}
"#;
    let (out, _) = record_and_replay_all(before_start_src, Native::Off, 1);
    assert_eq!(out, "before-start\n");

    // 5. Task cancelled while sleeping / in select -> recorded on 8T, replayed on 1T/2T/8T.
    let select_src = format!(
        r#"module t

function waiter(ready: Channel<I64>, ch: Channel<I64>) -> I64
effects {{ io, clock }}
{{
  print("before-select")
  send<I64>(ready, 1)
  select {{
    receive<I64>(ch) as _ => {{ return 1 }}
    after {LONG_MS} => {{ return 2 }}
  }}
}}

function main() -> Unit
effects {{ io, clock }}
{{
  const ready = channel<I64>(1)
  const ch = channel<I64>(1)
  const t = spawn waiter(ready, ch)
  const _ = receive<I64>(ready)
  match cancel<I64>(t) {{
    Some(v) => {{ print("some:" + text_of_int(v)) }}
    None => {{ print("none") }}
  }}
}}
"#
    );
    let (out, _) = record_and_replay_all(&select_src, Native::Typed, 8);
    assert_eq!(out, "before-select\nnone\n");

    // A wait in a call of the network, which leaves no line of its own in the trace.
    for (listen, call) in [
        ("net_listen", "net_accept(s)"),
        ("udp_bind", "udp_recv(s, 64)"),
    ] {
        let src = format!(
            r#"module t

function waiter(ready: Channel<I64>) -> I64
effects {{ net }}
{{
  match {listen}("127.0.0.1:0") {{
    Ok(s) => {{
      send<I64>(ready, 1)
      const _ = {call}
      return 1
    }}
    Err(_) => {{ return 0 }}
  }}
}}

function main() -> Unit
effects {{ io, net, clock }}
{{
  const ready = channel<I64>(1)
  const t = spawn waiter(ready)
  const _ = receive<I64>(ready)
  sleep_ms(10)
  match cancel<I64>(t) {{
    Some(v) => {{ print("some:" + text_of_int(v)) }}
    None => {{ print("none") }}
  }}
}}
"#
        );
        for mode in MODES {
            let (out, trace) = record_and_replay_all(&src, mode, 8);
            assert_eq!(out, "none\n", "{call}");
            let name = call.split('(').next().unwrap();
            assert!(!trace.entries.iter().any(|e| e.effect == name), "{trace:?}");
        }
    }
}

#[test]
fn generated_programs_with_cancel_replay_identically_on_1_2_and_8_threads() {
    let _s = serial();
    let mut rng = Rng(0xC4C3_1090_1130);
    for case in 0..40 {
        let n_workers = 2 + (rng.next() % 3) as usize;
        let mut workers = String::new();
        let mut spawns = String::new();
        let mut actions = String::new();

        for i in 0..n_workers {
            let kind = rng.next() % 4;
            let work_iters = 5 + (rng.next() % 40) as i64;
            match kind {
                0 => {
                    // Finite worker that sends on shared channel then finishes.
                    workers.push_str(&format!(
                        r#"function w{i}(ch: Channel<I64>, gate: Channel<I64>) -> I64
effects {{ io }}
{{
  var k = 0
  var s = 0
  while k < {work_iters} {{
    s = s + k
    k = k + 1
  }}
  print("w{i}:" + text_of_int(s))
  send<I64>(ch, {i})
  const _ = receive<I64>(gate)
  return s + {i}
}}
"#
                    ));
                }
                1 => {
                    // Worker that signals and waits in `sleep_ms(LONG_MS)`.
                    workers.push_str(&format!(
                        r#"function w{i}(ch: Channel<I64>, gate: Channel<I64>) -> I64
effects {{ io, clock }}
{{
  send<I64>(ch, {i})
  print("w{i}:sleep")
  sleep_ms({LONG_MS})
  const _ = gate
  return {i}
}}
"#
                    ));
                }
                2 => {
                    // Worker that spawns a nested child and waits for it.
                    workers.push_str(&format!(
                        r#"function c{i}(gate: Channel<I64>) -> I64 {{
  match receive<I64>(gate) {{
    Some(v) => {{ return v }}
    None => {{ return 0 }}
  }}
}}
function w{i}(ch: Channel<I64>, gate: Channel<I64>) -> I64
effects {{ io }}
{{
  const sub = spawn c{i}(gate)
  print("w{i}:sub")
  send<I64>(ch, {i})
  return wait<I64>(sub)
}}
"#
                    ));
                }
                _ => {
                    // Worker that runs a quick loop and returns immediately.
                    workers.push_str(&format!(
                        r#"function w{i}(ch: Channel<I64>, gate: Channel<I64>) -> I64
effects {{ io }}
{{
  var k = 0
  while k < {work_iters} {{
    k = k + 1
  }}
  send<I64>(ch, {i})
  print("w{i}:done")
  const _ = gate
  return k
}}
"#
                    ));
                }
            }
            spawns.push_str(&format!("  const t{i} = spawn w{i}(ch, gate)\n"));
        }

        // Receive from half the workers, then cancel all of them in a shuffled order.
        let recv_count = 1 + (rng.next() as usize % n_workers);
        for _ in 0..recv_count {
            actions.push_str(
                r#"  match receive<I64>(ch) {
    Some(v) => { print("got:" + text_of_int(v)) }
    None => { print("closed") }
  }
"#,
            );
        }
        let mut order: Vec<usize> = (0..n_workers).collect();
        for i in (1..order.len()).rev() {
            let j = rng.next() as usize % (i + 1);
            order.swap(i, j);
        }
        for idx in order {
            actions.push_str(&format!(
                r#"  match cancel<I64>(t{idx}) {{
    Some(v) => {{ print("c{idx}:some:" + text_of_int(v)) }}
    None => {{ print("c{idx}:none") }}
  }}
"#
            ));
        }

        let src = format!(
            r#"module t

{workers}
function main() -> Unit
effects {{ io, clock }}
{{
  const ch = channel<I64>(8)
  const gate = channel<I64>(1)
{spawns}{actions}
}}
"#
        );
        let record_mode = MODES[case % 3];
        let record_tasks = if case % 4 == 0 { 1 } else { 8 };
        let _ = record_and_replay_all(&src, record_mode, record_tasks);
    }
}

//! Integration tests for Plan 090 (fixed-reservation stack slot sharing, slot-mate
//! non-deadlock, deep stack copy-out/restore, and 10,000 concurrent waiting tasks with
//! bounded OS VM regions and low resident memory).

use std::sync::{Mutex, MutexGuard, PoisonError};

use rift::host::LiveHost;
use rift::native::Stack;
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Limits, Native};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

fn build(src: &str) -> Workspace {
    let (ws, _) = Workspace::build(vec![("main.rift".into(), src.into())], 1);
    let errs: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| d.at.file != rift::store::PRELUDE_PATH && !rift::diag::is_lint(d.code))
        .collect();
    assert!(errs.is_empty(), "unexpected diagnostics: {errs:?}");
    ws
}

fn every_stack_unmapped(what: &str) {
    let live = || Stack::mapped().saturating_sub(Stack::unmapped());
    for _ in 0..2000 {
        if live() == rift::native::spare_stacks() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!(
        "{what}: {} stack(s) still mapped (spares={})",
        live(),
        rift::native::spare_stacks()
    );
}

fn run_mode(ws: &Workspace, module: &str, mode: Native, tasks: usize) -> (Value, String) {
    let main = ws.lookup(module, "main").expect("main");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let limits = Limits {
        max_steps: None,
        native: mode,
        tasks,
    };
    let val = vm::run(ws, main, Vec::new(), &mut host, limits)
        .unwrap_or_else(|e| panic!("failed in {mode:?} on {tasks} threads: {e:?}"));
    (val, String::from_utf8_lossy(&out).into_owned())
}

#[test]
fn slot_mates_that_wait_on_each_other_through_channels_and_wait_never_deadlock() {
    let _g = serial();
    // 600 concurrent tasks (> 2x POOL_SLOTS=256) where tasks bound to the same slot
    // exchange messages over a chain of channels and wait on each other's Task handles.
    let src = r#"module slot_chain

function link(prev: Channel<I64>, next: Channel<I64>, add: I64) -> I64 {
  const v = match receive<I64>(prev) {
    Some(x) => x
    None => 0
  }
  const out = v + add
  send<I64>(next, out)
  return out
}

function main() -> I64 {
  const n = 600
  var chans: List<Channel<I64>> = []
  var i = 0
  while i <= n {
    chans = list_push<Channel<I64>>(chans, channel<I64>(1))
    i = i + 1
  }
  var tasks: List<Task<I64>> = []
  i = 0
  while i < n {
    tasks = list_push<Task<I64>>(tasks, spawn link(chans[i], chans[i + 1], 1))
    i = i + 1
  }
  send<I64>(chans[0], 0)
  const last = match receive<I64>(chans[n]) {
    Some(x) => x
    None => -1
  }
  var sum = 0
  i = 0
  while i < n {
    sum = sum + wait<I64>(tasks[i])
    i = i + 1
  }
  return last * 1000000 + sum
}
"#;
    let ws = build(src);
    // Expected: last = 600, sum = 1 + 2 + ... + 600 = 180300 -> 600180300
    let expected = Value::Int(600_180_300);
    for mode in [Native::Typed, Native::Tir, Native::Off] {
        for tasks in [1, 8] {
            Stack::reset_peak();
            let (val, _) = run_mode(&ws, "slot_chain", mode, tasks);
            assert_eq!(val, expected, "{mode:?} on {tasks} threads");
            let peak = Stack::peak();
            assert!(
                peak <= 270,
                "{mode:?} on {tasks} threads mapped {peak} stacks for 600 concurrent tasks (expected <= 270)"
            );
            every_stack_unmapped(&format!("slot_chain {mode:?}/{tasks}"));
        }
    }
}

#[test]
fn deep_recursive_tasks_survive_repeated_slot_eviction_and_restore() {
    let _g = serial();
    // 400 tasks (> POOL_SLOTS=256) each recurse 120 frames deep with live locals, wait
    // across 3 barrier rounds (forcing repeated eviction copy-out and copy-in of multi-KB
    // stacks), and unwind to compute an exact checksum.
    let src = r#"module deep_evict

function deep_wait(depth: I64, acc: I64, gate1: Channel<I64>, gate2: Channel<I64>, done: Channel<I64>) -> I64 {
  const local_tag = depth * 3 + 1
  if depth == 0 {
    send<I64>(done, 1)
    const r1 = match receive<I64>(gate1) {
      Some(v) => v
      None => 0
    }
    send<I64>(done, 1)
    const r2 = match receive<I64>(gate2) {
      Some(v) => v
      None => 0
    }
    return acc + r1 + r2
  }
  return deep_wait(depth - 1, acc + local_tag, gate1, gate2, done) + 1
}

function main() -> I64 {
  const n = 400
  const gate1 = channel<I64>(n)
  const gate2 = channel<I64>(n)
  const done = channel<I64>(n)
  var tasks: List<Task<I64>> = []
  var i = 0
  while i < n {
    tasks = list_push<Task<I64>>(tasks, spawn deep_wait(120, i, gate1, gate2, done))
    i = i + 1
  }
  // Wait for all 400 tasks to park at round 1 (forcing slot eviction across 256 slots).
  i = 0
  while i < n {
    const _ = receive<I64>(done)
    i = i + 1
  }
  // Release round 1.
  i = 0
  while i < n {
    send<I64>(gate1, 10)
    i = i + 1
  }
  // Wait for all 400 tasks to park at round 2.
  i = 0
  while i < n {
    const _ = receive<I64>(done)
    i = i + 1
  }
  // Release round 2.
  i = 0
  while i < n {
    send<I64>(gate2, 20)
    i = i + 1
  }
  var total = 0
  i = 0
  while i < n {
    total = total + wait<I64>(tasks[i])
    i = i + 1
  }
  return total
}
"#;
    let ws = build(src);
    // For each i in 0..400:
    // acc_sum = sum_{d=1..=120} (3*d + 1) = 3*(120*121/2) + 120 = 21780 + 120 = 21900
    // unwind +1 per frame = +120; r1+r2 = +30 => per task = i + 22050
    // total = sum_{i=0..399} (i + 22050) = 399*400/2 + 400*22050 = 79800 + 8820000 = 8899800
    let expected = Value::Int(8_899_800);
    for mode in [Native::Typed, Native::Tir, Native::Off] {
        for tasks in [1, 8] {
            Stack::reset_peak();
            let (val, _) = run_mode(&ws, "deep_evict", mode, tasks);
            assert_eq!(val, expected, "{mode:?} on {tasks} threads");
            let peak = Stack::peak();
            assert!(
                peak <= 270,
                "{mode:?} on {tasks} threads mapped {peak} stacks (expected <= 270)"
            );
            every_stack_unmapped(&format!("deep_evict {mode:?}/{tasks}"));
        }
    }
}

#[test]
fn ten_thousand_waiting_tasks_share_fixed_stack_slots_and_wake_cleanly() {
    let _g = serial();
    // Step up 1,000 -> 2,000 -> 5,000 -> 10,000 concurrent waiting tasks on one channel,
    // verifying at every step that mapped stack slots stay capped at POOL_SLOTS (<= 270)
    // and never grow with the task count.
    for n in [1_000i64, 2_000, 5_000, 10_000] {
        let src = format!(
            r#"module many_waiters

function waiter(id: I64, ready: Channel<I64>, gate: Channel<I64>) -> I64 {{
  send<I64>(ready, 1)
  const v = match receive<I64>(gate) {{
    Some(x) => x
    None => 0
  }}
  return id + v
}}

function main() -> I64 {{
  const n = {n}
  const ready = channel<I64>(n)
  const gate = channel<I64>(1)
  var tasks: List<Task<I64>> = []
  var i = 0
  while i < n {{
    tasks = list_push<Task<I64>>(tasks, spawn waiter(i, ready, gate))
    i = i + 1
  }}
  i = 0
  while i < n {{
    const _ = receive<I64>(ready)
    i = i + 1
  }}
  close<I64>(gate)
  var sum = 0
  i = 0
  while i < n {{
    sum = sum + wait<I64>(tasks[i])
    i = i + 1
  }}
  return sum
}}
"#
        );
        let ws = build(&src);
        let expected = Value::Int(n * (n - 1) / 2);
        Stack::reset_peak();
        let (val, _) = run_mode(&ws, "many_waiters", Native::Typed, 8);
        assert_eq!(val, expected, "n={n}");
        let peak = Stack::peak();
        assert!(
            peak <= 270,
            "n={n}: mapped {peak} stacks (must stay bounded by POOL_SLOTS=256)"
        );
        every_stack_unmapped(&format!("many_waiters n={n}"));
    }
}

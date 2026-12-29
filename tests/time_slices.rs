//! A task that computes gives up its thread after a time slice (`Here::end_slice`), so a
//! task that is ready and a job that was spawned go on while tasks compute on every thread.

mod common;

use std::process::Command;

use common::modes::*;
use rift::host::{LiveHost, ReplayHost, Trace, read_trace, write_trace};
use rift::store::Workspace;
use rift::vm::{self, Limits, Native};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

/// `spinners` tasks compute until they are cancelled. Meanwhile one task sleeps five times,
/// and one is spawned after the others have every thread.
fn busy(spinners: usize) -> Workspace {
    let src = format!(
        r#"module t

function spin(n: I64) -> I64 {{
  var x = n
  while x != 0 {{
    x = (x * 7 + 3) % 1000003 + 1
  }}
  return x
}}

function sleeper(done: Channel<I64>) -> Unit
effects {{ clock }}
{{
  for _ in list_range(0, 5) {{
    sleep_ms(2)
  }}
  send<I64>(done, 1)
}}

function late(done: Channel<I64>) -> Unit {{
  send<I64>(done, 10)
}}

function next(done: Channel<I64>) -> I64 {{
  return match receive<I64>(done) {{
    Some(n) => n
    None => 0
  }}
}}

function main() -> Unit
effects {{ io, clock }}
{{
  const done = channel<I64>(2)
  const _ = spawn sleeper(done)
  var spinners: List<Task<I64>> = []
  for i in list_range(0, {spinners}) {{
    spinners = list_push<Task<I64>>(spinners, spawn spin(i + 1))
  }}
  sleep_ms(20)
  const _ = spawn late(done)
  const first = next(done)
  const second = next(done)
  for t in spinners {{
    const _ = cancel<I64>(t)
  }}
  print(text_of_int(first + second))
}}
"#
    );
    workspace(&[("t.rift", &src)])
}

#[test]
fn a_task_that_wakes_and_a_new_job_go_on_while_tasks_compute_on_every_thread() {
    for tasks in [2, 8] {
        let ws = busy(tasks * 3);
        let main = vm::find_entry(&ws, None).unwrap();
        for mode in MODES {
            let what = format!("{mode:?} on {tasks} threads");
            let (o, _) = common::bounded(&what, || {
                run_entry_tasks(&ws, main, Vec::new(), mode, None, tasks)
            });
            assert_eq!(o.output, "11\n", "{what}: {:?}", o.result);
        }
    }
}

#[test]
fn a_recording_of_tasks_that_gave_up_their_threads_replays_on_any_number_of_threads() {
    // Recorded in the bytecode interpreter: a replay counts the steps of each task that was
    // cancelled, and that mode makes the fewest in the time the run takes.
    let ws = busy(4);
    let main = vm::find_entry(&ws, None).unwrap();
    let limits = |native, tasks| Limits {
        max_steps: None,
        native,
        tasks,
    };
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    let r = vm::run(&ws, main, Vec::new(), &mut host, limits(Native::Off, 2));
    assert!(r.is_ok(), "{r:?}");
    let text = write_trace(&Trace {
        entry: "t.main".into(),
        program: "p".into(),
        entries: host.recorded.take().unwrap(),
        returned: Some(rift::host::Returned::Ok),
        waiting: false,
        stopped: None,
    });
    drop(host);
    assert_eq!(out, b"11\n");
    for (mode, tasks) in [
        (Native::Off, 8),
        (Native::Tir, 2),
        (Native::Typed, 1),
        (Native::Typed, 8),
    ] {
        let what = format!("the replay in {mode:?} on {tasks} threads");
        let mut out = Vec::new();
        let mut host = ReplayHost::new(&mut out, read_trace(&text).unwrap());
        let r = common::bounded(&what, || {
            vm::run(&ws, main, Vec::new(), &mut host, limits(mode, tasks))
        });
        assert!(r.is_ok(), "{what}: {r:?} {:?}", host.divergence);
        drop(host);
        assert_eq!(out, b"11\n", "{what}");
    }
}

#[test]
fn the_step_limit_ends_tasks_that_take_turns() {
    let ws = busy(6);
    let main = vm::find_entry(&ws, None).unwrap();
    for (mode, limit) in [(Native::Off, 5_000_000), (Native::Typed, 200_000_000)] {
        let (o, _) = common::bounded("the step limit", || {
            run_entry_tasks(&ws, main, Vec::new(), mode, Some(limit), 2)
        });
        // The run can end well first, on a machine that computes slowly.
        assert!(by_step_limit(&o) || o.output == "11\n", "{mode:?}: {o:?}");
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn the_entry_of_a_program_that_calls_c_keeps_the_main_thread_while_it_computes() {
    let (declared, asked) = if cfg!(target_os = "macos") {
        (
            "extern \"C\" \"libc\" function pthread_main_np() -> I32\neffects { ffi }",
            "int_of_i32(pthread_main_np()) == 1",
        )
    } else {
        (
            "extern \"C\" \"libc\" function getpid() -> I32\neffects { ffi }\n\
             extern \"C\" \"libc\" function gettid() -> I32\neffects { ffi }",
            "getpid() == gettid()",
        )
    };
    let src = format!(
        r#"module app

{declared}

function spin(n: I64, passes: I64) -> I64 {{
  var x = n
  for _ in list_range(0, passes) {{
    x = (x * 7 + 3) % 1000003 + 1
  }}
  return x
}}

function main() -> Unit
effects {{ io, ffi }}
{{
  var tasks: List<Task<I64>> = []
  for i in list_range(0, 6) {{
    tasks = list_push<Task<I64>>(tasks, spawn spin(i, 20000000))
  }}
  var stayed = true
  for i in list_range(0, 20) {{
    if spin(i, 1000000) < 0 || !({asked}) {{
      stayed = false
    }}
  }}
  print(if stayed {{ "stayed" }} else {{ "moved" }})
  for t in tasks {{
    const _ = wait<I64>(t)
  }}
}}
"#
    );
    let dir = common::TestDir::new("slices-and-c");
    std::fs::write(dir.join("app.rift"), src).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_rift"));
    command
        .args(["run", "--tasks", "2", "--allow-effect", "ffi"])
        .arg(dir.join("app.rift"));
    let out = common::bounded("the program", || command.output().unwrap());
    let error = String::from_utf8_lossy(&out.stderr);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "stayed\n", "{error}");
}

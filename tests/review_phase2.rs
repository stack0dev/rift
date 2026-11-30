//! Regression tests for the findings of the independent review of phase 2.

mod common;

use common::*;
use rift::host::{LiveHost, ReplayHost, Trace, read_trace, write_trace};
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Limits, Trap};

fn run_live(ws: &Workspace, record: bool) -> (String, Result<Value, Trap>, Option<Trace>) {
    let main = ws.lookup("t", "main").unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, record);
    let result = vm::run(ws, main, Vec::new(), &mut host, Limits::default());
    let trace = host.recorded.take().map(|entries| Trace {
        waiting: false,
        stopped: None,
        returned: None,
        entry: "t.main".into(),
        program: ws.program_hash(),
        entries,
    });
    (String::from_utf8(out).unwrap(), result, trace)
}

fn replay(ws: &Workspace, trace: Trace) -> Result<Value, Trap> {
    let main = ws.lookup("t", "main").unwrap();
    let mut sink = Vec::new();
    let mut host = ReplayHost::new(&mut sink, trace);
    vm::run(ws, main, Vec::new(), &mut host, Limits::default())
}

#[test]
fn dropping_a_long_chain_does_not_overflow_the_stack() {
    let src = "module t\n\ntype Chain = union {\n  End\n  Next(Chain)\n}\n\nfunction main() -> Unit\n{\n  var chain = Chain.End\n  var i = 0\n  while i < 300000 {\n    chain = Chain.Next(chain)\n    i = i + 1\n  }\n}\n";
    let ws = build(&[("t.rift", src)]);
    assert!(diags_of(&ws).is_empty());
    // Run on a small stack so a recursive drop would fail here, not only in release builds.
    let result = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || run_live(&ws, false).1.is_ok())
        .unwrap()
        .join()
        .expect("the run must not overflow the stack");
    assert!(result);
}

#[test]
fn a_replayed_result_of_the_wrong_type_is_an_error_not_a_panic() {
    let src =
        "module t\n\nfunction main() -> Unit\neffects { clock }\n{\n  const x = now_ms() + 1\n}\n";
    let ws = build(&[("t.rift", src)]);
    let trace = read_trace(
        "{\"rift_trace\":1,\"version\":\"0.0.1\",\"entry\":\"t.main\",\"program\":\"x\"}\n{\"effect\":\"now_ms\",\"args\":[],\"result\":\"oops\"}\n",
    )
    .unwrap();
    let trap = replay(&ws, trace).unwrap_err();
    assert_eq!(
        trap.message,
        "effect `now_ms` returned a value that does not have its return type"
    );
}

#[test]
fn a_failed_effect_is_recorded_and_replayed() {
    let src = "module t\n\nfunction main() -> Unit\neffects { random }\n{\n  const _ = random_below(0)\n}\n";
    let ws = build(&[("t.rift", src)]);
    let (_, live, trace) = run_live(&ws, true);
    let live = live.unwrap_err().message;
    let trace = read_trace(&write_trace(&trace.unwrap())).unwrap();
    assert_eq!(trace.entries.len(), 1);
    assert_eq!(replay(&ws, trace.clone()).unwrap_err().message, live);

    // Removing the failing call is a divergence.
    let removed = build(&[(
        "t.rift",
        "module t\n\nfunction main() -> Unit\neffects { random }\n{\n}\n",
    )]);
    assert_eq!(
        replay(&removed, trace).unwrap_err().message,
        "replay diverged: the program ended with 1 recorded effect(s) unused"
    );
}

#[test]
fn turning_an_extern_into_a_function_with_a_body_recompiles_callers() {
    let src =
        "module t\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_int(7))\n}\n";
    let mut ws = build(&[("t.rift", src)]);
    assert_eq!(run_live(&ws, false).0, "7\n");
    let id = ws.lookup("prelude", "text_of_int").unwrap();
    ws.replace_def(
        id,
        "function text_of_int(value: I64) -> Text\n{\n  return \"changed\"\n}\n\n".into(),
    );
    assert!(diags_of(&ws).is_empty(), "{:#?}", normalized(&ws));
    assert_eq!(run_live(&ws, false).0, "changed\n");
}

#[test]
fn the_repair_for_a_misspelled_duplicate_effect_removes_it() {
    let middle = "module t\n\nfunction main() -> Unit\neffects { io, ioo }\n{\n}\n";
    let fixed = repair_fixes(&[("t.rift", middle)], "EFF002");
    assert!(fixed[0].1.contains("effects { io }"), "{}", fixed[0].1);
    let first = "module t\n\nfunction main() -> Unit\neffects { ioo, io }\n{\n}\n";
    let fixed = repair_fixes(&[("t.rift", first)], "EFF002");
    assert!(fixed[0].1.contains("effects { io }"), "{}", fixed[0].1);
}

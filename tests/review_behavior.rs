//! Behavior of an edit, compared with recorded runs.

mod common;

use common::*;
use rift::host::{Divergence, LiveHost, ReplayHost, Trace};
use rift::store::Workspace;
use rift::vm::{self, Limits};

fn entry(ws: &Workspace) -> u32 {
    ws.lookup("t", "main").expect("test programs define t.main")
}

const DICE: &str = "module t\n\nfunction main() -> Unit\neffects { io, random, clock }\n{\n  const a = random_below(1000)\n  const b = random_below(1000)\n  const t = now_ms()\n  print(text_of_int(a) + \" \" + text_of_int(b) + \" \" + text_of_int(t))\n}\n";

fn record(src: &str) -> Trace {
    let ws = build(&[("t.rift", src)]);
    let mut sink = Vec::new();
    let mut host = LiveHost::new(&mut sink, true);
    vm::run(&ws, entry(&ws), Vec::new(), &mut host, Limits::default()).unwrap();
    Trace {
        entry: "t.main".into(),
        program: ws.program_hash(),
        entries: host.recorded.take().unwrap(),
    }
}

fn divergence_of(trace: &Trace, src: &str) -> Option<Divergence> {
    let ws = build(&[("t.rift", src)]);
    let mut sink = Vec::new();
    let mut host = ReplayHost::new(&mut sink, trace.clone());
    let _ = vm::run(&ws, entry(&ws), Vec::new(), &mut host, Limits::default());
    host.divergence
}

#[test]
fn a_replay_that_matches_has_no_divergence() {
    let trace = record(DICE);
    assert_eq!(divergence_of(&trace, DICE), None);
}

#[test]
fn a_divergence_names_the_recorded_call_and_the_program_call() {
    let trace = record(DICE);
    let changed = DICE.replace(
        "random_below(1000)\n  const t",
        "random_below(999)\n  const t",
    );
    assert_eq!(
        divergence_of(&trace, &changed),
        Some(Divergence {
            at: 2,
            recorded: Some("random_below(1000)".into()),
            called: Some("random_below(999)".into()),
        })
    );
}

#[test]
fn a_divergence_after_the_trace_ended_has_no_recorded_call() {
    let mut trace = record(DICE);
    trace.entries.truncate(3);
    let d = divergence_of(&trace, DICE).unwrap();
    assert_eq!(d.at, 4);
    assert_eq!(d.recorded, None);
    assert!(d.called.unwrap().starts_with("print("));
}

#[test]
fn a_divergence_when_the_program_ends_early_has_no_called_call() {
    let trace = record(DICE);
    let fewer = DICE.replace("  const t = now_ms()\n  print(text_of_int(a) + \" \" + text_of_int(b) + \" \" + text_of_int(t))\n", "");
    let d = divergence_of(&trace, &fewer).unwrap();
    assert_eq!(d.at, 3);
    assert!(d.recorded.unwrap().starts_with("now_ms("));
    assert_eq!(d.called, None);
}

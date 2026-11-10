//! Behavior of an edit, compared with recorded runs.

mod common;

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::*;
use rift::host::{Divergence, LiveHost, ReplayHost, Trace, write_trace};
use rift::json::{self, Json};
use rift::project::Project;
use rift::store::Workspace;
use rift::tools;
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

// behavior

const SHOP: &str = "module t\n\nfunction rate() -> I64\n{\n  return 7\n}\n\nfunction unused() -> I64\n{\n  return 1\n}\n\nfunction total(n: I64) -> I64\n{\n  return n * rate()\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_int(total(6)))\n}\n";

fn shop_trace() -> (String, String) {
    ("t.trace".into(), write_trace(&record(SHOP)))
}

fn behavior_of(src: &str) -> Json {
    let files = vec![("t.rift".to_string(), src.to_string())];
    tools::behavior(&files, &[shop_trace()], 1, 1_000_000)
}

fn field<'a>(j: &'a Json, key: &str) -> &'a Json {
    j.get(key).unwrap_or_else(|| panic!("no `{key}` in {j}"))
}

fn text<'a>(j: &'a Json, key: &str) -> &'a str {
    match field(j, key) {
        Json::Str(s) => s,
        other => panic!("`{key}` is not text: {other}"),
    }
}

fn number(j: &Json, key: &str) -> u64 {
    match field(j, key) {
        Json::Num(n) => n.parse().unwrap(),
        other => panic!("`{key}` is not a number: {other}"),
    }
}

fn only_run(result: &Json) -> &Json {
    assert_eq!(field(result, "runnable"), &Json::Bool(true));
    match field(result, "runs") {
        Json::Array(runs) => {
            assert_eq!(runs.len(), 1);
            &runs[0]
        }
        other => panic!("`runs` is not a list: {other}"),
    }
}

#[test]
fn an_unchanged_program_behaves_the_same() {
    let result = behavior_of(SHOP);
    let run = only_run(&result);
    assert_eq!(text(run, "outcome"), "same");
    assert_eq!(number(run, "effects"), 1);
    assert_eq!(number(&result, "same"), 1);
    assert_eq!(number(&result, "different"), 0);
}

#[test]
fn a_changed_constant_that_changes_the_output_is_different() {
    let result = behavior_of(&SHOP.replace("return 7", "return 8"));
    let run = only_run(&result);
    assert_eq!(text(run, "outcome"), "different");
    assert_eq!(number(run, "at"), 1);
    assert_eq!(text(run, "recorded"), "print(\"42\")");
    assert_eq!(text(run, "called"), "print(\"48\")");
    assert_eq!(number(run, "effects"), 0);
    assert_eq!(number(&result, "different"), 1);
}

#[test]
fn a_change_in_a_function_the_entry_never_calls_is_the_same() {
    let result = behavior_of(&SHOP.replace("return 1", "return 2"));
    assert_eq!(text(only_run(&result), "outcome"), "same");
}

#[test]
fn a_change_that_divides_by_zero_is_an_error() {
    let result = behavior_of(&SHOP.replace("n * rate()", "n / (rate() - 7)"));
    let run = only_run(&result);
    assert_eq!(text(run, "outcome"), "error");
    assert!(text(run, "error").contains("zero"), "{run}");
    let Json::Array(frames) = field(run, "trace_frames") else {
        panic!("{run}")
    };
    assert_eq!(text(&frames[0], "function"), "t.total");
    assert_eq!(number(&result, "error"), 1);
}

#[test]
fn a_removed_entry_is_not_runnable() {
    let result = behavior_of(&SHOP.replace("function main", "function start"));
    let run = only_run(&result);
    assert_eq!(text(run, "outcome"), "not_runnable");
    assert!(text(run, "reason").contains("main"), "{run}");
    assert_eq!(number(&result, "not_runnable"), 1);
}

#[test]
fn a_trace_that_cannot_be_read_is_not_runnable() {
    let files = vec![("t.rift".to_string(), SHOP.to_string())];
    let bad = vec![("bad.trace".to_string(), "not a trace".to_string())];
    let result = tools::behavior(&files, &bad, 1, 1_000_000);
    assert_eq!(text(only_run(&result), "outcome"), "not_runnable");
}

/// A limit of the effect-level view: `score` returns another value, but no effect call
/// changes, so the run is reported as `same`.
#[test]
fn a_changed_value_that_never_reaches_an_effect_is_the_same() {
    let old = "module t\n\nfunction score() -> I64\n{\n  return 5\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  if score() > 0 {\n    print(\"ok\")\n  }\n}\n";
    let new = old.replace("return 5", "return 3");
    let trace = ("t.trace".to_string(), write_trace(&record(old)));
    let files = vec![("t.rift".to_string(), new)];
    let result = tools::behavior(&files, &[trace], 1, 1_000_000);
    assert_eq!(text(only_run(&result), "outcome"), "same");
}

#[test]
fn a_program_with_a_type_error_is_not_runnable() {
    let result = behavior_of(&SHOP.replace("n * rate()", "n * \"x\""));
    assert_eq!(field(&result, "runnable"), &Json::Bool(false));
    assert!(number(&result, "errors") > 0);
    assert!(result.get("runs").is_none());
}

#[test]
fn a_recorded_effect_error_that_repeats_is_the_same() {
    let src = "module t\n\nfunction main() -> Unit\neffects { io, random }\n{\n  print(text_of_int(random_below(0)))\n}\n";
    let ws = build(&[("t.rift", src)]);
    let mut sink = Vec::new();
    let mut host = LiveHost::new(&mut sink, true);
    assert!(vm::run(&ws, entry(&ws), Vec::new(), &mut host, Limits::default()).is_err());
    let trace = Trace {
        entry: "t.main".into(),
        program: ws.program_hash(),
        entries: host.recorded.take().unwrap(),
    };
    let files = vec![("t.rift".to_string(), src.to_string())];
    let traces = vec![("e.trace".to_string(), write_trace(&trace))];
    let result = tools::behavior(&files, &traces, 1, 1_000_000);
    assert_eq!(text(only_run(&result), "outcome"), "same");
}

// rift_edit with behavior

fn project_dir(src: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "rift-behavior-test-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("t.rift"), src).unwrap();
    dir
}

fn tool(p: &mut Project, name: &str, args: &str) -> Json {
    tools::call(p, name, &json::parse(args).unwrap(), "test").unwrap()
}

fn rate_change(p: &Project, value: u32) -> String {
    format!(
        r#"{{"changes":[{{"op":"replace","symbol":"t.rate","text":"function rate() -> I64\n{{\n  return {value}\n}}","expected_revision":{}}}],"dry_run":{{DRY}},"behavior":true}}"#,
        p.revision("t.rate").unwrap()
    )
}

#[test]
fn a_dry_run_with_behavior_replays_current_traces_and_changes_nothing() {
    let dir = project_dir(SHOP);
    let mut p = Project::load(&dir, 1).unwrap();
    tool(&mut p, "rift_run", r#"{"record":true}"#);

    let snapshot = p.snapshot;
    let on_disk = fs::read_to_string(dir.join("t.rift")).unwrap();
    let dry = rate_change(&p, 8).replace("{DRY}", "true");
    let result = tool(&mut p, "rift_edit", &dry);
    assert_eq!(field(&result, "committed"), &Json::Bool(false));
    assert_eq!(number(&result, "stale_traces"), 0);
    let behavior = field(&result, "behavior");
    let run = only_run(behavior);
    assert_eq!(text(run, "outcome"), "different");
    assert_eq!(text(run, "recorded"), "print(\"42\")");
    assert_eq!(text(run, "called"), "print(\"48\")");
    assert_eq!(p.snapshot, snapshot);
    assert_eq!(fs::read_to_string(dir.join("t.rift")).unwrap(), on_disk);
    assert_eq!(
        p.ws.def_text(p.resolve("t.rate").unwrap()).trim_end(),
        "function rate() -> I64\n{\n  return 7\n}"
    );

    // Commit the change. The old trace was recorded on older code.
    let commit = rate_change(&p, 8)
        .replace("{DRY}", "false")
        .replace(",\"behavior\":true", "");
    let committed = tool(&mut p, "rift_edit", &commit);
    assert_eq!(field(&committed, "committed"), &Json::Bool(true));
    let again = rate_change(&p, 8).replace("{DRY}", "true");
    let result = tool(&mut p, "rift_edit", &again);
    assert_eq!(number(&result, "stale_traces"), 1);
    let behavior = field(&result, "behavior");
    assert_eq!(field(behavior, "runnable"), &Json::Bool(true));
    assert_eq!(field(behavior, "runs"), &Json::Array(Vec::new()));
}

#[test]
fn behavior_without_dry_run_is_an_error() {
    let dir = project_dir(SHOP);
    let mut p = Project::load(&dir, 1).unwrap();
    let args = rate_change(&p, 8).replace("{DRY}", "false");
    let err = tools::call(&mut p, "rift_edit", &json::parse(&args).unwrap(), "test").unwrap_err();
    assert_eq!(err, "`behavior` needs `dry_run: true`");
    assert_eq!(p.snapshot, 0);
}

#[test]
fn a_recorded_call_longer_than_200_characters_is_cut() {
    let long = |c: &str| {
        format!(
            "module t\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n  print(\"{}\")\n}}\n",
            c.repeat(300)
        )
    };
    let trace = ("t.trace".to_string(), write_trace(&record(&long("a"))));
    let files = vec![("t.rift".to_string(), long("b"))];
    let result = tools::behavior(&files, &[trace], 1, 1_000_000);
    let run = only_run(&result);
    assert_eq!(text(run, "outcome"), "different");
    for key in ["recorded", "called"] {
        let shown = text(run, key);
        assert_eq!(shown.chars().count(), 203, "{key}");
        assert!(shown.ends_with("..."), "{key}");
    }
}

#[test]
fn only_the_newest_20_traces_are_replayed() {
    let dir = project_dir(SHOP);
    let mut p = Project::load(&dir, 1).unwrap();
    for _ in 0..25 {
        tool(&mut p, "rift_run", r#"{"record":true}"#);
    }
    let dry = rate_change(&p, 8).replace("{DRY}", "true");
    let result = tool(&mut p, "rift_edit", &dry);
    let Json::Array(runs) = field(field(&result, "behavior"), "runs") else {
        panic!("{result}")
    };
    assert_eq!(runs.len(), 20);
    assert_eq!(number(&result, "skipped_traces"), 5);
    assert_eq!(number(&result, "stale_traces"), 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_stale_trace_is_replayed_only_with_include_stale() {
    let dir = project_dir(SHOP);
    let mut p = Project::load(&dir, 1).unwrap();
    tool(&mut p, "rift_run", r#"{"record":true}"#);
    let commit = rate_change(&p, 8)
        .replace("{DRY}", "false")
        .replace(",\"behavior\":true", "");
    tool(&mut p, "rift_edit", &commit);

    let dry = rate_change(&p, 9).replace("{DRY}", "true");
    let result = tool(&mut p, "rift_edit", &dry);
    assert_eq!(number(&result, "stale_traces"), 1);
    assert_eq!(
        field(field(&result, "behavior"), "runs"),
        &Json::Array(Vec::new())
    );

    let with_stale = dry.replace(
        ",\"behavior\":true",
        ",\"behavior\":true,\"include_stale\":true",
    );
    let result = tool(&mut p, "rift_edit", &with_stale);
    assert_eq!(number(&result, "stale_traces"), 0);
    let run = only_run(field(&result, "behavior"));
    assert_eq!(field(run, "stale"), &Json::Bool(true));
    assert_eq!(text(run, "outcome"), "different");
    let _ = fs::remove_dir_all(&dir);
}

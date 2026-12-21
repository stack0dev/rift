//! Behavior of an edit, compared with recorded runs.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::*;
use rift::host::{Divergence, LiveHost, ReplayHost, Trace, write_trace};
use rift::json::{self, Json};
use rift::project::Project;
use rift::store::Workspace;
use rift::tasks::TaskId;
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
        waiting: false,
        stopped: None,
        returned: None,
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
            task: TaskId::root(),
            task_at: 2,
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
        waiting: false,
        stopped: None,
        returned: None,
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

fn project_dir(src: &str) -> TestDir {
    TestDir::with_files("rift-behavior-test", &[("t.rift", src)])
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

// through a session

fn session_dir(src: &str) -> TestDir {
    TestDir::with_files("rift-behavior-session", &[("t.rift", src)])
}

/// One agent session: a `rift mcp` process.
struct Session {
    child: std::process::Child,
    out: BufReader<std::process::ChildStdout>,
    next: u64,
}

impl Session {
    fn start(dir: &Path, name: &str) -> Session {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rift"))
            .arg("mcp")
            .arg(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let mut s = Session {
            child,
            out,
            next: 1,
        };
        let init = s.rpc("initialize", &format!(r#"{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"{name}","version":"1"}}}}"#));
        assert!(init.get("result").is_some(), "{init}");
        s
    }

    fn rpc(&mut self, method: &str, params: &str) -> Json {
        let id = self.next;
        self.next += 1;
        let msg = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#);
        let stdin = self.child.stdin.as_mut().unwrap();
        stdin.write_all(msg.as_bytes()).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        json::parse(&line).unwrap_or_else(|e| panic!("bad reply {line:?}: {e}"))
    }

    /// Calls a tool and returns whether it reported an error, and its text.
    fn tool_text(&mut self, name: &str, args: &str) -> (bool, String) {
        let r = self.rpc(
            "tools/call",
            &format!(r#"{{"name":"{name}","arguments":{args}}}"#),
        );
        let result = r.get("result").unwrap_or_else(|| panic!("{r}"));
        let Some(Json::Array(items)) = result.get("content") else {
            panic!("{r}")
        };
        let Some(Json::Str(text)) = items[0].get("text") else {
            panic!("{r}")
        };
        (
            result.get("isError") == Some(&Json::Bool(true)),
            text.clone(),
        )
    }

    /// Calls a tool that must succeed and returns its result object.
    fn tool(&mut self, name: &str, args: &str) -> Json {
        let (is_error, text) = self.tool_text(name, args);
        assert!(!is_error, "{text}");
        json::parse(&text).unwrap_or_else(|e| panic!("bad result {text:?}: {e}"))
    }

    /// The revision of a definition.
    fn revision(&mut self, symbol: &str) -> u64 {
        let r = self.tool("rift_read", &format!(r#"{{"symbols":["{symbol}"]}}"#));
        let Some(Json::Array(defs)) = r.get("definitions") else {
            panic!("{r}")
        };
        number(&defs[0], "revision")
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The arguments of a `rift_edit` that replaces a definition.
fn replace_args(symbol: &str, text: &str, revision: u64, extra: &str) -> String {
    let change = Json::Object(vec![
        ("op".into(), Json::Str("replace".into())),
        ("symbol".into(), Json::Str(symbol.into())),
        ("text".into(), Json::Str(text.into())),
        ("expected_revision".into(), Json::Num(revision.to_string())),
    ]);
    format!(r#"{{"changes":[{change}]{extra}}}"#)
}

/// The `rift run-snapshot` processes that are children of the daemon for `dir`.
fn child_processes(dir: &Path) -> String {
    let canonical = dir.canonicalize().unwrap();
    let daemons = Command::new("pgrep")
        .arg("-f")
        .arg(format!("rift daemon {}", canonical.display()))
        .output()
        .unwrap();
    let parents: Vec<&str> = std::str::from_utf8(&daemons.stdout)
        .unwrap()
        .lines()
        .collect();
    if parents.is_empty() {
        return String::new();
    }
    let out = Command::new("pgrep")
        .args(["-fl", "-P", &parents.join(","), "rift run-snapshot"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn a_session_dry_run_with_behavior_reports_a_difference_and_changes_nothing() {
    let dir = session_dir(SHOP);
    let mut s = Session::start(&dir, "agent");
    let run = s.tool("rift_run", r#"{"record":true}"#);
    assert_eq!(text(&run, "output").trim(), "42");
    let status = s.tool("rift_status", "{}");
    let revision = s.revision("t.rate");
    let on_disk = fs::read(dir.join("t.rift")).unwrap();
    let traces = fs::read_dir(dir.join(".rift/traces")).unwrap().count();

    let args = replace_args(
        "t.rate",
        "function rate() -> I64\n{\n  return 8\n}",
        revision,
        r#","dry_run":true,"behavior":true"#,
    );
    let result = s.tool("rift_edit", &args);
    assert_eq!(field(&result, "committed"), &Json::Bool(false));
    let run = only_run(field(&result, "behavior"));
    assert_eq!(text(run, "outcome"), "different");
    assert_eq!(text(run, "recorded"), "print(\"42\")");
    assert_eq!(text(run, "called"), "print(\"48\")");
    assert_eq!(number(&result, "stale_traces"), 0);
    assert_eq!(number(&result, "skipped_traces"), 0);

    assert_eq!(fs::read(dir.join("t.rift")).unwrap(), on_disk);
    assert_eq!(
        fs::read_dir(dir.join(".rift/traces")).unwrap().count(),
        traces
    );
    assert_eq!(
        number(&s.tool("rift_status", "{}"), "snapshot"),
        number(&status, "snapshot")
    );
    drop(s);
}

#[test]
fn another_session_is_not_blocked_while_a_dry_run_replays() {
    let dir =
        session_dir("module t\n\nfunction main() -> Unit\neffects { io }\n{\n  print(\"ok\")\n}\n");
    let mut a = Session::start(&dir, "agent-a");
    let mut b = Session::start(&dir, "agent-b");
    a.tool("rift_run", r#"{"record":true}"#);
    let revision = a.revision("t.main");
    // The replay answers effects from the trace, so it cannot block on one. It is held open by
    // CPU work: sorts of 500000 integers. Measured on 2026-11-10 at 3d62aa5: 600 sorts take
    // about 2.7 seconds in each of the modes `typed`, `tir`, and `off` in a release build,
    // with 89 to 96 status calls in that time. A debug build sorts about 40 times slower:
    // measured on 2026-11-11 at 4cb10d7, 20 sorts took 3.5 seconds in each mode, and 600
    // did not end within the test's 60 seconds. So a debug build sorts 20 times.
    // The program uses far fewer steps than the limit. The test does not sleep for a fixed
    // time. Session B calls `rift_status` until the dry run's result arrives, and the test
    // requires that at least 5 calls returned before the result did. A faster runtime
    // lowers that count and the test fails with its message. Then raise the number of sorts.
    let sorts = if cfg!(debug_assertions) { 20 } else { 600 };
    let slow = format!(
        "function main() -> Unit\neffects {{ io }}\n{{\n  var xs: List<I64> = []\n  var i = 0\n  while i < 500000 {{\n    xs = list_push<I64>(xs, (i * 7919) % 1000003)\n    i = i + 1\n  }}\n  var k = 0\n  var total = 0\n  while k < {sorts} {{\n    const sorted = list_sort<I64>(list_push<I64>(xs, k))\n    total = total + sorted[0]\n    k = k + 1\n  }}\n  print(\"ok\")\n}}"
    );
    let args = replace_args(
        "t.main",
        &slow,
        revision,
        r#","dry_run":true,"behavior":true"#,
    );
    let (tx, rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let result = a.tool("rift_edit", &args);
        let _ = tx.send(result);
        a
    });
    let begun = Instant::now();
    let mut returned_while_running = 0;
    let result = loop {
        let started = Instant::now();
        let status = b.tool("rift_status", "{}");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "rift_status took {:?}",
            started.elapsed()
        );
        assert_eq!(number(&status, "errors"), 0);
        match rx.try_recv() {
            Ok(result) => break result,
            Err(_) => returned_while_running += 1,
        }
        assert!(
            begun.elapsed() < Duration::from_secs(60),
            "the dry run did not end"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(
        returned_while_running >= 5,
        "only {returned_while_running} rift_status calls returned while the dry run was running"
    );
    assert_eq!(
        text(only_run(field(&result, "behavior")), "outcome"),
        "same"
    );
    let a = worker.join().unwrap();
    drop(a);
    drop(b);
}

#[test]
fn behavior_without_dry_run_is_an_error_through_a_session() {
    let dir = session_dir(SHOP);
    let mut s = Session::start(&dir, "agent");
    let revision = s.revision("t.rate");
    let args = replace_args(
        "t.rate",
        "function rate() -> I64\n{\n  return 8\n}",
        revision,
        r#","behavior":true"#,
    );
    let (is_error, message) = s.tool_text("rift_edit", &args);
    assert!(is_error, "{message}");
    assert!(
        message.contains("behavior") && message.contains("dry_run"),
        "{message}"
    );
    assert_eq!(s.revision("t.rate"), revision);
    drop(s);
}

#[test]
fn a_dry_run_with_conflicts_has_no_behavior_and_starts_no_child() {
    let dir = session_dir(SHOP);
    let mut s = Session::start(&dir, "agent");
    s.tool("rift_run", r#"{"record":true}"#);
    let revision = s.revision("t.rate");
    let args = replace_args(
        "t.rate",
        "function rate() -> I64\n{\n  return 8\n}",
        revision + 100,
        r#","dry_run":true,"behavior":true"#,
    );
    let result = s.tool("rift_edit", &args);
    assert_eq!(field(&result, "behavior"), &Json::Null);
    let Json::Array(conflicts) = field(&result, "conflicts") else {
        panic!("{result}")
    };
    assert_eq!(conflicts.len(), 1, "{result}");
    assert_eq!(child_processes(&dir), "");
    drop(s);
}

// the child process

const UTIL: &str = "module util\n\nfunction rate() -> I64\n{\n  return 7\n}\n";
const SHOP_MAIN: &str = "module t\nimport util\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_int(6 * util.rate()))\n}\n";

fn two_file_trace(util: &str) -> (String, String) {
    let ws = build(&[("t.rift", SHOP_MAIN), ("util.rift", util)]);
    let mut sink = Vec::new();
    let mut host = LiveHost::new(&mut sink, true);
    vm::run(&ws, entry(&ws), Vec::new(), &mut host, Limits::default()).unwrap();
    let trace = Trace {
        waiting: false,
        stopped: None,
        returned: None,
        entry: "t.main".into(),
        program: ws.program_hash(),
        entries: host.recorded.take().unwrap(),
    };
    ("t.trace".into(), write_trace(&trace))
}

/// Runs `rift run-snapshot` with the request. Returns its exit code and its last
/// output line as JSON. Fails if the child is still running after 10 seconds.
fn run_child(req: &tools::RunRequest) -> (Option<i32>, Json) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("run-snapshot")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{}", req.to_json()).unwrap();
    drop(stdin);
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let lines: Vec<String> = BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
            .collect();
        let _ = tx.send(lines);
    });
    let lines = match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(lines) => lines,
        Err(_) => {
            let _ = child.kill();
            panic!("the child did not stop within 10 seconds");
        }
    };
    let status = child.wait().unwrap();
    let last = lines.iter().rev().find(|l| !l.trim().is_empty()).unwrap();
    (status.code(), json::parse(last).unwrap())
}

fn behavior_request(
    files: Vec<(String, String)>,
    replays: Vec<(String, String)>,
) -> tools::RunRequest {
    tools::RunRequest {
        files,
        entry: None,
        args: Vec::new(),
        max_steps: 100_000_000,
        record: false,
        replay: None,
        stdin: None,
        timeout_ms: 60_000,
        tasks: 1,
        replays,
        behavior: true,
        sandbox: None,
    }
}

#[test]
fn the_child_replays_a_set_of_traces() {
    let files = vec![
        ("t.rift".to_string(), SHOP_MAIN.to_string()),
        ("util.rift".to_string(), UTIL.to_string()),
    ];
    let same = two_file_trace(UTIL);
    let other = two_file_trace(&UTIL.replace("return 7", "return 8"));
    let (code, result) = run_child(&behavior_request(files, vec![same, other]));
    assert_eq!(code, Some(0));
    assert_eq!(field(&result, "runnable"), &Json::Bool(true));
    let Json::Array(runs) = field(&result, "runs") else {
        panic!("{result}")
    };
    assert_eq!(runs.len(), 2);
    assert_eq!(number(&result, "same"), 1);
    assert_eq!(number(&result, "different"), 1);
    assert!(result.get("timed_out").is_none(), "{result}");
}

#[test]
fn the_child_reports_the_runs_it_finished_when_time_runs_out() {
    let slow = "module t\n\nfunction main() -> Unit\neffects { io }\n{\n  var i = 0\n  while i < 2000000000 {\n    i = i + 1\n  }\n  print(\"done\")\n}\n";
    let quick = SHOP.to_string();
    let files = vec![("t.rift".to_string(), slow.to_string())];
    // The first trace cannot be read, so its run ends at once. The program loops
    // for much longer than the time limit before it reaches the second trace's
    // first effect.
    let unreadable = ("bad.trace".to_string(), "not a trace".to_string());
    let loops = ("t.trace".to_string(), write_trace(&record(&quick)));
    let mut req = behavior_request(files, vec![unreadable, loops]);
    req.timeout_ms = 300;
    req.max_steps = u64::MAX / 2;
    let (code, result) = run_child(&req);
    assert_eq!(code, Some(124));
    assert_eq!(field(&result, "timed_out"), &Json::Bool(true), "{result}");
    assert_eq!(number(&result, "not_runnable"), 1);
    let Json::Array(runs) = field(&result, "runs") else {
        panic!("{result}")
    };
    assert_eq!(runs.len(), 1);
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
}

/// A `main` that prints, and then stops with a run-time error or waits for ever.
const STOPS: &str = "module t\n\nfunction before() -> I64\neffects { io }\n{\n  return 1\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  print(\"a\")\n  const n = before()\n  var xs: List<I64> = []\n  print(text_of_int(xs[3 + n]))\n}\n";
const WAITS: &str = "module t\n\nfunction before() -> I64\neffects { io }\n{\n  return 1\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  print(\"a\")\n  const n = before()\n  const c = channel<I64>(1)\n  const got = receive<I64>(c)\n  print(text_of_int(n))\n}\n";

/// A `rift_edit` that makes `before` call `call` first, as a dry run with `behavior`.
fn calls_first(p: &Project, call: &str) -> String {
    let text = format!("function before() -> I64\neffects {{ io }}\n{{\n  {call}\n  return 1\n}}");
    let change = Json::Object(vec![
        ("op".into(), Json::Str("replace".into())),
        ("symbol".into(), Json::Str("t.before".into())),
        ("text".into(), Json::Str(text)),
        (
            "expected_revision".into(),
            Json::Num(p.revision("t.before").unwrap().to_string()),
        ),
    ]);
    Json::Object(vec![
        ("changes".into(), Json::Array(vec![change])),
        ("dry_run".into(), Json::Bool(true)),
        ("behavior".into(), Json::Bool(true)),
    ])
    .to_string()
}

#[test]
fn a_call_that_a_trace_of_a_run_that_stopped_has_no_line_for_is_different_with_its_place() {
    // A recorded run that stopped with an error, and one in which every task waited: a
    // changed program that makes a call the trace has no line for is `different`, with
    // the place and the call, and not an `error` of a replay that waits (plan 110).
    let calls = [
        ("print(\"new\")", "print(\"new\")"),
        ("const line = read_line()", "read_line()"),
        ("close<I64>(channel<I64>(1))", "close on channel #1"),
        ("send<I64>(channel<I64>(1), 1)", "send on channel #1"),
    ];
    // `main` of `STOPS` has counted its steps where `before` makes the new call: the
    // record says that its own error stopped it there. `main` of `WAITS` has counted
    // fewer than it had when it waited in its `receive`.
    for (src, recorded) in [
        (STOPS, Json::Str("its own error".into())),
        (WAITS, Json::Null),
    ] {
        let dir = project_dir(src);
        let mut p = Project::load(&dir, 1).unwrap();
        let ran = tool(&mut p, "rift_run", r#"{"record":true}"#);
        assert_eq!(field(&ran, "ok"), &Json::Bool(false), "{ran}");
        // The trace says how the run stopped.
        let trace = fs::read_to_string(dir.join(text(&ran, "trace_file"))).unwrap();
        assert!(
            trace.lines().last().unwrap().starts_with("{\"stopped\""),
            "{trace}"
        );
        for (call, called) in calls {
            let edit = calls_first(&p, call);
            let result = tool(&mut p, "rift_edit", &edit);
            let run = only_run(field(&result, "behavior"));
            assert_eq!(text(run, "outcome"), "different", "{call}: {run}");
            assert_eq!(number(run, "at"), 2, "{call}: {run}");
            assert_eq!(field(run, "recorded"), &recorded, "{call}: {run}");
            assert_eq!(text(run, "called"), called, "{call}: {run}");
        }
    }
}

/// A `main` that prints and then works until the step limit.
const WORKS: &str = "module t\n\nfunction unused() -> I64\n{\n  return 1\n}\n\nfunction spin(n: I64) -> I64\n{\n  var i = 0\n  while i < n {\n    i = i + 1\n  }\n  return i\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  print(\"a\")\n  print(text_of_int(spin(100000000)))\n}\n";

#[test]
fn the_error_of_a_replay_that_ends_with_the_recorded_error_has_the_recorded_frames() {
    let dir = project_dir(WORKS);
    let mut p = Project::load(&dir, 1).unwrap();
    let ran = tool(&mut p, "rift_run", r#"{"record":true,"max_steps":5000}"#);
    assert_eq!(field(&ran, "ok"), &Json::Bool(false), "{ran}");
    // A change in a function the run never calls: the replay ends as the recorded run
    // did, with the recorded error, whose frames the trace holds.
    let change = Json::Object(vec![
        ("op".into(), Json::Str("replace".into())),
        ("symbol".into(), Json::Str("t.unused".into())),
        (
            "text".into(),
            Json::Str("function unused() -> I64\n{\n  return 2\n}".into()),
        ),
        (
            "expected_revision".into(),
            Json::Num(p.revision("t.unused").unwrap().to_string()),
        ),
    ]);
    let edit = Json::Object(vec![
        ("changes".into(), Json::Array(vec![change])),
        ("dry_run".into(), Json::Bool(true)),
        ("behavior".into(), Json::Bool(true)),
    ]);
    let result = tool(&mut p, "rift_edit", &edit.to_string());
    let run = only_run(field(&result, "behavior"));
    assert_eq!(text(run, "outcome"), "error", "{run}");
    assert_eq!(
        text(run, "error"),
        "the program ran more than 5000 steps",
        "{run}"
    );
    let Json::Array(frames) = field(run, "trace_frames") else {
        panic!("{run}")
    };
    assert_eq!(text(&frames[0], "function"), "t.spin", "{run}");
    assert_eq!(text(&frames[1], "function"), "t.main", "{run}");
}

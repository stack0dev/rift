//! An entry function that returns `Result<Unit, Text>`.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};

use common::TestDir;
use rift::host::read_trace;
use rift::json::{self, Json};
use rift::tools::{self, RunRequest, SharedOutput, run_snapshot};

const OK: &str = "module app

function main() -> Result<Unit, Text>
effects { io }
{
  print(\"hello\")
  return Ok(())
}
";

const ERR: &str = "module app

function main() -> Result<Unit, Text>
effects { io }
{
  print(\"before\")
  return Err(\"no such file\")
}
";

const STATUS: &str = "module app

function main() -> Result<Unit, Text>
effects { io }
{
  print(\"before\")
  set_exit_status(3)
  return Err(\"no such file\")
}
";

/// An `Err` made in `f0`, two calls below `main`, and passed by the `?` in `f1` and the
/// `?` in `main`.
const DEEP: &str = "module app

function f0() -> Result<I64, Text> {
  return Err(\"deep\")
}

function f1() -> Result<I64, Text> {
  const v = f0()?
  return Ok(v)
}

function main() -> Result<Unit, Text> {
  const v = f1()?
  return Ok(())
}
";

/// A run-time error in an entry that returns `Result`.
const TRAP: &str = "module app

function main() -> Result<Unit, Text> {
  const z = 1 / (1 - 1)
  return Ok(())
}
";

/// A `Unit` entry that sets the exit status.
const UNIT_STATUS: &str = "module app

function main() -> Unit
effects { io }
{
  print(\"unit\")
  set_exit_status(4)
}
";

/// `main` returns `Unit`; `job` returns `Result<Unit, Text>`.
const JOB: &str = "module app

function main() -> Unit {
}

function job() -> Result<Unit, Text> {
  return Err(\"job failed\")
}
";

fn project(name: &str, src: &str) -> TestDir {
    TestDir::with_files(&format!("entry_{name}"), &[("app.rift", src)])
}

fn rift(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("run")
        .args(args)
        .arg(dir)
        .output()
        .unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stderr_json(out: &Output) -> Json {
    let text = stderr(out);
    json::parse(text.trim()).unwrap_or_else(|e| panic!("stderr is not JSON ({e}): {text}"))
}

fn number(j: &Json) -> u32 {
    match j {
        Json::Num(n) => n.parse().unwrap(),
        other => panic!("not a number: {other}"),
    }
}

/// The function, line, and column of a position object.
fn place(j: &Json) -> (String, u32, u32) {
    let Some(Json::Str(function)) = j.get("function") else {
        panic!("no function in {j}")
    };
    (
        function.clone(),
        number(j.get("line").unwrap_or_else(|| panic!("no line in {j}"))),
        number(
            j.get("column")
                .unwrap_or_else(|| panic!("no column in {j}")),
        ),
    )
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

fn expect(function: &str, (line, col): (u32, u32)) -> (String, u32, u32) {
    (function.to_string(), line, col)
}

fn request(src: &str) -> RunRequest {
    RunRequest {
        files: vec![("app.rift".to_string(), src.to_string())],
        entry: None,
        max_steps: 1_000_000,
        record: false,
        replay: None,
        stdin: None,
        timeout_ms: 10_000,
        replays: Vec::new(),
        behavior: false,
    }
}

fn assert_deep_positions(j: &Json) {
    let last = j
        .get("last_error")
        .unwrap_or_else(|| panic!("no last_error in {j}"));
    assert_eq!(
        place(last.get("made").unwrap()),
        expect("app.f0", position(DEEP, "Err(\"deep\")", 0))
    );
    let Some(Json::Array(passed)) = last.get("passed") else {
        panic!("no passed list in {j}")
    };
    assert_eq!(passed.len(), 2, "{j}");
    assert_eq!(
        place(&passed[0]),
        expect("app.f1", position(DEEP, "f0()?", 4))
    );
    assert_eq!(
        place(&passed[1]),
        expect("app.main", position(DEEP, "f1()?", 4))
    );
}

#[test]
#[ignore = "step 2"]
fn an_entry_that_returns_ok_ends_with_status_zero_and_no_stderr() {
    let dir = project("ok", OK);
    for args in [&[][..], &["--json"][..]] {
        let out = rift(&dir, args);
        assert_eq!(out.status.code(), Some(0));
        assert_eq!(stdout(&out), "hello\n");
        assert_eq!(stderr(&out), "");
    }
}

#[test]
#[ignore = "step 2"]
fn an_entry_that_returns_err_prints_the_text_to_stderr_and_ends_with_status_one() {
    let dir = project("err", ERR);
    let out = rift(&dir, &[]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stdout(&out), "before\n");
    assert_eq!(stderr(&out), "no such file\n");
}

#[test]
#[ignore = "step 2"]
fn a_status_the_program_set_is_kept_when_the_entry_returns_err() {
    let dir = project("status", STATUS);
    let out = rift(&dir, &[]);
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(stdout(&out), "before\n");
    assert_eq!(stderr(&out), "no such file\n");
}

#[test]
#[ignore = "step 2"]
fn json_reports_the_returned_error_and_where_the_err_was_made() {
    let dir = project("json", DEEP);
    let out = rift(&dir, &["--json"]);
    assert_eq!(out.status.code(), Some(1));
    let j = stderr_json(&out);
    assert_eq!(j.get("ok"), Some(&Json::Bool(true)));
    assert_eq!(j.get("exit_status"), Some(&Json::Num("1".into())));
    assert_eq!(j.get("returned_error"), Some(&Json::Str("deep".into())));
    assert_deep_positions(&j);

    // Without `--json` stderr holds the text and nothing else.
    let out = rift(&dir, &[]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stderr(&out), "deep\n");
}

#[test]
#[ignore = "step 2"]
fn json_keeps_the_status_the_program_set() {
    let dir = project("json_status", STATUS);
    let out = rift(&dir, &["--json"]);
    assert_eq!(out.status.code(), Some(3));
    let j = stderr_json(&out);
    assert_eq!(j.get("exit_status"), Some(&Json::Num("3".into())));
    assert_eq!(
        j.get("returned_error"),
        Some(&Json::Str("no such file".into()))
    );
}

#[test]
#[ignore = "step 2"]
fn run_snapshot_reports_the_returned_error() {
    let r = run_snapshot(&request(DEEP), 1, &SharedOutput::default());
    assert_eq!(r.get("ok"), Some(&Json::Bool(true)), "{r}");
    assert_eq!(r.get("exit_status"), Some(&Json::Num("1".into())), "{r}");
    assert_eq!(r.get("returned_error"), Some(&Json::Str("deep".into())));
    assert_deep_positions(&r);

    let r = run_snapshot(&request(OK), 1, &SharedOutput::default());
    assert_eq!(r.get("ok"), Some(&Json::Bool(true)), "{r}");
    assert!(r.get("returned_error").is_none(), "{r}");
    assert!(r.get("exit_status").is_none(), "{r}");
}

/// One agent session: a `rift mcp` process.
struct Session {
    child: std::process::Child,
    out: BufReader<std::process::ChildStdout>,
    next: u64,
}

impl Session {
    fn start(dir: &Path) -> Session {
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
        let init = s.rpc(
            "initialize",
            r#"{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"agent","version":"1"}}"#,
        );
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

    /// Calls a tool that must succeed and returns its result object.
    fn tool(&mut self, name: &str, args: &str) -> Json {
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
        assert_ne!(result.get("isError"), Some(&Json::Bool(true)), "{text}");
        json::parse(text).unwrap_or_else(|e| panic!("bad result {text:?}: {e}"))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
#[ignore = "step 2"]
fn rift_run_through_a_session_reports_the_returned_error() {
    let dir = project("mcp", DEEP);
    let mut s = Session::start(&dir);
    let r = s.tool("rift_run", "{}");
    assert_eq!(r.get("ok"), Some(&Json::Bool(true)), "{r}");
    assert_eq!(r.get("exit_status"), Some(&Json::Num("1".into())), "{r}");
    assert_eq!(r.get("returned_error"), Some(&Json::Str("deep".into())));
    assert_deep_positions(&r);
}

#[test]
#[ignore = "step 2"]
fn an_entry_named_with_entry_may_return_a_result() {
    let dir = project("named", JOB);
    let out = rift(&dir, &["--entry", "app.job"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stderr(&out), "job failed\n");

    let mut req = request(JOB);
    req.entry = Some("app.job".into());
    let r = run_snapshot(&req, 1, &SharedOutput::default());
    assert_eq!(
        r.get("returned_error"),
        Some(&Json::Str("job failed".into())),
        "{r}"
    );
}

#[test]
#[ignore = "step 2"]
fn other_entry_types_are_refused_with_the_new_message() {
    let cases = [
        ("Result<I64, Text>", "return Ok(1)"),
        ("Result<Unit, I64>", "return Ok(())"),
        ("Option<Unit>", "return None"),
        ("I64", "return 1"),
    ];
    for (i, (ty, body)) in cases.iter().enumerate() {
        let src = format!("module app\n\nfunction main() -> {ty} {{\n  {body}\n}}\n");
        let dir = project(&format!("refused{i}"), &src);
        let out = rift(&dir, &[]);
        assert_eq!(out.status.code(), Some(2), "{ty}");
        assert_eq!(stdout(&out), "");
        assert!(
            stderr(&out).contains(
                "the entry `app.main` must take no parameters and return Unit or Result<Unit, Text>"
            ),
            "{ty}: {}",
            stderr(&out)
        );
        let r = run_snapshot(&request(&src), 1, &SharedOutput::default());
        assert_eq!(r.get("ok"), Some(&Json::Bool(false)), "{ty}: {r}");
    }
}

#[test]
#[ignore = "step 2"]
fn a_recorded_run_that_returns_err_replays_with_the_same_stderr_and_status() {
    let dir = project("replay", ERR);
    let trace = dir.join("run.trace");
    let trace_arg = trace.to_str().unwrap();
    let live = rift(&dir, &["--record", trace_arg]);
    assert_eq!(live.status.code(), Some(1));
    let replayed = rift(&dir, &["--replay", trace_arg]);
    assert_eq!(replayed.status.code(), Some(1));
    assert_eq!(stdout(&replayed), stdout(&live));
    assert_eq!(stderr(&replayed), "no such file\n");
}

#[test]
#[ignore = "step 2"]
fn the_trace_of_a_run_records_what_the_entry_returned() {
    for (src, expected) in [
        (OK, "{\"ok\":true}"),
        (ERR, "{\"error\":\"no such file\"}"),
        (UNIT_STATUS, "{\"ok\":true}"),
    ] {
        let text = record(src);
        let header = text.lines().next().unwrap();
        assert!(
            header.contains(&format!("\"returned\":{expected}")),
            "{header}"
        );
        read_trace(&text).unwrap();
    }
}

#[test]
#[ignore = "step 2"]
fn a_run_time_error_still_reports_as_before() {
    let dir = project("trap", TRAP);
    let out = rift(&dir, &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).starts_with("rift: run-time error: division by zero"),
        "{}",
        stderr(&out)
    );
    let j = stderr_json(&rift(&dir, &["--json"]));
    assert_eq!(j.get("ok"), Some(&Json::Bool(false)));
    assert!(j.get("returned_error").is_none(), "{j}");

    let text = record(TRAP);
    assert!(!text.contains("\"returned\""), "{text}");
}

#[test]
fn an_entry_that_returns_unit_behaves_as_before() {
    let dir = project("unit", UNIT_STATUS);
    let out = rift(&dir, &[]);
    assert_eq!(out.status.code(), Some(4));
    assert_eq!(stdout(&out), "unit\n");
    assert_eq!(stderr(&out), "");
}

/// Records `src` and returns the trace text.
fn record(src: &str) -> String {
    let mut req = request(src);
    req.record = true;
    let r = run_snapshot(&req, 1, &SharedOutput::default());
    match r.get("recorded") {
        Some(Json::Str(text)) => text.clone(),
        _ => panic!("no recorded trace in {r}"),
    }
}

/// The trace text with the returned-result record removed, as an older version wrote it.
fn without_returned(trace: &str) -> String {
    let (header, rest) = trace.split_once('\n').unwrap();
    let Json::Object(fields) = json::parse(header).unwrap() else {
        panic!("the header is not an object")
    };
    let fields = fields
        .into_iter()
        .filter(|(k, _)| k != "returned")
        .collect();
    format!("{}\n{rest}", Json::Object(fields))
}

fn behavior_of(src: &str, trace: &str) -> Json {
    let files = vec![("app.rift".to_string(), src.to_string())];
    let traces = [("run.trace".to_string(), trace.to_string())];
    tools::behavior(&files, &traces, 1, 1_000_000)
}

fn only_run(report: &Json) -> &Json {
    match report.get("runs") {
        Some(Json::Array(runs)) if runs.len() == 1 => &runs[0],
        other => panic!("expected one run, found {other:?} in {report}"),
    }
}

fn outcome(report: &Json) -> &str {
    match only_run(report).get("outcome") {
        Some(Json::Str(o)) => o,
        other => panic!("no outcome: {other:?} in {report}"),
    }
}

#[test]
#[ignore = "step 2"]
fn an_edit_that_turns_an_ok_run_into_an_err_run_is_a_difference() {
    let trace = record(OK);
    let edited = OK.replace("return Ok(())", "return Err(\"gone\")");
    let report = behavior_of(&edited, &trace);
    assert_eq!(outcome(&report), "different", "{report}");
    let run = only_run(&report);
    assert_eq!(
        run.get("recorded_returned"),
        Some(&json::parse("{\"ok\":true}").unwrap()),
        "{report}"
    );
    assert_eq!(
        run.get("returned"),
        Some(&json::parse("{\"error\":\"gone\"}").unwrap()),
        "{report}"
    );
}

#[test]
#[ignore = "step 2"]
fn an_edit_that_changes_the_err_text_is_a_difference() {
    let trace = record(ERR);
    let edited = ERR.replace("no such file", "no such directory");
    let report = behavior_of(&edited, &trace);
    assert_eq!(outcome(&report), "different", "{report}");
    let run = only_run(&report);
    assert_eq!(
        run.get("recorded_returned"),
        Some(&json::parse("{\"error\":\"no such file\"}").unwrap()),
        "{report}"
    );
    assert_eq!(
        run.get("returned"),
        Some(&json::parse("{\"error\":\"no such directory\"}").unwrap()),
        "{report}"
    );
}

#[test]
#[ignore = "step 2"]
fn a_replay_that_returns_the_recorded_result_is_the_same() {
    for src in [ERR, OK] {
        let trace = record(src);
        let report = behavior_of(src, &trace);
        assert_eq!(outcome(&report), "same", "{report}");
    }
}

#[test]
#[ignore = "step 2"]
fn a_trace_without_the_returned_record_is_never_a_difference_for_it() {
    let trace = without_returned(&record(OK));
    let edited = OK.replace("return Ok(())", "return Err(\"gone\")");
    let report = behavior_of(&edited, &trace);
    assert_eq!(outcome(&report), "same", "{report}");
}

#[test]
fn a_trace_written_before_the_record_existed_still_loads() {
    let text = include_str!("../bench/tasks/replay-ledger/rift/failing.trace");
    read_trace(text).unwrap();
}

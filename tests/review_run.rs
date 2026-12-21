//! Regression tests for `rift_run` in a child process, outside the project lock.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::TestDir;
use rift::json::{self, Json};

fn project_dir(files: &[(&str, &str)]) -> TestDir {
    TestDir::with_files("rift-run-test", files)
}

/// The policy that lets a program of `rift_run` start processes.
const ALLOW_PROCESS: (&str, &str) = (".rift/policy.json", r#"{"allow_run_process": true}"#);

/// One agent session: a `rift mcp` process.
struct Session {
    child: std::process::Child,
    out: BufReader<std::process::ChildStdout>,
    next: u64,
}

impl Session {
    fn start(dir: &Path, name: &str) -> Session {
        Session::start_in(dir, name, None)
    }

    /// Starts the session with `cwd` as its working directory.
    fn start_in(dir: &Path, name: &str, cwd: Option<&Path>) -> Session {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rift"));
        cmd.arg("mcp")
            .arg(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if let Some(cwd) = cwd {
            cmd.current_dir(cwd);
        }
        let mut child = cmd.spawn().unwrap();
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
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn text_field<'a>(result: &'a Json, key: &str) -> &'a str {
    match result.get(key) {
        Some(Json::Str(t)) => t,
        _ => panic!("no text field `{key}` in {result}"),
    }
}

/// A program with a `main` that declares `effects` and runs `body`.
fn program(effects: &str, body: &str) -> String {
    format!("module app\n\nfunction main() -> Unit\neffects {{ {effects} }}\n{{\n{body}\n}}\n")
}

#[test]
fn a_slow_run_does_not_block_another_session() {
    let src = program(
        "io, process",
        "  const _ = process_run(\"sleep\", [\"3\"])\n  print(\"done\")",
    );
    let dir = project_dir(&[("app.rift", &src), ALLOW_PROCESS]);
    let mut a = Session::start(&dir, "agent-a");
    let mut b = Session::start(&dir, "agent-b");
    let (tx, rx) = mpsc::channel();
    let runner = std::thread::spawn(move || {
        let result = a.tool("rift_run", "{}");
        tx.send(()).unwrap();
        (a, result)
    });
    std::thread::sleep(Duration::from_millis(500));
    let started = Instant::now();
    let status = b.tool("rift_status", "{}");
    let waited = started.elapsed();
    assert!(status.get("errors").is_some(), "{status}");
    assert!(
        waited < Duration::from_secs(1),
        "rift_status took {waited:?}"
    );
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the run did not finish");
    let (_a, result) = runner.join().unwrap();
    assert_eq!(text_field(&result, "output"), "done\n", "{result}");
    drop(b);
}

#[test]
fn a_run_past_its_time_limit_is_stopped_with_its_output() {
    // The sleep time includes the process id, so the check below finds only this test's child.
    let seconds = format!("31.{}", std::process::id());
    let sleep = format!("sleep {seconds}");
    let src = program(
        "io, process",
        &format!("  print(\"before\")\n  const _ = process_run(\"sleep\", [\"{seconds}\"])"),
    );
    let dir = project_dir(&[("app.rift", &src), ALLOW_PROCESS]);
    let mut a = Session::start(&dir, "agent");
    let (tx, rx) = mpsc::channel();
    let started = Instant::now();
    let runner = std::thread::spawn(move || {
        let result = a.tool("rift_run", r#"{"timeout_ms":500}"#);
        tx.send(result).unwrap();
        a
    });
    let result = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the run was not stopped within 5 seconds");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(result.get("ok"), Some(&Json::Bool(false)), "{result}");
    assert_eq!(result.get("timed_out"), Some(&Json::Bool(true)), "{result}");
    assert!(text_field(&result, "output").contains("before"), "{result}");
    assert!(text_field(&result, "error").contains("500 ms"), "{result}");
    let _a = runner.join().unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let found = Command::new("pgrep")
            .args(["-f", &sleep])
            .output()
            .unwrap()
            .status
            .success();
        if !found {
            break;
        }
        assert!(Instant::now() < deadline, "a `{sleep}` process is left");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Plan 094: `timeout_ms` ends a run whose tasks sleep, with the output written before.
#[test]
fn a_run_past_its_time_limit_while_nine_hundred_tasks_sleep_a_minute_is_stopped_with_its_output() {
    let src = "module app

function nap(ms: I64) -> Unit
effects { clock }
{
  sleep_ms(ms)
}

function main() -> Unit
effects { io, clock }
{
  print(\"before\")
  var ts: List<Task<Unit>> = []
  var i = 0
  while i < 900 {
    ts = list_push<Task<Unit>>(ts, spawn nap(60000))
    i = i + 1
  }
  for t in ts {
    wait<Unit>(t)
  }
  print(\"after\")
}
";
    let dir = project_dir(&[("app.rift", src)]);
    let mut a = Session::start(&dir, "agent");
    let started = Instant::now();
    let result = a.tool("rift_run", r#"{"timeout_ms":500}"#);
    // The sleeps last a minute: a bound below that shows the run did not wait for them.
    assert!(started.elapsed() < Duration::from_secs(30));
    assert_eq!(result.get("ok"), Some(&Json::Bool(false)), "{result}");
    assert_eq!(result.get("timed_out"), Some(&Json::Bool(true)), "{result}");
    assert_eq!(text_field(&result, "output"), "before\n", "{result}");
    assert!(text_field(&result, "error").contains("500 ms"), "{result}");
}

#[test]
fn a_run_uses_the_project_root_as_its_working_directory() {
    let src = program("io, fs", "  const _ = file_write(\"run-out.txt\", \"x\")");
    let dir = project_dir(&[("app.rift", &src)]);
    let elsewhere = TestDir::new("rift-run-elsewhere");
    let stray = elsewhere.join("run-out.txt");
    let mut s = Session::start_in(&dir, "agent", Some(&elsewhere));
    let result = s.tool("rift_run", "{}");
    assert_eq!(result.get("ok"), Some(&Json::Bool(true)), "{result}");
    let in_project = dir.join("run-out.txt").exists();
    let in_cwd = stray.exists();
    assert!(in_project, "the file is not in the project");
    assert!(!in_cwd, "the file was written to the session's directory");
    drop(s);
}

#[test]
fn eprint_output_comes_back_in_the_result() {
    let src = program("io", "  eprint(\"warn\")\n  print(\"out\")");
    let dir = project_dir(&[("app.rift", &src)]);
    let mut s = Session::start(&dir, "agent");
    let result = s.tool("rift_run", "{}");
    assert_eq!(text_field(&result, "output"), "out\n", "{result}");
    assert!(text_field(&result, "stderr").contains("warn"), "{result}");
    drop(s);
}

#[test]
fn output_is_cut_at_the_limit() {
    let line = "x".repeat(98);
    let src = program(
        "io",
        &format!("  var i = 0\n  while i < 3000 {{\n    print(\"{line}\")\n    i = i + 1\n  }}"),
    );
    let dir = project_dir(&[("app.rift", &src)]);
    let mut s = Session::start(&dir, "agent");
    let result = s.tool("rift_run", "{}");
    assert_eq!(text_field(&result, "output").len(), 65_536, "{result}");
    assert_eq!(
        result.get("output_truncated"),
        Some(&Json::Bool(true)),
        "{result}"
    );
    drop(s);
}

#[test]
fn record_and_replay_work_through_the_daemon() {
    let src = program("io, random", "  print(text_of_int(random_below(1000000)))");
    let dir = project_dir(&[("app.rift", &src)]);
    let mut s = Session::start(&dir, "agent");
    let recorded = s.tool("rift_run", r#"{"record":true}"#);
    assert_eq!(recorded.get("ok"), Some(&Json::Bool(true)), "{recorded}");
    let trace_file = text_field(&recorded, "trace_file").to_string();
    assert!(dir.join(&trace_file).is_file(), "{trace_file}");
    let replayed = s.tool("rift_run", &format!(r#"{{"replay":"{trace_file}"}}"#));
    assert_eq!(replayed.get("ok"), Some(&Json::Bool(true)), "{replayed}");
    assert_eq!(
        text_field(&replayed, "output"),
        text_field(&recorded, "output")
    );
    drop(s);
}

#[test]
fn a_run_time_error_through_the_daemon_has_a_trace() {
    let src = "module app\n\nfunction divide(n: I64) -> I64\n{\n  return 10 / n\n}\n\n\
               function main() -> Unit\neffects { io }\n{\n  print(text_of_int(divide(0)))\n}\n";
    let dir = project_dir(&[("app.rift", src)]);
    let mut s = Session::start(&dir, "agent");
    let result = s.tool("rift_run", "{}");
    assert_eq!(result.get("ok"), Some(&Json::Bool(false)), "{result}");
    assert!(
        text_field(&result, "error").contains("division by zero"),
        "{result}"
    );
    let Some(Json::Array(frames)) = result.get("trace") else {
        panic!("{result}")
    };
    assert_eq!(frames.len(), 2, "{result}");
    for frame in frames {
        assert_eq!(text_field(frame, "file"), "app.rift", "{frame}");
        assert!(frame.get("function").is_some(), "{frame}");
        assert!(frame.get("line").is_some(), "{frame}");
        assert!(frame.get("column").is_some(), "{frame}");
    }
    drop(s);
}

#[test]
fn a_run_in_a_project_with_errors_is_refused() {
    let src = "module app\n\nfunction main() -> Unit\n{\n  const n: I64 = \"text\"\n}\n";
    let dir = project_dir(&[("app.rift", src)]);
    let mut s = Session::start(&dir, "agent");
    let (is_error, text) = s.tool_text("rift_run", "{}");
    assert!(is_error, "{text}");
    assert!(text.contains("fix them before running"), "{text}");
    drop(s);
}

#[test]
fn a_run_snapshot_outside_its_own_group_stops_only_itself() {
    // This child shares the test binary's process group. Before the watchdog checked
    // that it leads its group, it killed the whole group, including this test binary.
    let req = rift::tools::RunRequest {
        files: vec![(
            "app.rift".into(),
            program("process", "  const _ = process_run(\"sleep\", [\"2\"])"),
        )],
        entry: None,
        args: Vec::new(),
        max_steps: 1_000_000,
        record: false,
        replay: None,
        stdin: None,
        timeout_ms: 300,
        tasks: 1,
        replays: Vec::new(),
        behavior: false,
        sandbox: None,
    };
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
    let lines = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the child did not stop within 10 seconds");
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(124));
    let last = lines.iter().rev().find(|l| !l.trim().is_empty()).unwrap();
    let result = json::parse(last).unwrap();
    assert_eq!(result.get("timed_out"), Some(&Json::Bool(true)), "{result}");
}

#[test]
fn rift_trace_events_replays_through_the_daemon_and_returns_the_events_it_chose() {
    let src = program("io", "  print(\"one\")\n  print(\"two\")");
    let dir = project_dir(&[("app.rift", &src)]);
    let mut s = Session::start(&dir, "agent");
    let run = s.tool("rift_run", r#"{"record":true}"#);
    let trace = text_field(&run, "trace_file").to_string();
    let got = s.tool(
        "rift_trace_events",
        &format!(r#"{{"replay":"{trace}","effect":"print","limit":1}}"#),
    );
    assert_eq!(got.get("matched"), Some(&Json::Num("2".into())), "{got}");
    assert_eq!(got.get("omitted"), Some(&Json::Num("1".into())), "{got}");
    let Some(Json::Array(events)) = got.get("events") else {
        panic!("{got}")
    };
    assert_eq!(
        events[0].to_string(),
        r#"{"seq":1,"task":"","fn":"app.main","kind":"effect","at":{"function":"app.main","file":"app.rift","line":6,"column":3},"effect":"print","args":["one"],"result":null,"trace_line":2}"#
    );
    let (is_error, text) = s.tool_text("rift_trace_events", r#"{"replay":"none.trace"}"#);
    assert!(is_error, "{text}");
}

#[test]
fn rift_run_passes_args_through_the_daemon() {
    let src = program("io, env", "  print(text_join(program_args(), \",\"))");
    let dir = project_dir(&[("app.rift", &src)]);
    let mut s = Session::start(&dir, "agent");
    let run = s.tool("rift_run", r#"{"args":["--dir","tmp","get","k1"]}"#);
    assert_eq!(run.get("ok"), Some(&Json::Bool(true)), "{run}");
    assert_eq!(text_field(&run, "output"), "--dir,tmp,get,k1\n", "{run}");
    drop(s);
}

#[cfg(unix)]
#[test]
fn a_run_past_its_time_limit_leaves_no_child_in_a_group_or_session_of_its_own() {
    let dir = project_dir(&[ALLOW_PROCESS]);
    let script = "use POSIX; if (!fork) { setsid(); sleep 2; open F, \">$ARGV[0]\"; exit } wait;";
    std::fs::write(dir.join("session.pl"), script).unwrap();
    let src = program(
        "io, process",
        "  const _ = process_run(\"perl\", [\"session.pl\", \"survived\"])",
    );
    std::fs::write(dir.join("app.rift"), src).unwrap();
    let mut a = Session::start(&dir, "agent");
    // A limit in the sandbox would put the child in a group of its own.
    for args in [
        r#"{"timeout_ms":500}"#,
        r#"{"timeout_ms":500,"sandbox":{"timeout_ms":50000}}"#,
        r#"{"timeout_ms":50000,"sandbox":{"timeout_ms":500}}"#,
    ] {
        let result = a.tool("rift_run", args);
        assert_eq!(result.get("timed_out"), Some(&Json::Bool(true)), "{result}");
    }
    std::thread::sleep(Duration::from_millis(2500));
    assert!(!dir.join("survived").exists());
}

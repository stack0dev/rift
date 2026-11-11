//! Regression tests for the daemon start and the MCP transport.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::TestDir;
use rift::json::{self, Json};
use rift::project::Project;

const UTIL: &str = "module util\n\nfunction double(n: I64) -> I64\n{\n  return n * 2\n}\n";

fn project_dir(files: &[(&str, &str)]) -> TestDir {
    TestDir::with_files("rift-daemon-test", files)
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

    fn send_raw(&mut self, bytes: &[u8]) {
        let stdin = self.child.stdin.as_mut().unwrap();
        stdin.write_all(bytes).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
    }

    fn read_reply(&mut self) -> Json {
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        json::parse(&line).unwrap_or_else(|e| panic!("bad reply {line:?}: {e}"))
    }

    fn rpc(&mut self, method: &str, params: &str) -> Json {
        let id = self.next;
        self.next += 1;
        let msg = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#);
        self.send_raw(msg.as_bytes());
        self.read_reply()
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
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn error_code(reply: &Json) -> Option<&Json> {
    reply.get("error").and_then(|e| e.get("code"))
}

#[test]
fn a_tool_named_shutdown_is_refused() {
    let dir = project_dir(&[("util.rift", UTIL)]);
    let mut s = Session::start(&dir, "agent");
    let (is_error, text) = s.tool_text("$shutdown", "{}");
    assert!(is_error, "{text}");
    assert!(text.contains("there is no tool"), "{text}");
    let (is_error, text) = s.tool_text("rift_status", "{}");
    assert!(!is_error, "the daemon is still running: {text}");
    drop(s);
}

#[test]
fn invalid_utf8_on_stdin_gets_an_error_and_the_server_goes_on() {
    let dir = project_dir(&[("util.rift", UTIL)]);
    let mut s = Session::start(&dir, "agent");
    let mut bytes = br#"{"jsonrpc":"2.0","id":7,"method":"ping","params":""#.to_vec();
    bytes.push(0xFF);
    bytes.extend_from_slice(br#""}"#);
    s.send_raw(&bytes);
    let reply = s.read_reply();
    assert_eq!(
        error_code(&reply),
        Some(&Json::Num("-32700".into())),
        "{reply}"
    );
    let ping = s.rpc("ping", "{}");
    assert!(ping.get("result").is_some(), "{ping}");
    drop(s);
}

#[test]
fn a_batch_array_gets_an_invalid_request_error() {
    let dir = project_dir(&[("util.rift", UTIL)]);
    let mut s = Session::start(&dir, "agent");
    s.send_raw(b"[]");
    let reply = s.read_reply();
    assert_eq!(
        error_code(&reply),
        Some(&Json::Num("-32600".into())),
        "{reply}"
    );
    assert_eq!(reply.get("id"), Some(&Json::Null), "{reply}");
    drop(s);
}

#[test]
fn a_second_daemon_does_not_remove_a_live_socket() {
    let dir = project_dir(&[("util.rift", UTIL)]);
    let mut s = Session::start(&dir, "agent");
    let (is_error, text) = s.tool_text("rift_status", "{}");
    assert!(!is_error, "{text}");
    let info = fs::read_to_string(dir.join(".rift/daemon.json")).unwrap();
    let info = json::parse(&info).unwrap();
    let Some(Json::Str(socket)) = info.get("socket") else {
        panic!("{info}")
    };
    let second = Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("daemon")
        .arg(&dir)
        .output()
        .unwrap();
    assert!(!second.status.success());
    assert!(Path::new(socket).exists());
    let (is_error, text) = s.tool_text("rift_status", "{}");
    assert!(!is_error, "{text}");
    drop(s);
}

#[test]
fn idle_minutes_zero_is_refused() {
    let dir = project_dir(&[("util.rift", UTIL)]);
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("daemon")
        .arg(&dir)
        .args(["--idle-minutes", "0"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--idle-minutes"), "{stderr}");
}

#[test]
fn a_reconnect_after_the_daemon_stopped_still_works() {
    let dir = project_dir(&[("util.rift", UTIL)]);
    let mut s = Session::start(&dir, "agent");
    let (is_error, text) = s.tool_text("rift_status", "{}");
    assert!(!is_error, "{text}");
    let stopped = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["daemon", "--stop"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(stopped.status.success());
    let (is_error, text) = s.tool_text("rift_status", "{}");
    assert!(!is_error, "{text}");
    drop(s);
}

/// Waits until `.rift/daemon.log` in `dir` has a whole line, and returns the log.
fn wait_for_log(dir: &Path) -> String {
    let start = Instant::now();
    loop {
        let log = fs::read_to_string(dir.join(".rift/daemon.log")).unwrap_or_default();
        if log.contains('\n') {
            return log;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the daemon wrote nothing to its log"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A daemon that stops removes its socket and lets `.rift/lock` go after that. A
/// session that finds no socket in between starts a new daemon, which finds the lock
/// held. Here the test holds the lock to make that state last.
#[test]
#[ignore = "fails until a new daemon waits for the lock"]
fn a_daemon_started_while_the_old_one_still_holds_the_lock_starts_when_it_lets_go() {
    let dir = project_dir(&[("util.rift", UTIL)]);
    let holder = Project::load(&dir, 1).unwrap();
    let root = dir.to_path_buf();
    let call = std::thread::spawn(move || {
        let mut s = Session::start(&root, "agent");
        let answer = s.tool_text("rift_status", "{}");
        (s, answer)
    });
    let log = wait_for_log(&dir);
    drop(holder);
    let (s, (is_error, text)) = call.join().unwrap();
    assert!(
        !is_error,
        "{text}\nthe daemon log when the lock was let go:\n{log}"
    );
    drop(s);
}

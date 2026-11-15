//! Regression tests for the daemon start and the MCP transport.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Barrier};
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
    assert!(log.contains("waiting for `.rift/lock`"), "{log}");
    drop(holder);
    let (s, (is_error, text)) = call.join().unwrap();
    assert!(
        !is_error,
        "{text}\nthe daemon log when the lock was let go:\n{log}"
    );
    drop(s);
}

/// Waits until `done` holds, for at most a minute.
fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(60), "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The process id that `.rift/daemon.json` names.
fn recorded_pid(dir: &Path) -> u32 {
    let info = json::parse(&fs::read_to_string(dir.join(".rift/daemon.json")).unwrap()).unwrap();
    match info.get("pid") {
        Some(Json::Num(n)) => n.parse().unwrap(),
        _ => panic!("{info}"),
    }
}

/// The ids of the running `rift daemon` processes for `dir`. A process that has
/// ended and not been waited for has no arguments, so it is not counted.
fn daemon_pids(dir: &Path) -> Vec<u32> {
    let want = format!(" daemon {}", dir.canonicalize().unwrap().display());
    let out = Command::new("ps")
        .args(["-A", "-ww", "-o", "pid=", "-o", "args="])
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let (pid, args) = l.trim_start().split_once(' ')?;
            if args.ends_with(&want) {
                pid.parse().ok()
            } else {
                None
            }
        })
        .collect()
}

fn stop_daemon(dir: &Path) {
    let stopped = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["daemon", "--stop"])
        .arg(dir)
        .output()
        .unwrap();
    assert!(stopped.status.success(), "{stopped:?}");
}

/// Each session finds the socket gone and may start a daemon of its own. One of them
/// gets the project; the others give up, and every session gets an answer from the
/// one that did. No daemon that waited gets the project after that one stops.
#[test]
fn sixteen_sessions_that_reconnect_at_once_after_a_stop_share_one_new_daemon() {
    let dir = project_dir(&[("util.rift", UTIL)]);
    let mut sessions: Vec<Session> = (0..16)
        .map(|i| Session::start(&dir, &format!("agent{i}")))
        .collect();
    for s in &mut sessions {
        let (is_error, text) = s.tool_text("rift_status", "{}");
        assert!(!is_error, "{text}");
    }
    let old = recorded_pid(&dir);
    stop_daemon(&dir);
    let barrier = Arc::new(Barrier::new(sessions.len()));
    let calls: Vec<_> = sessions
        .into_iter()
        .map(|mut s| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                let answer = s.tool_text("rift_status", "{}");
                (s, answer)
            })
        })
        .collect();
    let mut sessions = Vec::new();
    for call in calls {
        let (s, (is_error, text)) = call.join().unwrap();
        assert!(!is_error, "{text}");
        sessions.push(s);
    }
    let new = recorded_pid(&dir);
    assert_ne!(new, old);
    // Only the daemon that holds the lock serves, and it has not stopped, so every
    // answer came from it.
    wait_until("the daemons that gave up did not exit", || {
        daemon_pids(&dir) == [new]
    });
    stop_daemon(&dir);
    wait_until("a daemon is still running after the stop", || {
        daemon_pids(&dir).is_empty()
    });
    drop(sessions);
}

#[test]
fn a_daemon_that_cannot_start_is_reported_with_its_log() {
    let dir = project_dir(&[("util.rift", UTIL)]);
    fs::create_dir_all(dir.join(".rift/lock")).unwrap();
    let mut s = Session::start(&dir, "agent");
    let (is_error, text) = s.tool_text("rift_status", "{}");
    assert!(is_error, "{text}");
    assert!(text.contains("the daemon did not start"), "{text}");
    assert!(text.contains("rift: cannot lock the project"), "{text}");
    drop(s);
}

/// A process that waits for the lock takes it when the holder it found lets go, and
/// gives up when another holder took it in between, whether that holder still has it
/// or let it go too. One holder at a time either way.
#[test]
fn a_lock_that_passed_to_another_holder_during_the_wait_is_not_taken() {
    use rift::fsafe::{Dir, Lock, Taken};
    use std::cell::RefCell;
    let dir = TestDir::new("rift-lock-test");
    let d = Dir::open(&dir).unwrap();
    // Another test's thread can fork while a lock's file is open here, and the child
    // keeps the lock until it calls exec. So a take of a free lock waits a little.
    let retry = || {
        let start = Instant::now();
        move || {
            std::thread::sleep(Duration::from_millis(1));
            start.elapsed() < Duration::from_secs(60)
        }
    };
    let take_free = || match Lock::take(&d, "lock", retry()).unwrap() {
        Taken::Got(lock) => lock,
        _ => panic!("the lock is free"),
    };

    // The holder lets go during the wait: the waiter takes it.
    let first = RefCell::new(Some(take_free()));
    let wait = retry();
    let taken = Lock::take(&d, "lock", || {
        drop(first.borrow_mut().take());
        wait()
    })
    .unwrap();
    assert!(matches!(taken, Taken::Got(_)));
    drop(taken);

    // Another holder takes it during the wait and keeps it.
    let first = RefCell::new(Some(take_free()));
    let second = RefCell::new(None);
    let mut waits = 0;
    let taken = Lock::take(&d, "lock", || {
        waits += 1;
        if waits > 1 {
            return false;
        }
        drop(first.borrow_mut().take());
        *second.borrow_mut() = Some(take_free());
        true
    })
    .unwrap();
    assert!(matches!(taken, Taken::Passed));
    assert!(matches!(
        Lock::take(&d, "lock", || false).unwrap(),
        Taken::Held
    ));
    drop(second.borrow_mut().take());

    // Another holder takes it during the wait and lets it go before the next try.
    let first = RefCell::new(Some(take_free()));
    let taken = Lock::take(&d, "lock", || {
        drop(first.borrow_mut().take());
        drop(take_free());
        true
    })
    .unwrap();
    assert!(matches!(taken, Taken::Passed));
    drop(take_free());
}

/// A child process started while the lock is held, which has not called `exec`, has a
/// copy of every descriptor of its parent. With `flock` it kept the lock after the
/// holder let it go, and the next open of the project was refused with "another Rift
/// process has this project open" though none had: `tests/review_phase3c.rs` failed
/// that way in about one run of three, when one test started a process while another
/// had a project open. The lock is the process's own now, and a child never has it.
#[test]
fn a_child_started_while_the_lock_is_held_does_not_keep_it_after_the_holder_lets_go() {
    use rift::fsafe::{Dir, Lock, Taken};
    use rift::project::Project;
    let dir = project_dir(&[("util.rift", UTIL)]);
    let p = Project::load(&dir, 1).unwrap();
    // SAFETY: the child calls only `pause` and `_exit`, which a forked child of a
    // process with threads may call; the parent ends it and reaps it below.
    let child = unsafe { libc::fork() };
    assert!(child >= 0, "fork failed");
    if child == 0 {
        // SAFETY: as above. The child holds its copies of the descriptors until it ends.
        unsafe {
            libc::pause();
            libc::_exit(0);
        }
    }
    drop(p);
    // The child is alive and has not called `exec`: the lock is free all the same.
    let again = Project::load(&dir, 1);
    let rift = Dir::open(&dir).unwrap().child(".rift", false).unwrap();
    let held = again.is_ok() && matches!(Lock::take(&rift, "lock", || false), Ok(Taken::Held));
    let reopened = again.map(drop);
    let free = matches!(Lock::take(&rift, "lock", || false), Ok(Taken::Got(_)));
    // SAFETY: `child` is the process forked above, which waits in `pause`.
    unsafe {
        libc::kill(child, libc::SIGKILL);
        libc::waitpid(child, std::ptr::null_mut(), 0);
    }
    assert_eq!(
        reopened,
        Ok(()),
        "the project opens again while the child lives"
    );
    assert!(
        held,
        "the open project holds the lock against a second take"
    );
    assert!(free, "the lock is free once the project is closed");
}

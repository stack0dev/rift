//! Regression tests for the daemon socket: where it lives and who may use it.
//!
//! The check that refuses a peer owned by another user is not tested here. It needs
//! two user accounts, and these tests run under one.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::TestDir;
use rift::json::{self, Json};

const UTIL: &str = "module util\n\nfunction double(n: I64) -> I64\n{\n  return n * 2\n}\n";
const LIMIT: Duration = Duration::from_secs(60);

fn unique(prefix: &str) -> String {
    static N: AtomicUsize = AtomicUsize::new(0);
    format!(
        "{prefix}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    )
}

fn project_dir() -> TestDir {
    TestDir::with_files("rift-socket-test", &[("util.rift", UTIL)])
}

/// A short directory under `/tmp`, removed when the value is dropped. A test makes it
/// before its project directory, so the project's daemon is stopped while the socket
/// directory still exists.
struct Base(PathBuf);

impl std::ops::Deref for Base {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for Base {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Base {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A short base directory under `/tmp` that only this user can enter.
fn private_base() -> Base {
    named_base(&unique("/tmp/rift-t"))
}

fn named_base(path: &str) -> Base {
    let base = PathBuf::from(path);
    fs::DirBuilder::new().mode(0o700).create(&base).unwrap();
    Base(base)
}

/// The directory the daemon must use under `base`.
fn socket_dir(base: &Path) -> PathBuf {
    base.join(format!("rift-{}", fs::metadata(base).unwrap().uid()))
}

/// Stops the project's daemon.
fn stop(dir: &Path, tmpdir: Option<&Path>) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rift"));
    cmd.args(["daemon", "--stop"]).arg(dir);
    if let Some(t) = tmpdir {
        cmd.env("TMPDIR", t);
    }
    let _ = cmd.output();
}

struct Finished {
    success: bool,
    stderr: String,
}

/// Runs `rift daemon DIR` with `TMPDIR` set and waits for it to end. A daemon that
/// starts instead of failing is stopped, and the test fails.
fn run_daemon(dir: &Path, tmpdir: &Path) -> Finished {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("daemon")
        .arg(dir)
        .env("TMPDIR", tmpdir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if start.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            stop(dir, Some(tmpdir));
            panic!("the daemon started instead of failing");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    Finished {
        success: status.success(),
        stderr,
    }
}

/// One agent session: a `rift mcp` process. Replies are read on a thread so a stuck
/// session fails the test instead of hanging it.
struct Session {
    child: std::process::Child,
    lines: mpsc::Receiver<String>,
    next: u64,
}

impl Session {
    fn start(dir: &Path, tmpdir: Option<&Path>) -> Session {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rift"));
        cmd.arg("mcp")
            .arg(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if let Some(t) = tmpdir {
            cmd.env("TMPDIR", t);
        }
        let mut child = cmd.spawn().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in out.lines() {
                let Ok(line) = line else { return };
                if tx.send(line).is_err() {
                    return;
                }
            }
        });
        let mut s = Session {
            child,
            lines,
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
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        let line = self
            .lines
            .recv_timeout(LIMIT)
            .expect("the session did not answer in time");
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

    fn status_works(&mut self) {
        let (is_error, text) = self.tool_text("rift_status", "{}");
        assert!(!is_error, "{text}");
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The socket path the daemon wrote to `.rift/daemon.json`.
fn recorded_socket(dir: &Path) -> PathBuf {
    let info = fs::read_to_string(dir.join(".rift/daemon.json")).unwrap();
    let info = json::parse(&info).unwrap();
    let Some(Json::Str(socket)) = info.get("socket") else {
        panic!("{info}")
    };
    PathBuf::from(socket)
}

fn entries(dir: &Path) -> usize {
    fs::read_dir(dir).map_or(0, |d| d.count())
}

#[test]
fn the_socket_is_in_a_private_directory() {
    let base = private_base();
    let dir = project_dir();
    let mut s = Session::start(&dir, Some(&base));
    s.status_works();
    let socket = recorded_socket(&dir);
    let parent = socket.parent().unwrap();
    assert_eq!(parent, socket_dir(&base));
    let meta = fs::metadata(parent).unwrap();
    assert_eq!(meta.uid(), fs::metadata(&base).unwrap().uid());
    assert_eq!(meta.permissions().mode() & 0o777, 0o700);
    assert_eq!(
        fs::symlink_metadata(&socket).unwrap().permissions().mode() & 0o777,
        0o600
    );
    drop(s);
    stop(&dir, Some(&base));
}

#[test]
fn a_socket_directory_open_to_others_is_refused() {
    let base = private_base();
    let dir = project_dir();
    let open = socket_dir(&base);
    fs::DirBuilder::new().mode(0o755).create(&open).unwrap();
    fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).unwrap();
    let out = run_daemon(&dir, &base);
    assert!(!out.success);
    assert!(
        out.stderr.contains(&open.display().to_string()),
        "{}",
        out.stderr
    );
    assert_eq!(entries(&open), 0);
    assert_eq!(
        fs::metadata(&open).unwrap().permissions().mode() & 0o777,
        0o755,
        "the mode of an existing directory is not changed"
    );
    stop(&dir, Some(&base));
}

#[test]
fn a_socket_directory_that_is_a_link_is_refused() {
    let base = private_base();
    let dir = project_dir();
    let target = base.join("elsewhere");
    fs::DirBuilder::new().mode(0o700).create(&target).unwrap();
    let link = socket_dir(&base);
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let out = run_daemon(&dir, &base);
    assert!(!out.success);
    assert!(
        out.stderr.contains(&link.display().to_string()),
        "{}",
        out.stderr
    );
    assert_eq!(entries(&target), 0);
    stop(&dir, Some(&base));
}

#[test]
fn two_sessions_with_different_tmpdir_share_one_daemon() {
    let base1 = private_base();
    let base2 = private_base();
    let dir = project_dir();
    let mut a = Session::start(&dir, Some(&base1));
    a.status_works();
    let mut b = Session::start(&dir, Some(&base2));
    b.status_works();
    assert_eq!(
        entries(&socket_dir(&base2)),
        0,
        "the second session made no socket"
    );
    let canonical = dir.canonicalize().unwrap();
    let found = Command::new("pgrep")
        .arg("-f")
        .arg(format!("rift daemon {}", canonical.display()))
        .output()
        .unwrap();
    let pids = String::from_utf8_lossy(&found.stdout);
    assert_eq!(pids.lines().count(), 1, "daemons found: {pids}");
    drop(a);
    drop(b);
    stop(&dir, Some(&base1));
}

#[test]
fn a_file_that_is_not_a_socket_at_the_path_is_not_connected_to() {
    let base = private_base();
    let dir = project_dir();
    let decoy = dir.join("not-a-socket");
    fs::write(&decoy, "plain text\n").unwrap();
    fs::create_dir_all(dir.join(".rift")).unwrap();
    fs::write(
        dir.join(".rift/daemon.json"),
        format!(r#"{{"pid": 1, "socket": "{}"}}"#, decoy.display()),
    )
    .unwrap();
    let mut s = Session::start(&dir, Some(&base));
    s.status_works();
    assert_eq!(fs::read_to_string(&decoy).unwrap(), "plain text\n");
    assert_eq!(recorded_socket(&dir).parent().unwrap(), socket_dir(&base));
    drop(s);
    stop(&dir, Some(&base));
}

#[test]
fn a_long_base_directory_gives_a_clear_error() {
    let name = unique("/tmp/rift-t-long");
    let path = format!("{name}{}", "x".repeat(120 - name.len()));
    assert_eq!(path.len(), 120);
    let base = named_base(&path);
    let dir = project_dir();
    let out = run_daemon(&dir, &base);
    assert!(!out.success);
    assert!(out.stderr.contains("TMPDIR"), "{}", out.stderr);
    assert!(out.stderr.contains("XDG_RUNTIME_DIR"), "{}", out.stderr);
    stop(&dir, Some(&base));
}

#[test]
fn the_existing_flow_still_works() {
    let dir = project_dir();
    let mut s = Session::start(&dir, None);
    s.status_works();
    let stopped = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["daemon", "--stop"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(stopped.status.success());
    drop(s);
    stop(&dir, None);
}

//! Tests for the third independent I/O review.

mod common;

use common::*;
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard};

struct Scratch(TestDir);

impl Scratch {
    fn new(name: &str) -> Self {
        Self(TestDir::new(&format!("rift-review-io3-{name}")))
    }

    fn program(&self, body: &str) -> PathBuf {
        let src = format!("module t\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n");
        let errors: Vec<_> = diags_of(&build(&[("main.rift", &src)]))
            .into_iter()
            .filter(|d| !rift::diag::is_lint(d.code))
            .collect();
        assert!(errors.is_empty(), "{errors:#?}");
        let path = self.0.join("main.rift");
        fs::write(&path, src).unwrap();
        path
    }
}

/// Serializes starting child processes in this file.
static SPAWN: Mutex<()> = Mutex::new(());

fn spawn_guard() -> MutexGuard<'static, ()> {
    SPAWN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rift"))
}

/// Starts the child while holding `SPAWN`. macOS cannot create a socket pair with
/// close-on-exec set, so a child started between the two steps of making the pair
/// inherits the reader, and a write to the closed output then succeeds.
fn start(command: &mut Command) -> Child {
    let _guard = spawn_guard();
    command.spawn().unwrap()
}

/// Runs the command to the end with stdin closed and stdout and stderr captured.
fn run(command: &mut Command) -> Output {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    start(command).wait_with_output().unwrap()
}

/// Runs the command to the end with stdout connected to a socket whose reader is
/// already closed, so every write to stdout fails with a broken pipe.
#[cfg(unix)]
fn output_with_closed_stdout(command: &mut Command) -> Output {
    let child = {
        let _guard = spawn_guard();
        let (writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
        drop(reader);
        let fd: std::os::fd::OwnedFd = writer.into();
        command
            .stdin(Stdio::null())
            .stdout(Stdio::from(fd))
            .stderr(Stdio::piped());
        command.spawn().unwrap()
    };
    child.wait_with_output().unwrap()
}

#[cfg(unix)]
#[test]
fn trap_does_not_hide_output_failure_in_live_and_replay() {
    let dir = Scratch::new("trap-output");
    // The first print stays in the CLI's BufWriter until the host is dropped.
    let path = dir.program("print(\"hello\")\nprint(text_of_int(1 / 0))");
    let trace = dir.0.join("run.trace");
    let recorded = run(cli().arg("run").arg(&path).arg("--record").arg(&trace));
    assert_eq!(recorded.status.code(), Some(1));
    assert_eq!(recorded.stdout, b"hello\n");
    assert!(String::from_utf8_lossy(&recorded.stderr).contains("division by zero"));

    let mut failures = Vec::new();
    for replay in [false, true] {
        for json in [false, true] {
            let mut command = cli();
            command.arg("run").arg(&path);
            if replay {
                command.arg("--replay").arg(&trace);
            }
            if json {
                command.arg("--json");
            }
            let output = output_with_closed_stdout(&mut command);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(1), "{stderr}");
            assert!(!stderr.contains("panicked"), "{stderr}");
            assert!(stderr.contains("division by zero"), "{stderr}");
            if !stderr.contains("cannot write output") {
                failures.push(format!("replay={replay}, json={json}: {stderr}"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "Report the failed output flush as well as the original trap:\n{}",
        failures.join("\n")
    );
}

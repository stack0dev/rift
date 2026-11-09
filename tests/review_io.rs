//! Regression tests for the independent I/O review.

mod common;

use common::*;
use rift::host::{Trace, TraceEntry, write_trace};
use rift::value::Value;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("rift-review-io-{name}-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn program(body: &str) -> String {
    format!("module t\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n")
}

fn checked(src: &str) -> rift::store::Workspace {
    let ws = build(&[("t.rift", src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    ws
}

#[test]
fn read_line_preserves_carriage_returns_before_the_line_ending() {
    let dir = Scratch::new("line-endings");
    let src = program(
        r#"  match read_line() {
    Some(line) => print(text_of_int(text_length(line)))
    None => print("EOF")
  }"#,
    );
    checked(&src);
    let path = dir.0.join("main.rift");
    fs::write(&path, src).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("run")
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The last CR and LF form the line ending. The first CR is line data.
    child.stdin.take().unwrap().write_all(b"x\r\r\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"2\n");
}

#[cfg(unix)]
#[test]
fn eprint_write_failure_is_a_runtime_error_in_live_and_replay() {
    let dir = Scratch::new("stderr-failure");
    let src = program("  eprint(\"message\")");
    checked(&src);
    let path = dir.0.join("main.rift");
    let ws = build(&[(path.to_str().unwrap(), &src)]);
    fs::write(&path, src).unwrap();
    let trace = dir.0.join("run.trace");
    fs::write(
        &trace,
        write_trace(&Trace {
            entry: "t.main".into(),
            program: ws.program_hash(),
            entries: vec![TraceEntry {
                effect: "eprint".into(),
                args: vec![Value::text("message")],
                result: Ok(Value::Unit),
            }],
        }),
    )
    .unwrap();
    let mut statuses = Vec::new();
    for replay in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rift"));
        command.arg("run").arg(&path);
        if replay {
            command.arg("--replay").arg(&trace);
        }
        // Close the peer before starting the child. Every write must fail.
        let (writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
        drop(reader);
        let fd: std::os::fd::OwnedFd = writer.into();
        let output = command.stderr(Stdio::from(fd)).output().unwrap();
        statuses.push(output.status.code());
    }
    assert_eq!(statuses, [Some(1), Some(1)], "a write error must not panic");
}

#[test]
fn check_keeps_paths_after_the_option_separator() {
    let dir = Scratch::new("check-separator");
    let cwd = dir.0.join("good");
    fs::create_dir_all(&cwd).unwrap();
    fs::write(cwd.join("good.rift"), "module good\n").unwrap();
    let bad = "module bad\nfunction f() -> I64 { return true }\n";
    assert!(diags(bad).iter().any(|d| !rift::diag::is_lint(d.code)));
    fs::write(dir.0.join("bad.rift"), bad).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rift"))
        .current_dir(&cwd)
        .args(["check", "--", "../bad.rift"])
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "the requested file has a type error: {output:?}"
    );
}

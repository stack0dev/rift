//! Tests for the third independent I/O review.

mod common;

use common::*;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("rift-review-io3-{name}-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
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

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rift"))
}

#[cfg(unix)]
fn closed_output() -> Stdio {
    let (writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
    drop(reader);
    let fd: std::os::fd::OwnedFd = writer.into();
    Stdio::from(fd)
}

#[cfg(unix)]
#[test]
fn trap_does_not_hide_output_failure_in_live_and_replay() {
    let dir = Scratch::new("trap-output");
    // The first print stays in the CLI's BufWriter until the host is dropped.
    let path = dir.program("print(\"hello\")\nprint(text_of_int(1 / 0))");
    let trace = dir.0.join("run.trace");
    let recorded = cli()
        .arg("run")
        .arg(&path)
        .arg("--record")
        .arg(&trace)
        .output()
        .unwrap();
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
            let output = command.stdout(closed_output()).output().unwrap();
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

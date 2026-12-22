//! Tests for the second independent I/O review.

mod common;

use common::*;
use rift::host::{Host, ReplayHost, Trace, TraceArg, TraceEntry, read_trace};
use rift::tasks::TaskId;
use rift::value::Value;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard};

struct Scratch(TestDir);

impl Scratch {
    fn new(name: &str) -> Self {
        Self(TestDir::new(&format!("rift-review-io2-{name}")))
    }

    fn program(&self, body: &str) -> PathBuf {
        let src =
            format!("module t\nfunction main() -> Unit\neffects {{ io, env }}\n{{\n{body}\n}}\n");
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
fn cli_stdout_failures_do_not_panic() {
    let dir = Scratch::new("cli-output");
    let path = dir.program("print(\"hello\")");
    let path = path.to_str().unwrap();
    let cases = [
        vec!["check", path],
        vec!["check", "--json", path],
        vec!["fmt", "--check", path],
        vec!["guide"],
        vec!["version"],
        vec!["help"],
        vec!["gen", "--defs", "1", "--out", dir.0.to_str().unwrap()],
        vec!["bench", "--defs", "1", "--edits", "0", "--threads", "1"],
    ];
    let mut failures = Vec::new();
    for args in cases {
        let output = output_with_closed_stdout(cli().args(&args));
        if !matches!(output.status.code(), Some(1 | 2)) {
            failures.push(format!(
                "{args:?}: {:?}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[cfg(unix)]
#[test]
fn final_print_failure_is_reported_in_live_and_replay() {
    let dir = Scratch::new("final-print");
    let path = dir.program("print(\"hello\")");
    let trace = dir.0.join("run.trace");
    let recorded = run(cli().arg("run").arg(&path).arg("--record").arg(&trace));
    assert!(recorded.status.success(), "{recorded:?}");
    let mut statuses = Vec::new();
    for replay in [false, true] {
        let mut command = cli();
        command.arg("run").arg(&path);
        if replay {
            command.arg("--replay").arg(&trace);
        }
        let output = output_with_closed_stdout(&mut command);
        statuses.push(output.status.code());
    }
    assert_eq!(
        statuses,
        [Some(1), Some(1)],
        "failed output must stop the run"
    );
}

#[test]
fn replay_read_line_flushes_the_prompt() {
    struct FlushFails;
    impl Write for FlushFails {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed output"))
        }
    }
    let mut host = ReplayHost::new(
        FlushFails,
        Trace {
            waiting: false,
            stopped: None,
            returned: None,
            entry: "t.main".into(),
            program: String::new(),
            entries: vec![
                TraceEntry {
                    channel: None,
                    task: TaskId::root(),
                    effect: "print".into(),
                    args: vec![TraceArg::Value(Value::text("prompt"))],
                    result: Ok(Value::Unit),
                },
                TraceEntry {
                    channel: None,
                    task: TaskId::root(),
                    effect: "read_line".into(),
                    args: vec![],
                    result: Ok(Value::variant(0, vec![Value::text("answer")])),
                },
            ],
        },
    );
    let root = TaskId::root();
    host.effect(&root, "print", &[Value::text("prompt")])
        .unwrap();
    let result = host.effect(&root, "read_line", &[]);
    assert!(
        result.is_err(),
        "replay must detect the prompt flush failure: {result:?}"
    );
}

#[test]
fn read_line_boundary_cases_and_long_lines_replay_exactly() {
    let dir = Scratch::new("input-boundaries");
    let read = r#"match read_line() {
        Some(line) => print(text_of_int(text_length(line)))
        None => print("EOF")
    }"#;
    let path = dir.program(&format!("{read}\n{read}"));
    let trace = dir.0.join("run.trace");
    let cases = [
        (vec![], "EOF\nEOF\n"),
        (b"\r".to_vec(), "1\nEOF\n"),
        (b"\n\n".to_vec(), "0\n0\n"),
        (b"\r\n\r\n".to_vec(), "0\n0\n"),
        (b"x\r\r\n".to_vec(), "2\nEOF\n"),
        (
            [vec![b'x'; 1024 * 1024], b"\r\n".to_vec()].concat(),
            "1048576\nEOF\n",
        ),
    ];
    for (input, expected) in cases {
        let mut child = start(
            cli()
                .arg("run")
                .arg(&path)
                .arg("--record")
                .arg(&trace)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        );
        child.stdin.take().unwrap().write_all(&input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, expected.as_bytes());
        let parsed = read_trace(&fs::read_to_string(&trace).unwrap()).unwrap();
        assert_eq!(parsed.entries.len(), 4);
        let replay = run(cli().arg("run").arg(&path).arg("--replay").arg(&trace));
        assert!(replay.status.success(), "{replay:?}");
        assert_eq!(replay.stdout, output.stdout);
    }
}

#[test]
fn separators_preserve_paths_and_program_arguments() {
    let dir = Scratch::new("separators");
    let path = dir.program("print(text_join(program_args(), \"|\"))");
    let output = run(cli()
        .arg("run")
        .arg(&path)
        .args(["--", "--json", "--", "a"]));
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"--json|--|a\n");
    fs::write(
        dir.0.join("--bad.rift"),
        "module bad\nfunction f() -> I64 { return true }\n",
    )
    .unwrap();
    let output = run(cli()
        .current_dir(&dir.0)
        .args(["check", "--", "--bad.rift"]));
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let output = run(cli()
        .current_dir(&dir.0)
        .args(["fmt", "--check", "--", "--bad.rift"]));
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("--bad.rift"));
    for command in ["mcp", "daemon"] {
        let output = run(cli().current_dir(&dir.0).args([command, "--", "--missing"]));
        assert_eq!(output.status.code(), Some(2), "{command}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("--missing"));
    }
}

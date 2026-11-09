//! Files, environment, standard input and error, processes, and exit status.

mod common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use common::*;
use rift::host::{Host, LiveHost, ReplayHost, Trace};
use rift::vm::{self, Limits};

/// A new empty directory for one test.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rift-io-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn program(body: &str) -> String {
    format!(
        "module t\n\nfunction main() -> Unit\neffects {{ io, fs, env, process }}\n{{\n{body}\n}}\n"
    )
}

/// Runs `t.main` with `args` and returns its output and exit status, or the error.
fn run_with(src: &str, args: &[&str]) -> Result<(String, u8), String> {
    let ws = build(&[("t.rift", src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "the program has errors: {errors:#?}");
    let mut out = Vec::new();
    let mut host =
        LiveHost::new(&mut out, false).with_args(args.iter().map(|a| a.to_string()).collect());
    let main = ws.lookup("t", "main").unwrap();
    let r = vm::run(&ws, main, Vec::new(), &mut host, Limits::default());
    let status = host.exit_status();
    drop(host);
    let text = String::from_utf8(out).unwrap();
    r.map(|_| (text, status)).map_err(|t| t.message)
}

fn run(body: &str) -> String {
    run_with(&program(body), &[]).unwrap().0
}

fn quoted(p: &Path) -> String {
    format!("\"{}\"", p.display())
}

#[test]
fn files_and_directories() {
    let dir = scratch("files");
    let sub = dir.join("a/b");
    let file = sub.join("notes.txt");
    let body = format!(
        r#"  match dir_create({sub}) {{
    Ok(_) => print("created")
    Err(m) => print(m)
  }}
  if !file_exists({file}) {{
    print("absent")
  }}
  const _ = file_write({file}, "one\n")
  const _ = file_append({file}, "twö\n")
  match file_read({file}) {{
    Ok(t) => print(text_trim(t))
    Err(m) => print(m)
  }}
  const _ = file_write({sub_z}, "")
  match dir_list({sub}) {{
    Ok(names) => print(text_join(names, ","))
    Err(m) => print(m)
  }}
  match file_remove({file}) {{
    Ok(_) => print("removed")
    Err(m) => print(m)
  }}
  if !file_exists({file}) && file_exists({sub}) {{
    print("gone")
  }}"#,
        sub = quoted(&sub),
        file = quoted(&file),
        sub_z = quoted(&sub.join("z.txt")),
    );
    assert_eq!(
        run(&body),
        "created\nabsent\none\ntwö\nnotes.txt,z.txt\nremoved\ngone\n"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn file_failures_are_results_not_traps() {
    let dir = scratch("failures");
    std::fs::write(dir.join("bin"), [0xff, 0xfe]).unwrap();
    let missing = dir.join("missing.txt");
    let body = format!(
        r#"  match file_read({missing}) {{
    Ok(_) => print("read")
    Err(m) => print(m)
  }}
  match file_read({bin}) {{
    Ok(_) => print("read")
    Err(m) => print(m)
  }}
  match file_remove({missing}) {{
    Ok(_) => print("removed")
    Err(m) => print(m)
  }}
  match dir_list({missing}) {{
    Ok(_) => print("listed")
    Err(m) => print(m)
  }}"#,
        missing = quoted(&missing),
        bin = quoted(&dir.join("bin")),
    );
    let m = missing.display();
    let b = dir.join("bin");
    assert_eq!(
        run(&body),
        format!(
            "cannot read `{m}`: No such file or directory\ncannot read `{}`: the file is not UTF-8 text\ncannot remove `{m}`: No such file or directory\ncannot list `{m}`: No such file or directory\n",
            b.display()
        )
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn processes() {
    let body = r#"  match process_run("sh", ["-c", "echo out; echo err >&2; exit 4"]) {
    Ok(o) => print(text_of_int(o.status) + "|" + o.stdout + "|" + o.stderr)
    Err(m) => print(m)
  }
  match process_run("sh", ["-c", "kill -9 $$"]) {
    Ok(o) => print(text_of_int(o.status))
    Err(m) => print(m)
  }
  match process_run("rift-no-such-program", []) {
    Ok(_) => print("ran")
    Err(m) => print(m)
  }"#;
    assert_eq!(
        run(body),
        "4|out\n|err\n\n137\ncannot run `rift-no-such-program`: No such file or directory\n"
    );
}

#[test]
fn arguments_environment_and_exit_status() {
    let body = r#"  print(text_join(program_args(), "|"))
  match env_get("PATH") {
    Some(_) => print("path")
    None => print("no path")
  }
  match env_get("RIFT_TEST_SURELY_UNSET") {
    Some(_) => print("set")
    None => print("unset")
  }
  set_exit_status(7)"#;
    let (out, status) = run_with(&program(body), &["a", "b c"]).unwrap();
    assert_eq!(out, "a|b c\npath\nunset\n");
    assert_eq!(status, 7);
    let err = run_with(&program("  set_exit_status(256)"), &[]).unwrap_err();
    assert_eq!(
        err,
        "`set_exit_status` needs a status from 0 to 255, but got 256"
    );
}

#[test]
fn effects_must_be_declared() {
    let ws = build(&[(
        "t.rift",
        "module t\n\nfunction f() -> Unit\neffects { io }\n{\n  const _ = file_exists(\"x\")\n  const _ = process_run(\"ls\", [])\n}\n",
    )]);
    let codes: Vec<_> = diags_of(&ws).iter().map(|d| d.code).collect();
    assert_eq!(codes, ["EFF001", "EFF001"]);
}

#[test]
fn cli_passes_arguments_stdin_stderr_and_status_and_replays_them() {
    let dir = scratch("cli");
    let src = dir.join("main.rift");
    std::fs::write(
        &src,
        program(
            r#"  var lines: List<Text> = []
  var done = false
  while !done {
    match read_line() {
      Some(line) => {
        lines = list_push<Text>(lines, line)
      }
      None => {
        done = true
      }
    }
  }
  print(text_join(lines, "+"))
  eprint("warn")
  print(text_join(program_args(), ","))
  set_exit_status(5)"#,
        ),
    )
    .unwrap();
    let trace = dir.join("run.trace");
    let mut child = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["run"])
        .arg(&src)
        .arg("--record")
        .arg(&trace)
        .args(["--", "x", "--y"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"one\r\ntwo\nthree")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "one+two+three\nx,--y\n"
    );
    assert_eq!(String::from_utf8_lossy(&out.stderr), "warn\n");
    assert_eq!(out.status.code(), Some(5));

    // Replay reads nothing from standard input and ends the same way.
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["run"])
        .arg(&src)
        .arg("--replay")
        .arg(&trace)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "one+two+three\nx,--y\n"
    );
    assert_eq!(String::from_utf8_lossy(&out.stderr), "warn\n");
    assert_eq!(out.status.code(), Some(5));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn cli_refuses_to_replay_a_trace_for_another_entry() {
    let dir = scratch("entry");
    let src = dir.join("main.rift");
    std::fs::write(
        &src,
        "module app\n\nfunction main() -> Unit\neffects { io }\n{\n  print(\"one\")\n}\n\nfunction other() -> Unit\neffects { io }\n{\n  print(\"two\")\n}\n",
    )
    .unwrap();
    let trace = dir.join("run.trace");
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["run"])
        .arg(&src)
        .arg("--record")
        .arg(&trace)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["run"])
        .arg(&src)
        .arg("--replay")
        .arg(&trace)
        .args(["--entry", "app.other"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("app.main") && stderr.contains("app.other"),
        "{stderr}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn replay_returns_recorded_file_results_without_touching_files() {
    let dir = scratch("replay");
    let file = dir.join("data.txt");
    std::fs::write(&file, "recorded").unwrap();
    let src = program(&format!(
        r#"  match file_read({f}) {{
    Ok(t) => print(t)
    Err(m) => print(m)
  }}"#,
        f = quoted(&file)
    ));
    let ws = build(&[("t.rift", &src)]);
    let main = ws.lookup("t", "main").unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    vm::run(&ws, main, Vec::new(), &mut host, Limits::default()).unwrap();
    let entries = host.recorded.take().unwrap();
    drop(host);
    std::fs::remove_file(&file).unwrap();
    let trace = Trace {
        entry: "t.main".into(),
        program: ws.program_hash(),
        entries,
    };
    let mut replayed = Vec::new();
    let mut host = ReplayHost::new(&mut replayed, trace);
    vm::run(&ws, main, Vec::new(), &mut host, Limits::default()).unwrap();
    drop(host);
    assert_eq!(String::from_utf8(replayed).unwrap(), "recorded\n");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn processes_can_run_in_a_directory() {
    let dir = scratch("run-in");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/marker.txt"), "here").unwrap();
    let body = format!(
        r#"  match process_run_in({sub}, "cat", ["marker.txt"]) {{
    Ok(o) => print(o.stdout)
    Err(m) => print(m)
  }}
  match process_run_in({missing}, "cat", []) {{
    Ok(_) => print("ran")
    Err(m) => print(m)
  }}"#,
        sub = quoted(&dir.join("sub")),
        missing = quoted(&dir.join("missing")),
    );
    assert_eq!(
        run(&body),
        format!(
            "here\ncannot run `cat` in `{}`: no such directory\n",
            dir.join("missing").display()
        )
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

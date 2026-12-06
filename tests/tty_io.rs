mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use rift::host::{LiveHost, ReplayHost, Trace};
use rift::vm;

fn run_with_input(source: &str, input: &str, record: bool) -> (String, Option<Trace>) {
    let ws = common::build(&[("main.rift", source)]);
    let entry = ws.lookup("main", "main").unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, record).with_input(input.to_string());
    let res = vm::run(&ws, entry, Vec::new(), &mut host, vm::Limits::default());
    assert!(res.is_ok(), "run failed: {:?}", res.err());
    let trace = host.recorded.map(|entries| Trace {
        entry: "main.main".into(),
        program: String::new(),
        entries,
        returned: Some(rift::host::Returned::Ok),
        waiting: false,
        stopped: None,
    });
    (String::from_utf8(out).unwrap(), trace)
}

#[test]
fn tty_builtins_work_in_memory_and_replay_identically() {
    let src = r#"
module main

function main() -> Unit
effects { io }
{
  print_raw("A")
  print_raw("B")
  const sz = term_size()
  match sz {
    Some(s) => {
      if s.cols <= 0 || s.rows <= 0 {
        print_raw("!badsize")
      }
    }
    None => {
    }
  }
  match term_raw_enter() {
    Ok(_) => print_raw("!unexpected_raw")
    Err(_) => print_raw(":non_tty")
  }
  match term_raw_exit() {
    Ok(_) => print_raw(":exit_ok")
    Err(e) => print_raw(":exit_err=" + e)
  }
  match read_stdin_within(2, 50) {
    Ok(b) => print_raw(":" + text_of_int(bytes_length(b)))
    Err(e) => print_raw(":err=" + e)
  }
  match read_stdin_within(4, 50) {
    Ok(b) => print_raw(":" + text_of_int(bytes_length(b)))
    Err(e) => print_raw(":err=" + e)
  }
  match read_stdin_within(4, 50) {
    Ok(b) => print_raw(":" + text_of_int(bytes_length(b)))
    Err(e) => print_raw(":err=" + e)
  }
}
"#;
    let (live_out, trace) = run_with_input(src, "hello", true);
    assert_eq!(live_out, "AB:non_tty:exit_ok:2:3:0");

    // Replay the exact recorded trace through ReplayHost and verify identical raw output.
    let ws = common::build(&[("main.rift", src)]);
    let entry = ws.lookup("main", "main").unwrap();
    let mut replay_out = Vec::new();
    let mut replay = ReplayHost::new(&mut replay_out, trace.unwrap());
    let res = vm::run(&ws, entry, Vec::new(), &mut replay, vm::Limits::default());
    assert!(res.is_ok(), "replay failed: {:?}", res.err());
    assert_eq!(String::from_utf8(replay_out).unwrap(), live_out);
}

#[test]
fn read_stdin_within_stops_on_non_positive_max() {
    let src = r#"
module main

function main() -> Unit
effects { io }
{
  const _ = read_stdin_within(0, 10)
}
"#;
    let ws = common::build(&[("main.rift", src)]);
    let entry = ws.lookup("main", "main").unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false).with_input("abc".to_string());
    let err = vm::run(&ws, entry, Vec::new(), &mut host, vm::Limits::default()).unwrap_err();
    assert!(
        err.message
            .contains("`read_stdin_within` needs a `max` of at least 1, but got 0"),
        "unexpected error: {}",
        err.message
    );
}

#[test]
fn read_stdin_within_times_out_reads_bytes_and_detects_eof_on_pipe() {
    let dir = common::TestDir::new("tty_pipe");
    let prog = dir.join("main.rift");
    std::fs::write(
        &prog,
        r#"
module main

function main() -> Unit
effects { io }
{
  print_raw("READY\n")
  // 1. Open pipe with no data yet -> times out.
  match read_stdin_within(16, 40) {
    Ok(_) => print_raw("T0=ok\n")
    Err(e) => print_raw("T0=" + e + "\n")
  }
  // 2. Wait for writer to send "hi" -> reads bytes.
  match read_stdin_within(16, 5000) {
    Ok(b) => print_raw("T1=" + text_of_int(bytes_length(b)) + "\n")
    Err(e) => print_raw("T1=err:" + e + "\n")
  }
  // 3. Pipe closes -> Ok(b"") (length 0).
  match read_stdin_within(16, 5000) {
    Ok(b) => print_raw("T2=" + text_of_int(bytes_length(b)) + ";")
    Err(e) => print_raw("T2=err:" + e + ";")
  }
  // 4. Piped stdout/stdin are not a terminal.
  match term_size() {
    Some(_) => print_raw("SZ=some;")
    None => print_raw("SZ=none;")
  }
  match term_raw_enter() {
    Ok(_) => print_raw("RAW=ok;")
    Err(_) => print_raw("RAW=err;")
  }
  match term_raw_exit() {
    Ok(_) => print_raw("EXIT=ok")
    Err(_) => print_raw("EXIT=err")
  }
}
"#,
    )
    .unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["run", prog.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line, "READY\n");

    // Wait for T0 to time out cleanly before writing "hi".
    line.clear();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line, "T0=timed out\n");

    stdin.write_all(b"hi").unwrap();
    stdin.flush().unwrap();

    line.clear();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line, "T1=2\n");

    // Close stdin so T2 observes EOF cleanly.
    drop(stdin);

    let mut rest = String::new();
    std::io::Read::read_to_string(&mut reader, &mut rest).unwrap();
    let status = child.wait().unwrap();
    assert!(status.success());
    assert_eq!(rest, "T2=0;SZ=none;RAW=err;EXIT=ok");
}

#[test]
fn aot_c_compiles_and_runs_tty_builtins() {
    let dir = common::TestDir::new("tty_aot_c");
    let prog = dir.join("main.rift");
    let bin = dir.join(if cfg!(windows) {
        "tty_bin.exe"
    } else {
        "tty_bin"
    });
    std::fs::write(
        &prog,
        r#"
module main

function main() -> Unit
effects { io }
{
  print_raw("RAW:")
  match term_size() {
    Some(_) => print_raw("sz=some:")
    None => print_raw("sz=none:")
  }
  match term_raw_enter() {
    Ok(_) => print_raw("raw=ok:")
    Err(_) => print_raw("raw=err:")
  }
  match term_raw_exit() {
    Ok(_) => print_raw("exit=ok:")
    Err(_) => print_raw("exit=err:")
  }
  match read_stdin_within(8, 200) {
    Ok(b) => print_raw("n=" + text_of_int(bytes_length(b)))
    Err(e) => print_raw("err=" + e)
  }
}
"#,
    )
    .unwrap();

    let build = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args([
            "build",
            "--aot-c",
            prog.to_str().unwrap(),
            "-o",
            bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "aot-c build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let mut child = Command::new(&bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(b"xyz").unwrap();
    }
    let out = child.wait_with_output().unwrap();

    assert!(
        out.status.success(),
        "aot-c bin failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "RAW:sz=none:raw=err:exit=ok:n=3"
    );
}

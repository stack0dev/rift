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

    let line = common::bounded("tty pipe READY line", || {
        let mut s = String::new();
        reader.read_line(&mut s).unwrap();
        s
    });
    assert_eq!(line, "READY\n");

    // Wait for T0 to time out cleanly before writing "hi".
    let line = common::bounded("tty pipe T0 timeout line", || {
        let mut s = String::new();
        reader.read_line(&mut s).unwrap();
        s
    });
    assert_eq!(line, "T0=timed out\n");

    stdin.write_all(b"hi").unwrap();
    stdin.flush().unwrap();

    let line = common::bounded("tty pipe T1 read line", || {
        let mut s = String::new();
        reader.read_line(&mut s).unwrap();
        s
    });
    assert_eq!(line, "T1=2\n");

    // Close stdin so T2 observes EOF cleanly.
    drop(stdin);

    let rest = common::bounded("tty pipe remaining stdout", || {
        let mut s = String::new();
        std::io::Read::read_to_string(&mut reader, &mut s).unwrap();
        s
    });
    let status = common::bounded("tty pipe child wait", || child.wait().unwrap());
    assert!(status.success());
    assert_eq!(rest, "T2=0;SZ=none;RAW=err;EXIT=ok");
}

#[test]
fn mixed_read_line_and_read_stdin_within_share_stdin_buffer() {
    let dir = common::TestDir::new("tty_mixed_stdin");
    let prog = dir.join("main.rift");
    let bin = dir.join(if cfg!(windows) {
        "mixed_bin.exe"
    } else {
        "mixed_bin"
    });
    std::fs::write(
        &prog,
        r#"
module main

function main() -> Unit
effects { io }
{
  match read_line() {
    Some(l) => print_raw("L=" + l + ";")
    None => print_raw("L=none;")
  }
  match read_stdin_within(16, 1000) {
    Ok(b) => print_raw("B=" + text_of_int(bytes_length(b)) + ";")
    Err(e) => print_raw("B=err:" + e + ";")
  }
}
"#,
    )
    .unwrap();

    // 1. Live VM over a real pipe where both the line and trailing raw bytes arrive in one write.
    let mut vm_child = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["run", prog.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = vm_child.stdin.take().unwrap();
        stdin.write_all(b"first\nraw").unwrap();
    }
    let vm_out = common::bounded("tty mixed stdin vm wait", || {
        vm_child.wait_with_output().unwrap()
    });
    assert!(
        vm_out.status.success(),
        "vm failed: {}",
        String::from_utf8_lossy(&vm_out.stderr)
    );
    assert_eq!(String::from_utf8(vm_out.stdout).unwrap(), "L=first;B=3;");

    // 2. C AOT binary over a real pipe.
    let build = common::bounded("tty mixed stdin aot-c build", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "build",
                "--aot-c",
                prog.to_str().unwrap(),
                "-o",
                bin.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        build.status.success(),
        "aot-c build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let mut c_child = Command::new(&bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = c_child.stdin.take().unwrap();
        stdin.write_all(b"first\nraw").unwrap();
    }
    let c_out = common::bounded("tty mixed stdin aot-c run", || {
        c_child.wait_with_output().unwrap()
    });
    assert!(
        c_out.status.success(),
        "aot-c failed: {}",
        String::from_utf8_lossy(&c_out.stderr)
    );
    assert_eq!(String::from_utf8(c_out.stdout).unwrap(), "L=first;B=3;");
}

#[cfg(unix)]
#[test]
fn aot_c_cancel_unblocks_read_stdin_within_on_idle_pipe() {
    let dir = common::TestDir::new("tty_aot_c_cancel");
    let prog = dir.join("main.rift");
    let bin = dir.join("cancel_stdin_bin");
    std::fs::write(
        &prog,
        r#"
module main

function waiter(ready: Channel<I64>) -> I64
effects { io }
{
  send<I64>(ready, 1)
  match read_stdin_within(16, 60000) {
    Ok(b) => return bytes_length(b)
    Err(_) => return -1
  }
}

function main() -> Unit
effects { io, clock }
{
  const ready = channel<I64>(1)
  const t = spawn waiter(ready)
  const _ = receive<I64>(ready)
  sleep_ms(30)
  match cancel<I64>(t) {
    None => print_raw("CANCELLED")
    Some(_) => print_raw("UNEXPECTED")
  }
}
"#,
    )
    .unwrap();

    let build = common::bounded("tty aot-c cancel build", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "build",
                "--aot-c",
                prog.to_str().unwrap(),
                "-o",
                bin.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        build.status.success(),
        "aot-c build failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    let start = std::time::Instant::now();
    let mut child = Command::new(&bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Keep stdin open and idle so the spawned task must wake via cancellation, not EOF or timeout.
    let _keep_open = child.stdin.take().unwrap();
    let out = common::bounded("tty aot-c cancel run", || child.wait_with_output().unwrap());
    let elapsed = start.elapsed();
    assert!(
        out.status.success(),
        "aot-c cancel failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "CANCELLED");
    // Half the time the read may wait. The first start of a new program can take
    // ten seconds on a busy Mac, which checks each new executable.
    assert!(
        elapsed < std::time::Duration::from_secs(30),
        "cancel took too long: {elapsed:?}"
    );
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

    let build = common::bounded("tty aot-c build", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "build",
                "--aot-c",
                prog.to_str().unwrap(),
                "-o",
                bin.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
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
    let out = common::bounded("tty aot-c run", || child.wait_with_output().unwrap());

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

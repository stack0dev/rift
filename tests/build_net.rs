//! Compare live POSIX operations in standalone programs with the Rift runtime.
#![cfg(unix)]

mod common;

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn output(command: &mut Command) -> Vec<u8> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(60) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("command timed out: {command:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

fn parity(label: &str, source: &str, expected: &str) {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("net-{label}-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let src = dir.join("app.rift");
    let bin = dir.join("app");
    let rift = env!("CARGO_BIN_EXE_rift");
    std::fs::write(&src, source).unwrap();
    output(
        Command::new(rift)
            .args(["build", "--aot-c"])
            .arg(&src)
            .arg("-o")
            .arg(&bin),
    );
    let oracle = dir.join("oracle");
    std::fs::create_dir(&oracle).unwrap();
    let reference = output(Command::new(rift).current_dir(&oracle).arg("run").arg(&src));
    assert_eq!(reference, expected.as_bytes());
    std::fs::remove_file(src).unwrap();
    assert_eq!(output(Command::new(bin).current_dir(&dir)), reference);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn spawn_shares_values_and_collects_each_result() {
    parity(
        "fanout",
        r#"module app

function worker(xs: List<Text>, n: I64) -> Text {
  const ys = list_set<Text>(xs, 0, xs[0] + text_of_int(n))
  return ys[0]
}

function main() -> Unit
effects { io }
{
  const xs = text_split("word value", " ")
  var tasks: List<Task<Text>> = []
  var i = 0
  while i < 32 {
    const t = spawn worker(xs, i)
    tasks = list_push<Task<Text>>(tasks, t)
    i = i + 1
  }
  i = 0
  for t in tasks {
    const s = wait<Text>(t)
    if s != xs[0] + text_of_int(i) || wait<Text>(t) != s {
      print("wrong result")
    }
    i = i + 1
  }
  print(xs[0] + text_of_int(i))
}
"#,
        "word32\n",
    );
}

#[test]
fn channels_select_and_timers() {
    parity(
        "channels",
        r#"module app

function sender(c: Channel<I64>) -> Unit
effects { clock }
{
  sleep_ms(2)
  select {
    send<I64>(c, 42) => {}
  }
  close<I64>(c)
}

function main() -> Unit
effects { io, clock }
{
  const b = channel<I64>(1)
  send<I64>(b, 7)
  select {
    send<I64>(b, 8) => { print("unexpected send") }
    otherwise => { print("full") }
  }
  close<I64>(b)
  match receive<I64>(b) {
    Some(v) => print(text_of_int(v))
    None => print("lost")
  }
  const c = channel<I64>(0)
  select {
    receive<I64>(c) as _ => { print("unexpected receive") }
    after 3 => { print("timer") }
  }
  const t = spawn sender(c)
  select {
    receive<I64>(c) as got => {
      match got {
        Some(v) => print(text_of_int(v))
        None => print("lost")
      }
    }
    after 5000 => { print("late") }
  }
  wait<Unit>(t)
  match receive<I64>(c) {
    Some(_) => print("unexpected value")
    None => print("closed")
  }
}
"#,
        "full\n7\ntimer\n42\nclosed\n",
    );
}

#[test]
fn producer_and_consumer_keep_fifo_order_at_both_capacities() {
    parity(
        "fifo",
        r#"module app

function produce(c: Channel<Text>) -> Unit {
  var i = 0
  while i < 1000 {
    send<Text>(c, text_of_int(i))
    i = i + 1
  }
  close<Text>(c)
}

function check_fifo(capacity: I64) -> Result<Unit, Text>
effects { clock }
{
  const c = channel<Text>(capacity)
  const t = spawn produce(c)
  var count = 0
  var done = false
  while !done {
    match receive<Text>(c) {
      Some(text) => {
        if text != text_of_int(count) { return Err("wrong order") }
        count = count + 1
      }
      None => done = true
    }
  }
  wait<Unit>(t)
  if count != 1000 { return Err("lost message") }
  const empty = channel<Text>(capacity)
  match receive_within<Text>(empty, 0) {
    Ok(_) => return Err("unexpected receive")
    Err(e) => {
      if e != timed_out() { return Err(e) }
    }
  }
  return Ok(())
}

function main() -> Result<Unit, Text>
effects { io, clock }
{
  const _ = check_fifo(1)?
  const _ = check_fifo(0)?
  print("received all messages")
  return Ok(())
}
"#,
        "received all messages\n",
    );
}

const STREAM: &str = r#"module app

function read_all(c: Conn) -> Result<Bytes, Text>
effects { net, clock }
{
  var data = bytes_empty()
  while true {
    const part = net_read_within(c, 2, 5000)?
    if bytes_length(part) == 0 { return Ok(data) }
    data = bytes_concat(data, part)
  }
  return Ok(data)
}

function echo(l: Listener) -> Result<Unit, Text>
effects { net, clock }
{
  const c = net_accept(l)?
  const data = read_all(c)?
  const _ = net_write_within(c, data, 5000)?
  net_close(c)
  return Ok(())
}

function main() -> Result<Unit, Text>
effects { net, fs, io, clock }
{
  const l = LISTEN?
  match net_accept_within(l, 5) {
    Ok(_) => return Err("unexpected connection")
    Err(e) => print(e)
  }
  const t = spawn echo(l)
  const address = net_listener_address(l)
  const c = CONNECT?
  if net_peer_address(c) != address { return Err("wrong peer") }
  const _ = net_write(c, bytes_of_text("hello"))?
  net_close_write(c)
  match net_write(c, bytes_of_text("x")) {
    Ok(_) => return Err("unexpected write")
    Err(e) => print(e)
  }
  print(text_of_bytes_lossy(read_all(c)?))
  net_close(c)
  net_close_listener(l)
  return wait<Result<Unit, Text>>(t)
}
"#;

#[test]
fn tcp_stream_and_half_close() {
    let program = STREAM
        .replace("LISTEN", "net_listen(\"127.0.0.1:0\")")
        .replace("CONNECT", "net_connect_within(address, 5000)");
    parity(
        "tcp",
        &program,
        "timed out\nthe connection is closed for writing\nhello\n",
    );
}

#[test]
fn unix_stream_and_half_close() {
    let program = STREAM
        .replace("LISTEN", "unix_listen(\"echo.sock\")")
        .replace("CONNECT", "unix_connect(address)");
    parity(
        "unix",
        &program,
        "timed out\nthe connection is closed for writing\nhello\n",
    );
}

#[test]
fn close_wakes_a_pending_read() {
    parity(
        "close",
        r#"module app

function reader(c: Conn, ready: Channel<I64>) -> Result<Bytes, Text>
effects { net }
{
  send<I64>(ready, 1)
  return net_read(c, 1)
}

function main() -> Result<Unit, Text>
effects { net, clock, io }
{
  const l = net_listen("127.0.0.1:0")?
  const client = net_connect(net_listener_address(l))?
  const server = net_accept_within(l, 5000)?
  const ready = channel<I64>(0)
  const t = spawn reader(server, ready)
  const _ = receive<I64>(ready)
  sleep_ms(5)
  net_close(server)
  net_close(server)
  match wait<Result<Bytes, Text>>(t) {
    Ok(_) => return Err("unexpected data")
    Err(e) => print(e)
  }
  net_close(client)
  net_close_listener(l)
  return Ok(())
}
"#,
        "the connection is closed\n",
    );
}

#[test]
fn udp_datagrams_and_close() {
    parity(
        "udp",
        r#"module app

function main() -> Result<Unit, Text>
effects { net, io, clock }
{
  const a = udp_bind("127.0.0.1:0")?
  const b = udp_bind("127.0.0.1:0")?
  const _ = udp_send(a, udp_address(b), bytes_of_text("hello"))?
  const packet = udp_recv(b, 3)?
  if packet.from != udp_address(a) { return Err("wrong sender") }
  const _ = udp_send(b, packet.from, packet.data)?
  const reply = udp_recv_within(a, 64, 5000)?
  print(text_of_bytes_lossy(reply.data))
  match udp_recv_within(a, 1, 0) {
    Ok(_) => return Err("unexpected packet")
    Err(e) => print(e)
  }
  udp_close(a)
  match udp_recv(a, 1) {
    Ok(_) => return Err("unexpected packet")
    Err(e) => print(e)
  }
  udp_close(b)
  return Ok(())
}
"#,
        "hel\ntimed out\nthe UDP socket is closed\n",
    );
}

fn compile(src: &Path, exe: &Path) {
    output(
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["build", "--aot-c"])
            .arg(src)
            .arg("-o")
            .arg(exe),
    );
}

/// Runs a program compiled and in the interpreter, and gives the exit status, the lines of
/// the output, sorted, and the first line of the error of each.
fn both(label: &str, source: &str) -> [(Option<i32>, Vec<String>, String); 2] {
    let dir = common::TestDir::new(label);
    let src = dir.join("app.rift");
    let exe = dir.join("app");
    fs::write(&src, source).unwrap();
    compile(&src, &exe);
    let mut interpreted = Command::new(env!("CARGO_BIN_EXE_rift"));
    interpreted.arg("run").arg(&src);
    [Command::new(&exe), interpreted].map(|mut command| {
        let out = common::bounded(label, || command.output().unwrap());
        let mut lines: Vec<String> = String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        lines.sort();
        let error = String::from_utf8(out.stderr).unwrap();
        let first = error.lines().next().unwrap_or_default();
        let first = first.strip_prefix("rift: ").unwrap_or(first).to_string();
        (out.status.code(), lines, first)
    })
}

fn both_agree(label: &str, source: &str, code: i32, lines: &[&str], error: &str) {
    for (status, printed, message) in both(label, source) {
        assert_eq!(status, Some(code), "{printed:?} {message}");
        assert_eq!(printed, lines);
        assert_eq!(message, error);
    }
}

#[test]
fn tasks_that_nobody_waits_for_run_to_their_end() {
    let source = r#"module app

function say(n: I64) -> Unit
effects { io, clock }
{
  if n % 2 == 0 { sleep_ms(20) }
  print(text_of_int(n))
  if n > 3 { const t = spawn say(n - 4) }
}

function main() -> Unit
effects { io, clock }
{
  for i in list_range(4, 8) { const t = spawn say(i) }
}
"#;
    both_agree(
        "unwaited",
        source,
        0,
        &["0", "1", "2", "3", "4", "5", "6", "7"],
        "",
    );
}

#[test]
fn an_error_of_a_task_stops_only_the_tasks_that_wait_for_it() {
    let fragment = r#"
function divide(n: I64) -> I64 { return 10 / n }

function twice(n: I64) -> I64 {
  const t = spawn divide(n)
  return wait<I64>(t) * 2
}

function say(text: Text) -> Unit
effects { io, clock }
{
  sleep_ms(30)
  print(text)
}
"#;
    let ignored = format!(
        r#"module app
{fragment}
function main() -> Unit
effects {{ io, clock }}
{{
  const a = spawn say("kept")
  const b = spawn twice(0)
  sleep_ms(10)
  print(text_of_int(wait<I64>(spawn twice(5))))
}}
"#
    );
    both_agree("ignored-error", &ignored, 0, &["4", "kept"], "");
    let waited = format!(
        r#"module app
{fragment}
function shout(text: Text) -> Unit
effects {{ io }}
{{
  print(text)
}}

function main() -> Unit
effects {{ io }}
{{
  const a = spawn shout("kept")
  print(text_of_int(wait<I64>(spawn twice(0))))
}}
"#
    );
    both_agree(
        "waited-error",
        &waited,
        1,
        &["kept"],
        "run-time error: division by zero",
    );
}

#[test]
fn a_program_whose_tasks_all_wait_says_so() {
    let source = r#"module app

function take(c: Channel<I64>) -> Unit
effects { io }
{
  match receive<I64>(c) { Some(n) => print(text_of_int(n)) None => print("closed") }
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  const a = spawn take(c)
  const b = spawn take(c)
  send<I64>(c, 7)
  END
}
"#;
    for (label, end) in [
        ("stuck-after-main", "print(\"main\")"),
        (
            "stuck-main",
            "wait<Unit>(a)\n  wait<Unit>(b)\n  print(\"not reached\")",
        ),
    ] {
        let mut lines = vec!["7"];
        if label == "stuck-after-main" {
            lines.push("main");
        }
        let error = "run-time error: every task is waiting";
        both_agree(label, &source.replace("END", end), 1, &lines, error);
    }
}

#[test]
fn a_task_that_waits_on_the_network_when_main_ends_stops_the_program() {
    let source = r#"module app

function accept(l: Listener) -> Unit
effects { net, io }
{
  match net_accept(l) { Ok(_) => print("connected") Err(e) => print(e) }
}

function main() -> Unit
effects { net, io }
{
  match net_listen("127.0.0.1:0") { Ok(l) => { const t = spawn accept(l) } Err(e) => print(e) }
  print("main")
}
"#;
    let error = "run-time error: the entry returned while tasks waited on the network";
    both_agree("stranded", source, 1, &["main"], error);
}

#[test]
fn trees_chains_and_pools_of_tasks_give_the_results_of_the_interpreter() {
    let source = r#"module app

function sum(seed: I64, depth: I64) -> I64 {
  if depth == 0 { return seed % 1000 }
  const left = spawn sum(seed * 2, depth - 1)
  const right = spawn sum(seed * 2 + 1, depth - 1)
  return (wait<I64>(right) + wait<I64>(left)) % 1000000007
}

/// A chain of waits deeper than the stack of a thread has room for.
function chain(n: I64) -> I64 {
  if n == 0 { return 0 }
  const t = spawn chain(n - 1)
  return wait<I64>(t) + 1
}

function worker(jobs: Channel<I64>, results: Channel<I64>) -> Unit {
  var going = true
  while going {
    match receive<I64>(jobs) {
      Some(n) => { send<I64>(results, n * n) }
      None => { going = false }
    }
  }
}

function pool(size: I64, count: I64) -> I64 {
  const jobs = channel<I64>(3)
  const results = channel<I64>(0)
  var workers: List<Task<Unit>> = []
  for i in list_range(0, size) { workers = list_push<Task<Unit>>(workers, spawn worker(jobs, results)) }
  var sent = 0
  var got = 0
  var total = 0
  while got < count {
    if sent < count {
      select {
        send<I64>(jobs, sent) => { sent = sent + 1 }
        receive<I64>(results) as r => { match r { Some(v) => { total = total + v got = got + 1 } None => {} } }
      }
    } else {
      match receive<I64>(results) { Some(v) => { total = total + v got = got + 1 } None => {} }
    }
  }
  close<I64>(jobs)
  for w in workers { wait<Unit>(w) }
  return total
}

function main() -> Unit
effects { io }
{
  print("tree " + text_of_int(sum(1, 12)))
  print("chain " + text_of_int(chain(20000)))
  print("pool " + text_of_int(pool(8, 3000)))
}
"#;
    let [compiled, interpreted] = both("small-tasks", source);
    assert_eq!(compiled, interpreted);
    assert_eq!(compiled.0, Some(0), "{compiled:?}");
}

/// How many threads a process has.
fn threads(pid: u32) -> usize {
    if cfg!(target_os = "linux") {
        return fs::read_dir(format!("/proc/{pid}/task")).unwrap().count();
    }
    let listing = output(Command::new("ps").args(["-M", "-p", &pid.to_string()]));
    String::from_utf8(listing).unwrap().lines().count() - 1
}

/// Runs a program that makes 8,190 tasks with `before` (a command and its arguments) in
/// front of it and `RIFT_TASKS` set to `tasks`, and counts the threads it has after them.
/// A thread without work stays for a second.
fn threads_of_small_tasks(label: &str, before: &[&str], tasks: &str) -> usize {
    let source = r#"module app

function sum(seed: I64, depth: I64) -> I64 {
  if depth == 0 { return seed % 1000 }
  const left = spawn sum(seed * 2, depth - 1)
  const right = spawn sum(seed * 2 + 1, depth - 1)
  return wait<I64>(right) + wait<I64>(left)
}

function main() -> Unit
effects { io }
{
  print(text_of_int(sum(1, 12)))
  match read_line() { Some(_) => {} None => {} }
}
"#;
    let dir = common::TestDir::new(label);
    let src = dir.join("app.rift");
    let exe = dir.join("app");
    fs::write(&src, source).unwrap();
    compile(&src, &exe);
    let mut command = match before {
        [] => Command::new(&exe),
        [first, rest @ ..] => {
            let mut command = Command::new(first);
            command.args(rest).arg(&exe);
            command
        }
    };
    let mut child = command
        .env("RIFT_TASKS", tasks)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    common::bounded("the sum", || out.read_line(&mut line).unwrap());
    let count = threads(child.id());
    drop(child.stdin.take());
    assert!(common::bounded("the end", || child.wait().unwrap()).success());
    count
}

#[test]
fn thousands_of_small_tasks_start_few_threads() {
    let count = threads_of_small_tasks("few-threads", &[], "");
    assert!(count < 400, "{count} threads");
}

#[test]
fn rift_tasks_limits_the_threads_of_a_compiled_program() {
    let one = threads_of_small_tasks("rift-tasks-1", &[], "1");
    assert!(one <= 3, "{one} threads");
    let two = threads_of_small_tasks("rift-tasks-2", &[], "2");
    assert!(two <= 4, "{two} threads");
}

/// A thread that computes for long is not one that a call blocks, so none is added for it.
#[test]
fn rift_tasks_limits_the_threads_of_long_computations() {
    let source = r#"module app

function burn(seed: I64) -> I64 {
  var x = seed
  for i in list_range(0, 60000000) { x = (x * 48271 + i) % 2147483647 }
  return x
}

function main() -> Unit
effects { io }
{
  var tasks: List<Task<I64>> = []
  for i in list_range(1, 9) { tasks = list_push<Task<I64>>(tasks, spawn burn(i)) }
  var total = 0
  for t in tasks { total = total + wait<I64>(t) }
  print(text_of_int(total))
}
"#;
    let dir = common::TestDir::new("long-tasks");
    let src = dir.join("app.rift");
    let exe = dir.join("app");
    fs::write(&src, source).unwrap();
    compile(&src, &exe);
    let mut child = Command::new(&exe)
        .env("RIFT_TASKS", "2")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut most = 0;
    common::bounded("the end", || {
        while child.try_wait().unwrap().is_none() {
            most = most.max(threads(child.id()));
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    });
    // Two threads for the tasks, the first one, and the one that watches.
    assert!((1..=4).contains(&most), "{most} threads");
}

/// Calls that block take no place of the tasks that compute, also under a limit.
#[test]
fn a_blocked_call_does_not_stop_the_other_tasks_under_rift_tasks() {
    let source = r#"module app

extern "C" "libc" function usleep(us: I32) -> I32
effects { ffi }

function block(c: Channel<I64>) -> Unit
effects { ffi }
{
  const r = usleep(i32_wrap(2000000))
  send<I64>(c, 1)
}

function quick(c: Channel<I64>) -> Unit { send<I64>(c, 0) }

function main() -> Unit
effects { io, ffi }
{
  const c = channel<I64>(10)
  for i in list_range(0, 3) { const t = spawn block(c) }
  const q = spawn quick(c)
  for i in list_range(0, 4) {
    match receive<I64>(c) { Some(n) => print(text_of_int(n)) None => {} }
  }
}
"#;
    let dir = common::TestDir::new("blocked-limit");
    let src = dir.join("app.rift");
    let exe = dir.join("app");
    fs::write(&src, source).unwrap();
    compile(&src, &exe);
    let out = output(Command::new(&exe).env("RIFT_TASKS", "1"));
    assert_eq!(out, b"0\n1\n1\n1\n");
}

/// A program built with and without `--aot-c` takes the same numbers and has the same error.
#[test]
fn a_built_program_refuses_a_bad_rift_tasks() {
    let source = r#"module app

function two() -> I64 => 2

function main() -> Unit
effects { io }
{
  print(text_of_int(wait<I64>(spawn two()) + wait<I64>(spawn two())))
}
"#;
    let dir = common::TestDir::new("rift-tasks");
    let src = dir.join("app.rift");
    fs::write(&src, source).unwrap();
    for kind in [&["--aot-c"][..], &[]] {
        let exe = dir.join(format!("app{}", kind.len()));
        output(
            Command::new(env!("CARGO_BIN_EXE_rift"))
                .arg("build")
                .args(kind)
                .arg(&src)
                .arg("-o")
                .arg(&exe),
        );
        for good in ["", "1", "2", "007", "1024"] {
            let out = output(Command::new(&exe).env("RIFT_TASKS", good));
            assert_eq!(out, b"4\n", "{kind:?} {good:?}");
        }
        for bad in [
            "0",
            "-1",
            "+2",
            " 2",
            "2x",
            "1025",
            "99999999999999999999999",
        ] {
            let out = (Command::new(&exe).env("RIFT_TASKS", bad))
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(2), "{kind:?} {bad:?}");
            assert_eq!(
                String::from_utf8_lossy(&out.stderr),
                format!("rift: RIFT_TASKS needs a number from 1 to 1024, found `{bad}`\n"),
                "{kind:?}"
            );
            assert!(out.stdout.is_empty());
        }
    }
}

/// Before, the program counted every processor of the machine, and 16 of them started 17
/// threads on the one it could use.
#[cfg(target_os = "linux")]
#[test]
fn a_program_that_may_use_one_processor_starts_no_more_threads_than_it_needs() {
    let count = threads_of_small_tasks("one-processor", &["taskset", "-c", "0"], "");
    assert!(count <= 3, "{count} threads");
}

#[test]
fn calls_that_block_their_threads_do_not_stop_the_other_tasks() {
    // The runtime does not see that the C function sleeps.
    let source = r#"module app

extern "C" "libc" function usleep(us: I32) -> I32
effects { ffi }

function block(n: I64) -> I64
effects { ffi }
{
  const r = usleep(i32_wrap(300000))
  return n
}

function quick(c: Channel<I64>) -> Unit {
  send<I64>(c, 0 - 1)
}

function slow(c: Channel<I64>, n: I64) -> Unit
effects { ffi }
{
  send<I64>(c, block(n))
}

function main() -> Unit
effects { io, ffi }
{
  const c = channel<I64>(200)
  for i in list_range(0, 100) { const t = spawn slow(c, i) }
  const q = spawn quick(c)
  var total = 0
  for i in list_range(0, 101) {
    match receive<I64>(c) { Some(n) => { total = total + n } None => {} }
  }
  print(text_of_int(total))
}
"#;
    both_agree("blocked-threads", source, 0, &["4949"], "");
}

#[test]
fn a_cancelled_task_ends_with_the_tasks_it_spawned() {
    let source = r#"module app

function outer(c: Channel<I64>) -> I64
effects { clock }
{
  const inner = spawn hang(c)
  return wait<I64>(inner)
}

function hang(c: Channel<I64>) -> I64
effects { clock }
{
  sleep_ms(1)
  match receive<I64>(c) { Some(n) => { return n } None => { return 0 - 1 } }
}

function nap() -> I64
effects { clock }
{
  sleep_ms(100000)
  return 1
}

function main() -> Unit
effects { io, clock }
{
  const c = channel<I64>(0)
  for i in list_range(0, 40) {
    const t = spawn outer(c)
    const n = spawn nap()
    if i % 2 == 0 { sleep_ms(2) }
    match cancel<I64>(t) { Some(_) => print("the task ended") None => {} }
    match cancel<I64>(n) { Some(_) => print("the nap ended") None => {} }
  }
  // A cancelled receiver does not take the message.
  const last = spawn hang(c)
  send<I64>(c, 7)
  print(text_of_int(wait<I64>(last)))
}
"#;
    both_agree("cancel-tree", source, 0, &["7"], "");
}

#[test]
fn a_program_shows_its_output_before_it_waits() {
    let waits = [
        ("clock", "sleep_ms(60000)"),
        ("io", "match read_line() { Some(_) => {} None => {} }"),
        (
            "net",
            "match net_listen(\"127.0.0.1:0\") { Ok(l) => { match net_accept(l) { Ok(_) => {} Err(_) => {} } } Err(e) => print(e) }",
        ),
        ("clock", "const t = spawn nap()\n  wait<Unit>(t)"),
    ];
    let dir = common::TestDir::new("shown");
    for (i, (effect, wait)) in waits.iter().enumerate() {
        let src = dir.join(format!("app{i}.rift"));
        let exe = dir.join(format!("app{i}"));
        let effects = if *effect == "io" {
            "io"
        } else {
            &format!("io, {effect}")
        };
        let source = format!(
            "module app{i}\n\nfunction nap() -> Unit\neffects {{ clock }}\n{{\n  sleep_ms(60000)\n}}\n\nfunction main() -> Unit\neffects {{ {effects} }}\n{{\n  print(\"ready\")\n  {wait}\n}}\n"
        );
        fs::write(&src, source).unwrap();
        compile(&src, &exe);
        let mut child = Command::new(&exe)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        common::bounded(wait, || out.read_line(&mut line).unwrap());
        let running = child.try_wait().unwrap().is_none();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(line, "ready\n", "{wait}");
        assert!(running, "{wait}");
    }
}

/// Tasks that wait go on with other threads, with their values, their errors, and deep
/// stacks: texts passed along 40 tasks, errors after 50 waits, 500 tasks that wait 2,000
/// calls deep, and 12 workers that compute.
#[test]
fn tasks_go_on_after_their_waits_on_any_thread() {
    let source = r#"module app

function hop(from: Channel<Text>, to: Channel<Text>, n: I64) -> I64 {
  var i = 0
  var sum = 0
  while i < n {
    match receive<Text>(from) {
      Some(t) => { sum = (sum * 31 + text_length(t)) % 1000003 send<Text>(to, t) }
      None => {}
    }
    i = i + 1
  }
  return sum
}

function fail_after(c: Channel<I64>, d: I64) -> I64 {
  var i = 0
  while i < 50 { match receive<I64>(c) { Some(_) => {} None => {} } i = i + 1 }
  return 10 / d
}

function deep(c: Channel<I64>, n: I64) -> I64 {
  if n == 0 { match receive<I64>(c) { Some(v) => { return v } None => { return 0 } } }
  return deep(c, n - 1) + 1
}

function burn(n: I64) -> I64 {
  var i = 0
  var x = 1
  while i < n { x = (x * 48271 + i) % 2147483647 i = i + 1 }
  return x
}

function worker(jobs: Channel<I64>, out: Channel<I64>) -> Unit {
  var going = true
  while going { match receive<I64>(jobs) { Some(n) => { send<I64>(out, burn(n)) } None => { going = false } } }
}

function main() -> Unit
effects { io, clock }
{
  var chans: List<Channel<Text>> = []
  for i in list_range(0, 41) { chans = list_push<Channel<Text>>(chans, channel<Text>(i % 3)) }
  var tasks: List<Task<I64>> = []
  for i in list_range(0, 40) { tasks = list_push<Task<I64>>(tasks, spawn hop(chans[i], chans[i + 1], 2000)) }
  var got = 0
  var sent = 0
  while got < 2000 {
    if sent < 2000 {
      select {
        send<Text>(chans[0], "message " + text_of_int(sent)) => { sent = sent + 1 }
        receive<Text>(chans[40]) as r => { match r { Some(_) => { got = got + 1 } None => {} } }
      }
    } else { match receive<Text>(chans[40]) { Some(_) => { got = got + 1 } None => {} } }
  }
  var total = 0
  for t in tasks { total = (total + wait<I64>(t)) % 1000003 }
  print("hops " + text_of_int(total))
  const c = channel<I64>(0)
  for i in list_range(0, 200) { const bad = spawn fail_after(c, 0) }
  for i in list_range(0, 10000) { send<I64>(c, i) }
  print("failed tasks are over")
  var parked: List<Task<I64>> = []
  for i in list_range(0, 500) { parked = list_push<Task<I64>>(parked, spawn deep(c, 2000)) }
  sleep_ms(20)
  for i in list_range(0, 500) { send<I64>(c, i) }
  var deepest = 0
  for t in parked { deepest = deepest + wait<I64>(t) }
  print("deep " + text_of_int(deepest))
  const jobs = channel<I64>(8)
  const out = channel<I64>(1000)
  for i in list_range(0, 12) { const w = spawn worker(jobs, out) }
  for i in list_range(0, 1000) { send<I64>(jobs, 300000) }
  close<I64>(jobs)
  var x = 0
  for i in list_range(0, 1000) { match receive<I64>(out) { Some(v) => { x = (x + v) % 1000003 } None => {} } }
  print("burn " + text_of_int(x))
}
"#;
    let [compiled, interpreted] = both("any-thread", source);
    assert_eq!(compiled, interpreted);
    assert_eq!(compiled.0, Some(0), "{compiled:?}");
}

#[test]
fn tasks_that_wait_for_a_time_or_a_connection_keep_no_thread() {
    let source = r#"module app

function nap(ms: I64) -> Unit effects { clock } { sleep_ms(ms) }

function hold(c: Conn) -> Unit
effects { net, clock }
{
  match net_read_within(c, 16, 60000) { Ok(_) => {} Err(_) => {} }
}

function main() -> Unit
effects { io, net, clock }
{
  match net_listen("127.0.0.1:0") {
    Err(e) => { print(e) }
    Ok(l) => {
      var kept: List<Conn> = []
      for i in list_range(0, 200) {
        const s = spawn nap(60000)
        match net_connect(net_listener_address(l)) { Ok(c) => { kept = list_push<Conn>(kept, c) } Err(e) => { print(e) } }
        match net_accept(l) { Ok(c) => { const h = spawn hold(c) } Err(e) => { print(e) } }
      }
      sleep_ms(50)
      print("ready " + text_of_int(list_length<Conn>(kept)))
      match read_line() { Some(_) => {} None => {} }
      set_exit_status(0)
    }
  }
}
"#;
    let dir = common::TestDir::new("waits-without-threads");
    let src = dir.join("app.rift");
    let exe = dir.join("app");
    fs::write(&src, source).unwrap();
    compile(&src, &exe);
    let mut child = Command::new(&exe)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    common::bounded("the connections", || out.read_line(&mut line).unwrap());
    let count = threads(child.id());
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(line, "ready 200\n");
    // One for each processor at most, the one that watches them, and one for `read_line`.
    let most = std::thread::available_parallelism().unwrap().get() + 4;
    assert!(count <= most, "{count} threads, and {most} at most");
}

#[test]
fn a_time_that_ends_as_its_message_comes_loses_no_message() {
    let source = r#"module app

function nap(id: I64, out: Channel<I64>) -> Unit
effects { clock }
{
  for r in list_range(0, 10) {
    const ms = 1 + (id * 7 + r * 13) % 23
    const start = now_ms()
    sleep_ms(ms)
    send<I64>(out, if now_ms() - start < ms - 1 { 1 } else { 0 })
  }
}

function take(c: Channel<I64>, back: Channel<I64>) -> Unit
effects { clock }
{
  var got = 0
  for i in list_range(0, 200) {
    match receive_within<I64>(c, 1 + i % 3) {
      Ok(v) => { match v { Some(_) => { got = got + 1 } None => {} } }
      Err(_) => {}
    }
  }
  send<I64>(back, got)
}

function main() -> Unit
effects { io, clock }
{
  const naps = channel<I64>(0)
  for i in list_range(0, 300) { const t = spawn nap(i, naps) }
  var short = 0
  for _ in list_range(0, 3000) { match receive<I64>(naps) { Some(n) => { short = short + n } None => {} } }
  print("short " + text_of_int(short))
  const c = channel<I64>(0)
  const back = channel<I64>(8)
  for _ in list_range(0, 8) { const t = spawn take(c, back) }
  var left = 0
  var ended = 0
  while ended < 8 {
    select {
      send<I64>(c, 1) => { left = left + 1 }
      receive<I64>(back) as v => {
        ended = ended + 1
        match v { Some(n) => { left = left - n } None => {} }
      }
      after 5 => {}
    }
  }
  print("lost " + text_of_int(left))
}
"#;
    both_agree("times-and-messages", source, 0, &["lost 0", "short 0"], "");
}

#[test]
fn a_time_and_a_connection_go_on_while_every_processor_computes() {
    // Each computation goes on until the task that waits told it to stop, so without a
    // thread for the waits the program does not end.
    let source = r#"module app

function burn(stop: Channel<I64>) -> I64 {
  var x = 1
  var going = true
  while going {
    for i in list_range(0, 100000) { x = (x * 48271 + i) % 2147483647 }
    select { receive<I64>(stop) => { going = false } otherwise => {} }
  }
  return x
}

function talk(l: Listener, stop: Channel<I64>) -> Result<Text, Text>
effects { net, clock }
{
  const a = net_connect(net_listener_address(l))?
  const b = net_accept(l)?
  var said = ""
  for i in list_range(0, 5) {
    sleep_ms(5)
    const text = "part " + text_of_int(i) + " "
    const _ = net_write(a, bytes_of_text(text))?
    const got = net_read_within(b, 100, 60000)?
    match text_of_bytes(got) { Some(t) => { said = said + t } None => {} }
  }
  close<I64>(stop)
  return Ok(said)
}

function main() -> Result<Unit, Text>
effects { io, net, clock }
{
  const l = net_listen("127.0.0.1:0")?
  const stop = channel<I64>(1)
  var tasks: List<Task<I64>> = []
  for i in list_range(0, 40) { tasks = list_push<Task<I64>>(tasks, spawn burn(stop)) }
  print(talk(l, stop)?)
  for t in tasks { const _ = wait<I64>(t) }
  print("over")
  return Ok(())
}
"#;
    // The interpreter has no thread more for the task that waits, and does not end. Nor
    // does the compiled program with `RIFT_TASKS`.
    let dir = common::TestDir::new("busy-processors");
    let src = dir.join("app.rift");
    let exe = dir.join("app");
    fs::write(&src, source).unwrap();
    compile(&src, &exe);
    let out = common::bounded("the program", || output(&mut Command::new(&exe)));
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "part 0 part 1 part 2 part 3 part 4 \nover\n"
    );
}

#[test]
fn the_entry_of_a_program_that_calls_c_waits_for_a_connection() {
    let source = r#"module app

extern "C" "libc" function getpid() -> I32
effects { ffi }

function answer(l: Listener) -> Result<Unit, Text>
effects { net, clock }
{
  const c = net_accept(l)?
  for i in list_range(0, 20) {
    const got = net_read(c, 16)?
    sleep_ms(1)
    const _ = net_write(c, got)?
  }
  net_close(c)
  return Ok(())
}

function main() -> Result<Unit, Text>
effects { io, net, clock, ffi }
{
  const pid = getpid()
  const l = net_listen("127.0.0.1:0")?
  const t = spawn answer(l)
  const c = net_connect(net_listener_address(l))?
  var size = 0
  for i in list_range(0, 20) {
    const _ = net_write(c, b"ping")?
    size = size + bytes_length(net_read(c, 16)?)
  }
  size = size + bytes_length(net_read(c, 16)?)
  match wait<Result<Unit, Text>>(t) { Ok(_) => {} Err(e) => { print(e) } }
  print(text_of_int(size))
  match net_read_within(c, 16, 5) { Ok(b) => { print(text_of_int(bytes_length(b))) } Err(e) => { print(e) } }
  match net_accept_within(l, 5) { Ok(_) => { print("a connection") } Err(e) => { print(e) } }
  return Ok(())
}
"#;
    both_agree(
        "entry-that-calls-c",
        source,
        0,
        &["0", "80", "timed out"],
        "",
    );
}

#[test]
fn a_close_as_a_read_starts_ends_the_read() {
    // The first wait of a process for its descriptors is the one that lost a close, so
    // many processes run.
    let source = r#"module app

function read_one(c: Conn, started: Channel<I64>) -> Result<Bytes, Text>
effects { net }
{
  send<I64>(started, 1)
  return net_read(c, 64)
}

function main() -> Result<Unit, Text>
effects { io, net, env, fs }
{
  const l = unix_listen(program_args()[0])?
  var closed = 0
  for _ in list_range(0, 20) {
    const mine = unix_connect(program_args()[0])?
    const theirs = net_accept(l)?
    const started = channel<I64>(1)
    const reader = spawn read_one(mine, started)
    const _ = receive<I64>(started)
    net_close(mine)
    match wait<Result<Bytes, Text>>(reader) {
      Err("the connection is closed") => { closed = closed + 1 }
      _ => {}
    }
    net_close(theirs)
  }
  print(text_of_int(closed))
  return Ok(())
}
"#;
    let dir = common::TestDir::new("close-as-read-starts");
    let src = dir.join("app.rift");
    let exe = dir.join("app");
    fs::write(&src, source).unwrap();
    compile(&src, &exe);
    for run in 0..100 {
        let mut command = Command::new(&exe);
        command.current_dir(&*dir).arg(format!("{run}"));
        let printed = common::bounded("a close as a read starts", move || output(&mut command));
        assert_eq!(String::from_utf8(printed).unwrap(), "20\n");
    }
}

#[test]
fn a_read_after_one_that_emptied_the_connection_sees_each_event() {
    // The end of the stream comes before, with, and after the last bytes; a read with no
    // time left still takes what came; and a close ends a read that waits.
    let source = r#"module app

function say(c: Conn, first: I64, gap: I64, ends: Bool) -> Result<Unit, Text>
effects { net, clock }
{
  for i in list_range(0, 5) {
    const _ = net_write(c, bytes_of_text(text_of_int(first + i)))?
    if gap > 0 { sleep_ms(gap) }
  }
  if ends { net_close_write(c) }
  return Ok(())
}

function hear(c: Conn) -> Result<Text, Text>
effects { net }
{
  var all = ""
  while true {
    const part = net_read(c, 4096)?
    if bytes_length(part) == 0 { return Ok(all) }
    match text_of_bytes(part) { Some(t) => { all = all + t } None => {} }
  }
  return Ok(all)
}

function pair(l: Listener) -> Result<List<Conn>, Text>
effects { net }
{
  const a = net_connect(net_listener_address(l))?
  return Ok([a, net_accept(l)?])
}

function close_soon(c: Conn) -> Unit
effects { net, clock }
{
  sleep_ms(20)
  net_close(c)
}

function main() -> Result<Unit, Text>
effects { io, net, clock }
{
  const l = net_listen("127.0.0.1:0")?
  var same = 0
  for i in list_range(0, 200) {
    const p = pair(l)?
    const t = spawn say(p[0], 10 + i * 5 % 80, i % 3 / 2, true)
    const heard = hear(p[1])?
    wait<Result<Unit, Text>>(t)?
    if text_length(heard) == 10 { same = same + 1 }
    net_close(p[0])
    net_close(p[1])
  }
  print("whole " + text_of_int(same))
  const p = pair(l)?
  say(p[0], 10, 0, false)?
  sleep_ms(20)
  print("first " + text_of_int(bytes_length(net_read(p[1], 4096)?)))
  say(p[0], 10, 0, false)?
  sleep_ms(20)
  print("no time " + text_of_int(bytes_length(net_read_within(p[1], 4096, 0)?)))
  match net_read_within(p[1], 4096, 5) { Ok(_) => { print("a read") } Err(e) => { print("then " + e) } }
  const t = spawn close_soon(p[1])
  match net_read(p[1], 4096) { Ok(_) => { print("a read") } Err(e) => { print("then " + e) } }
  wait<Unit>(t)
  net_close(p[0])
  return Ok(())
}
"#;
    both_agree(
        "drained-connections",
        source,
        0,
        &[
            "first 10",
            "no time 10",
            "then the connection is closed",
            "then timed out",
            "whole 200",
        ],
        "",
    );
}

#[test]
fn a_select_takes_connections_messages_and_datagrams() {
    // The programs of `tests/select.rs`.
    let source = r#"module app

function client(addr: Text, msg: Text) -> Text
effects { net }
{
  match net_connect(addr) {
    Err(e) => return "connect:" + e
    Ok(c) => {
      const _ = net_write(c, bytes_of_text(msg))
      const reply = match net_read(c, 1024) {
        Ok(b) => text_of_bytes_lossy(b)
        Err(e) => "read:" + e
      }
      net_close(c)
      return reply
    }
  }
}

function serve_conn(c: Conn, stop: Channel<I64>) -> Text
effects { net, clock }
{
  var out = ""
  var going = true
  while going {
    select {
      receive<I64>(stop) as _ => {
        out = out + "|stop"
        going = false
      }
      net_read(c, 1024) as res => {
        match res {
          Ok(b) => {
            if bytes_length(b) == 0 {
              going = false
            } else {
              const s = text_of_bytes_lossy(b)
              out = out + s
              const _ = net_write(c, bytes_of_text("echo:" + s))
              going = false
            }
          }
          Err(e) => {
            out = out + "|err:" + e
            going = false
          }
        }
      }
      after 2000 => {
        out = out + "|timeout"
        going = false
      }
    }
  }
  net_close(c)
  return out
}

function server(l: Listener, stop: Channel<I64>) -> Text
effects { net, clock }
{
  var seen = ""
  var running = true
  while running {
    select {
      receive<I64>(stop) as _ => {
        seen = seen + "|shutdown"
        running = false
      }
      net_accept(l) as res => {
        match res {
          Ok(c) => {
            const handled = serve_conn(c, stop)
            seen = seen + handled
          }
          Err(_) => {
            running = false
          }
        }
      }
      after 2000 => {
        seen = seen + "|idle"
        running = false
      }
    }
  }
  net_close_listener(l)
  return seen
}

function main() -> Unit
effects { io, net, clock }
{
  const l = match net_listen("127.0.0.1:0") {
    Ok(l) => l
    Err(e) => {
      print("listen:" + e)
      return ()
    }
  }
  const addr = net_listener_address(l)
  const stop = channel<I64>(1)
  const srv = spawn server(l, stop)
  const r1 = wait<Text>(spawn client(addr, "hello"))
  const r2 = wait<Text>(spawn client(addr, "world"))
  send<I64>(stop, 1)
  const summary = wait<Text>(srv)
  print(r1 + "," + r2 + "," + summary)
}
"#;
    both_agree(
        "select-tcp",
        source,
        0,
        &["echo:hello,echo:world,helloworld|shutdown"],
        "",
    );
    let source = r#"module app

function wait_forever_on_udp(u: UdpSocket) -> Text
effects { net }
{
  select {
    udp_recv(u, 1024) as res => {
      return match res {
        Ok(p) => text_of_bytes_lossy(p.data)
        Err(e) => "err:" + e
      }
    }
  }
}

function sender(addr: Text) -> Unit
effects { net, clock }
{
  sleep_ms(15)
  match udp_bind("127.0.0.1:0") {
    Ok(s) => {
      const _ = udp_send(s, addr, bytes_of_text("ping"))
      udp_close(s)
    }
    Err(_) => {}
  }
}

function main() -> Unit
effects { io, net, clock }
{
  const u = match udp_bind("127.0.0.1:0") {
    Ok(u) => u
    Err(e) => {
      print("bind:" + e)
      return ()
    }
  }
  const addr = udp_address(u)
  // First verify `after` wins before any packet arrives.
  const first = select {
    udp_recv(u, 1024) as _ => "unexpected"
    after 15 => "timed"
  }
  // Now spawn a sender and receive the datagram via `select`.
  const s = spawn sender(addr)
  const second = select {
    udp_recv(u, 1024) as res => match res {
      Ok(p) => text_of_bytes_lossy(p.data)
      Err(e) => "err:" + e
    }
    after 2000 => "late"
  }
  wait<Unit>(s)
  // Verify cancelling a task parked on a socket `select` wakes and cleans up cleanly.
  const hung = spawn wait_forever_on_udp(u)
  sleep_ms(10)
  const _ = cancel<Text>(hung)
  // Verify `otherwise` does not block when no datagram is queued.
  const third = select {
    udp_recv(u, 1024) as _ => "got"
    otherwise => "empty"
  }
  udp_close(u)
  // Verify reading a closed socket in `select` immediately yields Err.
  const fourth = select {
    udp_recv(u, 1024) as res => match res {
      Ok(_) => "ok"
      Err(_) => "closed"
    }
    after 1000 => "timeout"
  }
  print(first + "," + second + "," + third + "," + fourth)
}
"#;
    both_agree("select-udp", source, 0, &["timed,ping,empty,closed"], "");
}

#[test]
fn selects_and_readers_of_one_socket_lose_nothing() {
    // Four tasks take datagrams of one socket, two in a `select` with a channel, and each
    // of 40 clients talks to a task that also takes from a channel.
    let source = r#"module app

function choose(u: UdpSocket, stop: Channel<I64>) -> I64
effects { net }
{
  var got = 0
  var going = true
  while going {
    select {
      udp_recv(u, 64) as p => { match p { Ok(_) => { got = got + 1 } Err(_) => { going = false } } }
      receive<I64>(stop) as _ => { going = false }
    }
  }
  return got
}

function read(u: UdpSocket) -> I64
effects { net }
{
  var got = 0
  while true {
    match udp_recv(u, 64) { Ok(_) => { got = got + 1 } Err(_) => { return got } }
  }
  return got
}

function client(addr: Text, n: I64) -> Result<I64, Text>
effects { net }
{
  const c = net_connect(addr)?
  var size = 0
  for i in list_range(0, 50) {
    net_write(c, bytes_of_text(text_of_int(n * 100 + 1000 + i)))?
    size = size + bytes_length(net_read(c, 64)?)
  }
  net_close(c)
  return Ok(size)
}

function answer(c: Conn, news: Channel<I64>, done: Channel<I64>) -> Unit
effects { net }
{
  var seen = 0
  var going = true
  while going {
    select {
      receive<I64>(news) as n => { match n { Some(v) => { seen = seen + v } None => {} } }
      net_read(c, 64) as got => {
        match got {
          Ok(b) => {
            if bytes_length(b) == 0 { going = false } else {
              match net_write(c, b) { Ok(_) => {} Err(_) => { going = false } }
            }
          }
          Err(_) => { going = false }
        }
      }
    }
  }
  net_close(c)
  send<I64>(done, seen)
}

function main() -> Result<Unit, Text>
effects { io, net, clock }
{
  const u = udp_bind("127.0.0.1:0")?
  const from = udp_bind("127.0.0.1:0")?
  const stop = channel<I64>(1)
  const a = spawn choose(u, stop)
  const b = spawn choose(u, stop)
  const c = spawn read(u)
  const d = spawn read(u)
  for i in list_range(0, 200) {
    const _ = udp_send(from, udp_address(u), b"datagram")?
    if i % 20 == 0 { sleep_ms(1) }
  }
  sleep_ms(200)
  udp_close(u)
  print("datagrams " + text_of_int(wait<I64>(a) + wait<I64>(b) + wait<I64>(c) + wait<I64>(d)))

  const l = net_listen("127.0.0.1:0")?
  const news = channel<I64>(0)
  const done = channel<I64>(40)
  var clients: List<Task<Result<I64, Text>>> = []
  for i in list_range(0, 40) {
    clients = list_push<Task<Result<I64, Text>>>(clients, spawn client(net_listener_address(l), i))
  }
  var here = 0
  var sent = 0
  while here < 40 {
    select {
      net_accept(l) as got => {
        const _t = spawn answer(got?, news, done)
        here = here + 1
      }
      send<I64>(news, 1) => { sent = sent + 1 }
      after 10000 => { return Err("no connection") }
    }
  }
  var size = 0
  for t in clients { size = size + wait<Result<I64, Text>>(t)? }
  print("bytes " + text_of_int(size))
  for _ in list_range(0, 40) { match receive<I64>(done) { Some(v) => { sent = sent - v } None => {} } }
  print("news left " + text_of_int(sent))
  return Ok(())
}
"#;
    both_agree(
        "select-shared",
        source,
        0,
        &["bytes 8000", "datagrams 200", "news left 0"],
        "",
    );
}

#[test]
fn a_select_on_a_socket_has_the_errors_of_the_interpreter() {
    let bad = |body: &str| {
        format!(
            "module app\n\nfunction main() -> Result<Unit, Text>\neffects {{ io, net }}\n{{\n  const u = udp_bind(\"127.0.0.1:0\")?\n{body}\n  return Ok(())\n}}\n"
        )
    };
    both_agree(
        "select-max",
        &bad("  select { udp_recv(u, 0) as _ => {} otherwise => {} }"),
        1,
        &[],
        "run-time error: `udp_recv` needs a `max` of at least 1, but got 0",
    );
    // A send to a closed channel stops the program as it does without a socket.
    both_agree(
        "select-closed",
        &bad(
            "  const c = channel<I64>(1)\n  close<I64>(c)\n  select { udp_recv(u, 9) as _ => {} send<I64>(c, 1) => {} }",
        ),
        1,
        &[],
        "run-time error: send to a closed channel",
    );
}

/// Forty pairs talk, some with a time limit, some with an answer that comes late or after
/// a computation. Meanwhile one task selects on a connection and a channel, and others
/// are closed or cancelled as they start to wait.
const TALK: &str = r#"module app

function burn(n: I64) -> I64 {
  var x = 1
  for i in list_range(0, n) { x = (x * 48271 + i) % 2147483647 }
  return x
}

/// Sends each byte back. Every so often it computes for a while, or its answer is late.
function echo(c: Conn, kind: I64) -> Result<I64, Text>
effects { net, clock }
{
  var sum = 0
  var turn = 0
  while true {
    const part = if kind % 3 == 1 { net_read_within(c, 256, 60000)? } else { net_read(c, 256)? }
    if bytes_length(part) == 0 { return Ok(sum) }
    turn = turn + 1
    if kind % 8 == 5 && turn % 20 == 0 { sum = sum + burn(400000) % 1 }
    if kind % 4 == 2 && turn % 25 == 0 { sleep_ms(3) }
    sum = sum + bytes_length(part)
    const _ = net_write(c, part)?
  }
  return Ok(sum)
}

/// Asks and waits for each answer. With a short limit, it asks for the bytes again.
function ask(c: Conn, kind: I64, rounds: I64) -> Result<I64, Text>
effects { net, clock }
{
  var got = 0
  for _ in list_range(0, rounds) {
    const _ = net_write(c, bytes_of_text("0123456789"))?
    var left = 10
    while left > 0 {
      if kind % 2 == 0 {
        match net_read_within(c, 256, 1) {
          Ok(b) => { left = left - bytes_length(b) }
          Err("timed out") => {}
          Err(e) => { return Err(e) }
        }
      } else {
        left = left - bytes_length(net_read(c, 256)?)
      }
    }
    got = got + 10
  }
  net_close_write(c)
  if bytes_length(net_read(c, 1)?) > 0 { return Err("more than was sent") }
  return Ok(got)
}

function wait_for_bytes(c: Conn, started: Channel<I64>) -> Text
effects { net }
{
  send<I64>(started, 1)
  match net_read(c, 64) { Ok(_) => { return "read" } Err(e) => { return e } }
}

/// Closes and cancels tasks as they start to wait, while the others talk.
function disturb(l: Listener, rounds: I64) -> Result<I64, Text>
effects { net, clock }
{
  var ended = 0
  for i in list_range(0, rounds) {
    const a = net_connect(net_listener_address(l))?
    const b = net_accept(l)?
    const started = channel<I64>(1)
    const t = spawn wait_for_bytes(a, started)
    const _ = receive<I64>(started)
    if i % 3 == 0 { sleep_ms(1) }
    if i % 2 == 0 {
      net_close(a)
      if wait<Text>(t) == "the connection is closed" { ended = ended + 1 }
    } else {
      match cancel<Text>(t) { None => { ended = ended + 1 } Some(_) => {} }
      net_close(a)
    }
    net_close(b)
  }
  return Ok(ended)
}

/// Takes messages and bytes with one select, until it has all of both.
function both(c: Conn, m: Channel<I64>, count: I64) -> Result<I64, Text>
effects { net, clock }
{
  var bytes = 0
  var messages = 0
  while bytes < count || messages < count {
    select {
      receive<I64>(m) => { messages = messages + 1 }
      net_read(c, 16) as r => { bytes = bytes + bytes_length(r?) }
      after 1 => {}
    }
  }
  return Ok(bytes + messages)
}

function feed(c: Conn, m: Channel<I64>, count: I64) -> Result<Unit, Text>
effects { net }
{
  for i in list_range(0, count) {
    const _ = net_write(c, bytes_of_text("x"))?
    send<I64>(m, i)
  }
  return Ok(())
}

function main() -> Result<Unit, Text>
effects { io, net, clock }
{
  const pairs = 40
  const rounds = 400
  const l = net_listen("127.0.0.1:0")?
  const other = net_listen("127.0.0.1:0")?
  var asks: List<Task<Result<I64, Text>>> = []
  var echoes: List<Task<Result<I64, Text>>> = []
  for i in list_range(0, pairs) {
    const a = net_connect(net_listener_address(l))?
    const b = net_accept(l)?
    echoes = list_push<Task<Result<I64, Text>>>(echoes, spawn echo(b, i))
    asks = list_push<Task<Result<I64, Text>>>(asks, spawn ask(a, i, rounds))
  }
  const a = net_connect(net_listener_address(l))?
  const b = net_accept(l)?
  const m = channel<I64>(2)
  const fed = spawn feed(a, m, 3000)
  const taken = spawn both(b, m, 3000)
  const ended = disturb(other, 100)?
  var sum = 0
  for t in asks { sum = sum + wait<Result<I64, Text>>(t)? }
  for t in echoes { sum = sum + wait<Result<I64, Text>>(t)? }
  wait<Result<Unit, Text>>(fed)?
  print("answers " + text_of_int(sum))
  print("select " + text_of_int(wait<Result<I64, Text>>(taken)?))
  print("ended " + text_of_int(ended))
  return Ok(())
}
"#;

const TALKED: &str = "answers 320000\nselect 6000\nended 100\n";

/// Writes the C of `source`, with `changes` made in it, and compiles it. False when the
/// machine cannot run a program compiled with `flag`.
fn compile_changed(dir: &Path, source: &str, changes: &[(&str, &str)], flag: &str) -> bool {
    let run = |command: &mut Command| {
        let out = common::bounded("the C compiler", || command.output().unwrap());
        out.status.success()
    };
    let cc = std::env::var_os("CC").unwrap_or_else(|| "cc".into());
    fs::write(dir.join("probe.c"), "int main(void) { return 0; }\n").unwrap();
    let mut probe = Command::new(&cc);
    probe
        .current_dir(dir)
        .args([flag, "probe.c", "-o", "probe"]);
    if !run(&mut probe) || !run(&mut Command::new(dir.join("probe"))) {
        return false;
    }
    fs::write(dir.join("app.rift"), source).unwrap();
    output(
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .current_dir(dir)
            .args(["build", "--aot-c", "--emit-c", "app.c", "app.rift"]),
    );
    let mut text = fs::read_to_string(dir.join("app.c")).unwrap();
    for (from, to) in changes {
        assert_eq!(text.matches(from).count(), 1, "{from}");
        text = text.replace(from, to);
    }
    fs::write(dir.join("app.c"), text).unwrap();
    let mut command = Command::new(&cc);
    command
        .current_dir(dir)
        .args(["-O1", "-g", "-w", flag, "app.c", "-o", "app"])
        .args(["-lm", "-lpthread", "-ldl"]);
    assert!(run(&mut command), "the C does not compile");
    true
}

/// The number of loops changes all the time, so descriptors move from one to another.
const QUICK_PACE: [(&str, &str); 3] = [
    (
        "#define RIFT_PACE_NS 20000000\n",
        "#define RIFT_PACE_NS 300000\n",
    ),
    (
        "#define RIFT_PACE_TURNS 200\n",
        "#define RIFT_PACE_TURNS 5\n",
    ),
    (
        "#define RIFT_PACE_LATEST_NS 3200000000\n",
        "#define RIFT_PACE_LATEST_NS 1000000\n",
    ),
];

fn talk(dir: &Path, label: &str, tasks: &str) {
    let mut command = Command::new(dir.join("app"));
    command.env("RIFT_TASKS", tasks);
    let out = common::bounded(label, || command.output().unwrap());
    let error = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        TALKED,
        "{tasks} {error}"
    );
    assert!(out.status.success(), "{tasks} {error}");
}

/// An owner that the system stops between its look at the poller and the wake of a task can
/// lose its loop meanwhile. The new owner must not sleep past that task.
#[test]
fn a_loop_that_changes_its_owner_forgets_no_task() {
    let dir = common::TestDir::new("loop-owners");
    let pause = (
        "rift_take_events(l, events, rift_poll(&l->poller, events, 0), false);",
        "int found = rift_poll(&l->poller, events, 0);
    static int looks;
    if (found && __atomic_add_fetch(&looks, 1, __ATOMIC_RELAXED) % 50 == 0) usleep(5000);
    rift_take_events(l, events, found, false);",
    );
    let changes: Vec<_> = QUICK_PACE.into_iter().chain([pause]).collect();
    assert!(compile_changed(&dir, TALK, &changes, "-O2"));
    for tasks in ["1", "2", "8", "28"] {
        for _ in 0..3 {
            talk(&dir, "tasks whose loops change owners", tasks);
        }
    }
}

#[test]
fn the_loops_of_a_server_have_no_data_race() {
    let dir = common::TestDir::new("loop-races");
    if !compile_changed(&dir, TALK, &QUICK_PACE, "-fsanitize=thread") {
        eprintln!("skipped: no ThreadSanitizer");
        return;
    }
    for tasks in ["1", "8"] {
        talk(&dir, "tasks under ThreadSanitizer", tasks);
    }
}

/// The thread that runs the long task owns the loop of the other connections.
#[test]
fn a_long_task_does_not_stop_the_other_connections_of_its_loop() {
    let source = r#"module app

function burn(n: I64) -> I64 {
  var x = 1
  for i in list_range(0, n) { x = (x * 48271 + i) % 2147483647 }
  return x
}

function answer(c: Conn, order: Channel<Text>) -> Result<Unit, Text>
effects { net }
{
  while true {
    const part = net_read(c, 16)?
    if bytes_length(part) == 0 { return Ok(()) }
    if part[0] == b'l' && burn(600000000) > 0 { send<Text>(order, "long") }
    const _ = net_write(c, part)?
  }
  return Ok(())
}

function main() -> Result<Unit, Text>
effects { io, net }
{
  const l = net_listen("127.0.0.1:0")?
  const order = channel<Text>(2)
  var conns: List<Conn> = []
  for _ in list_range(0, 8) {
    const c = net_connect(net_listener_address(l))?
    const _ = spawn answer(net_accept(l)?, order)
    const _ = net_write(c, b"a")?
    const _ = net_read(c, 16)?
    conns = list_push<Conn>(conns, c)
  }
  const _ = net_write(conns[0], b"l")?
  for i in list_range(0, 700) {
    const c = conns[1 + i % 7]
    const _ = net_write(c, b"s")?
    const _ = net_read(c, 16)?
  }
  send<Text>(order, "short")
  for _ in list_range(0, 2) {
    match receive<Text>(order) { Some(name) => { print(name) } None => {} }
  }
  for c in conns { net_close(c) }
  return Ok(())
}
"#;
    let dir = common::TestDir::new("long-answer");
    let (src, exe) = (dir.join("app.rift"), dir.join("app"));
    fs::write(&src, source).unwrap();
    compile(&src, &exe);
    for tasks in ["2", "8"] {
        let out = output(Command::new(&exe).env("RIFT_TASKS", tasks));
        assert_eq!(String::from_utf8(out).unwrap(), "short\nlong\n", "{tasks}");
    }
}

//! Compare live POSIX operations in standalone programs with the Rift runtime.
#![cfg(unix)]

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

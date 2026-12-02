//! Test the WebSocket package with TCP, Bun, and offline replay.
mod common;

use common::TestDir;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const RIFT: &str = env!("CARGO_BIN_EXE_rift");
const REACT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-react");
const TIMEOUT: Duration = Duration::from_secs(30);
const APP: &str = r#"module app
import web_http
import web_ws

function listen() -> Result<Listener, Text> effects { net, io } {
  const server = net_listen("127.0.0.1:0")?
  print(net_listener_address(server))
  return Ok(server)
}

function upgrade(server: Listener) -> Result<web_ws.WsConn, Text> effects { net, clock } {
  const conn = net_accept_within(server, 20000)?
  const cfg = web_http.ServeConfig { host: "", port: 0, max_body_bytes: 0, max_keep_alive: 1, read_timeout_ms: 10000 }
  var buf = web_http.Input { data: b"", pos: 0 }
  const req = match web_http.read_buffered(conn, cfg, inout buf, 4096) {
    Ok(value) => value Err(n) => { return Err(text_of_int(n)) }
  }
  return web_ws.accept(conn, req, bytes_slice(buf.data, buf.pos, bytes_length(buf.data)))
}

function echo(ws: web_ws.WsConn) -> Result<Unit, Text> effects { net, clock } {
  while true {
    match web_ws.recv(ws, 10000)? {
      web_ws.WsMessage.Text(s) => web_ws.send_text(ws, s)?
      web_ws.WsMessage.Binary(b) => web_ws.send_binary(ws, b)?
      web_ws.WsMessage.Close(_, _) => return Ok(())
      web_ws.WsMessage.Ping(b) => web_ws.send_ping(ws, b)?
      web_ws.WsMessage.Pong(b) => web_ws.send_binary(ws, b)?
    }
  }
  return Ok(())
}

function main() -> Result<Unit, Text> effects { net, clock, io } {
  const server = listen()?
  return echo(upgrade(server)?)
}

function bad_upgrade() -> Result<Unit, Text> effects { net, clock, io } {
  const server = listen()?
  return match upgrade(server) {
    Err(e) => if e == "invalid WebSocket handshake" { Ok(()) } else { Err(e) }
    Ok(_) => Err("accepted an invalid handshake")
  }
}

function invalid() -> Result<Unit, Text> effects { net, clock, io } {
  const server = listen()?
  const ws = upgrade(server)?
  return match web_ws.recv(ws, 10000) { Err(e) => { print(e) Ok(()) } Ok(_) => Err("accepted invalid frame") }
}

function member(ws: web_ws.WsConn, room: Channel<Text>) -> Result<Unit, Text> effects { net, clock } {
  match web_ws.recv(ws, 10000)? {
    web_ws.WsMessage.Text(s) => send<Text>(room, s)
    _ => return Err("expected text")
  }
  return echo(ws)
}

function room() -> Result<Unit, Text> effects { net, clock, io } {
  const server = listen()?
  const a = upgrade(server)?
  const b = upgrade(server)?
  const messages = channel<Text>(2)
  const first = spawn member(a, messages)
  const second = spawn member(b, messages)
  for _ in list_range(0, 2) {
    match receive<Text>(messages) {
      Some(s) => { web_ws.send_text(a, s)? web_ws.send_text(b, s)? }
      None => return Err("room closed")
    }
  }
  wait<Result<Unit, Text>>(first)?
  wait<Result<Unit, Text>>(second)?
  const retry = upgrade(server)?
  web_ws.close(retry, 1001, "retry")?
  match web_ws.recv(retry, 10000)? { web_ws.WsMessage.Close(_, _) => {} _ => return Err("expected close") }
  return echo(upgrade(server)?)
}
"#;

fn project() -> TestDir {
    TestDir::with_files(
        "rift-ws",
        &[
            ("app.rift", APP),
            (
                "web_http.rift",
                include_str!("../packages/rift-web/web_http.rift"),
            ),
            (
                "web_ws.rift",
                include_str!("../packages/rift-web/web_ws.rift"),
            ),
        ],
    )
}

fn run(dir: &Path, entry: &str) -> Command {
    let mut cmd = Command::new(RIFT);
    cmd.arg("run").arg(dir).args(["--entry", entry]);
    cmd
}

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Server {
    fn start(cmd: &mut Command, dir: &Path) -> (Self, String) {
        let log = dir.join("stdout");
        let mut server = Self(
            cmd.stdout(Stdio::from(fs::File::create(&log).unwrap()))
                .spawn()
                .unwrap(),
        );
        let start = Instant::now();
        loop {
            let output = fs::read_to_string(&log).unwrap();
            if let Some((addr, _)) = output.split_once('\n') {
                addr.parse::<std::net::SocketAddr>()
                    .unwrap_or_else(|_| panic!("{output}"));
                return (server, addr.to_owned());
            }
            assert!(server.0.try_wait().unwrap().is_none(), "{output}");
            assert!(start.elapsed() < TIMEOUT, "listen timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn finish(&mut self, dir: &Path) -> String {
        let start = Instant::now();
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                let log = fs::read_to_string(dir.join("stdout")).unwrap();
                assert!(status.success(), "{log}");
                return log;
            }
            assert!(start.elapsed() < TIMEOUT, "server did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn package_checks_and_examples_pass() {
    let output = Command::new(RIFT)
        .args([
            "check",
            concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-web"),
        ])
        .output()
        .unwrap();
    let log = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success() && log.contains("0 error(s), 0 lint(s), 0 of"),
        "{log}"
    );
}

const HANDSHAKE: &str = "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive, UpGrAdE\r\nUpgrade: WebSocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";

#[test]
fn rejects_invalid_handshakes() {
    let dir = project();
    for (field, invalid) in [
        ("GET /", "POST /"),
        ("UpGrAdE", "unrecognized-upgrade"),
        ("WebSocket\r", "WebSocket2\r"),
        ("Version: 13", "Version: 12"),
        ("dGhlIHNhbXBsZSBub25jZQ==", "AA=="),
        ("ZQ==", "Z/=="),
        ("ZQ==", "Z?=="),
    ] {
        let (mut server, addr) = Server::start(&mut run(&dir, "app.bad_upgrade"), &dir);
        let mut conn = TcpStream::connect(addr).unwrap();
        conn.set_read_timeout(Some(TIMEOUT)).unwrap();
        conn.write_all(HANDSHAKE.replace(field, invalid).as_bytes())
            .unwrap();
        let mut response = Vec::new();
        conn.read_to_end(&mut response).unwrap();
        assert!(response.is_empty());
        server.finish(&dir);
    }
}

// Send frames with the HTTP headers to exercise the upgrade's unread buffer.
fn handshake(addr: &str, frames: &[u8]) -> BufReader<TcpStream> {
    let mut wire = HANDSHAKE.as_bytes().to_vec();
    wire.extend_from_slice(frames);
    let mut conn = TcpStream::connect(addr).unwrap();
    conn.set_read_timeout(Some(TIMEOUT)).unwrap();
    conn.write_all(&wire).unwrap();
    let mut reader = BufReader::new(conn);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut head).unwrap(), 0);
    }
    assert!(head.starts_with("HTTP/1.1 101 "));
    assert!(head.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"));
    reader
}

fn masked(first: u8, data: &[u8]) -> Vec<u8> {
    assert!(data.len() <= 125);
    let key = [0x37, 0xfa, 0x21, 0x3d];
    let mut wire = vec![first, 128 | data.len() as u8];
    wire.extend(key);
    wire.extend(data.iter().enumerate().map(|(i, b)| b ^ key[i % 4]));
    wire
}

#[test]
fn fragments_control_frames_and_replay() {
    let dir = project();
    let trace = dir.join("session.trace");
    let (mut server, addr) = Server::start(run(&dir, "app.main").arg("--record").arg(&trace), &dir);
    let frames = [
        masked(1, b"caf\xc3"),
        masked(137, b"ping"),
        masked(128, b"\xa9"),
        masked(138, b"ping"),
        masked(136, &[3, 232]),
    ]
    .concat();
    let mut reader = handshake(&addr, &frames);
    let mut wire = Vec::new();
    reader.read_to_end(&mut wire).unwrap();
    assert_eq!(
        wire,
        b"\x8a\x04ping\x89\x04ping\x81\x05caf\xc3\xa9\x82\x04ping\x88\x02\x03\xe8"
    );
    let live = server.finish(&dir);
    let (mut replay, again) = Server::start(run(&dir, "app.main").arg("--replay").arg(trace), &dir);
    assert_eq!(addr, again);
    assert_eq!(live, replay.finish(&dir));
}

#[test]
fn rejects_invalid_frames_with_the_protocol_close_code() {
    let dir = project();
    for (frame, code) in [
        ([masked(1, b"a"), vec![129, 128]].concat(), 1002),
        (
            [masked(2, b"x"), vec![128, 255, 0, 0, 0, 0, 0, 16, 0, 0]].concat(),
            1009,
        ),
        (vec![129, 0], 1002u16),
        (vec![193, 128], 1002),
        (vec![131, 128], 1002),
        (vec![9, 128], 1002),
        (vec![137, 254], 1002),
        (vec![128, 128], 1002),
        (vec![130, 254, 0, 1], 1002),
        (vec![130, 255, 128, 0, 0, 0, 0, 0, 0, 0], 1002),
        (vec![130, 255, 0, 0, 0, 0, 0, 16, 0, 1], 1009),
        (masked(129, &[255]), 1007),
        (masked(136, &[0]), 1002),
        (masked(136, &[3, 237]), 1002),
        (masked(136, &[3, 232, 255]), 1007),
    ] {
        let (mut server, addr) = Server::start(&mut run(&dir, "app.invalid"), &dir);
        let mut reader = handshake(&addr, &frame);
        let mut response = Vec::new();
        reader.read_to_end(&mut response).unwrap();
        assert_eq!(response[0], 136);
        assert_eq!(response.len(), 2 + response[1] as usize);
        assert_eq!(&response[2..4], &code.to_be_bytes());
        server.finish(&dir);
    }
}

const CLIENT: &str = r#"
import assert from "node:assert/strict";
const [root, url] = process.argv.slice(2);
const { renderHook } = await import(root + "/test/dispatcher.ts");
const { createRiftSocket, useRiftSocket } = await import(root + "/src/index.ts");
async function until(test) {
  const end = Date.now() + 15000;
  while (!test()) {
    assert(Date.now() < end, "client timed out");
    await Bun.sleep(5);
  }
}
const native = new WebSocket(url);
native.binaryType = "arraybuffer";
const received = [];
native.onmessage = event => received.push(event.data);
await until(() => native.readyState === WebSocket.OPEN);
const events = [];
const hook = renderHook(() => useRiftSocket(url, { onMessage: x => events.push(x) }));
await until(() => hook.current.status === "open");
const large = "é".repeat(250);
native.send(JSON.stringify(large));
await until(() => hook.current.lastMessage === large);
hook.current.send({ note: 42 });
await until(() => received.length === 2 && events.length === 2);
assert.deepEqual(received.map(JSON.parse), [large, { note: 42 }]);
assert.deepEqual(events, [large, { note: 42 }]);
const binary = Uint8Array.from({length: 65536}, (_, i) => i % 251);
native.send(binary);
await until(() => received.length === 3);
assert.deepEqual(new Uint8Array(received[2]), binary);
let closed;
native.onclose = event => { closed = event; };
native.close(1000, "done");
await until(() => closed);
assert.equal(closed.code, 1000);
assert.equal(closed.reason, "done");
hook.unmount();

let opens = 0;
let echo;
const socket = createRiftSocket(url, {
  reconnect: true, reconnectDelayMs: 5,
  onStatus: s => { if (s === "open") opens++; },
  onMessage: msg => { echo = msg; },
});
await until(() => opens === 2);
socket.send({ retry: true });
await until(() => echo);
assert.deepEqual(echo, { retry: true });
socket.close();
assert.equal(socket.status, "closed");
"#;

#[test]
fn bun_client_and_react_hook_share_a_room() {
    let dir = project();
    let (mut server, addr) = Server::start(&mut run(&dir, "app.room"), &dir);
    let script = dir.join("client.ts");
    fs::write(&script, CLIENT).unwrap();
    let result = Command::new("bun")
        .arg("--no-install")
        .arg(script)
        .arg(REACT)
        .arg(format!("ws://{addr}"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    server.finish(&dir);
}

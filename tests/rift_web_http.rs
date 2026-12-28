//! Check HTTP framing through a real TCP peer and through offline replay.

mod common;

use common::TestDir;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const PACKAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-web");
const HTTP: &str = include_str!("../packages/rift-web/web_http.rift");
const TIMEOUT: Duration = Duration::from_secs(15);

const APP: &str = r#"module app
import web_http

function config() -> web_http.ServeConfig {
  return web_http.ServeConfig { host: "127.0.0.1", port: 0, read_timeout_ms: 3000, max_body_bytes: 8, max_keep_alive: 2 }
}

function route(req: web_http.Request) -> web_http.Response {
  if req.path == "/events" { return web_http.sse_response(web_http.sse_event("note", "one\ntwo")) }
  if req.path == "/login" {
    return web_http.with_cookie(web_http.with_cookie(web_http.no_content(), web_http.cookie_header("sid", "abc", "/", true, "Lax", None, false)), "v=2")
  }
  if req.path == "/json" {
    return match web_http.body_json(req) {
      Ok(value) => web_http.json_response(200, value)
      Err(e) => web_http.bad_request(e)
    }
  }
  match web_http.match_route(req, "POST", "/tenants/:tenant/notes/:id") {
    Some(r) => {
      const info = map_get_or<Text, Text>(r.params, "tenant", "") + "/" + map_get_or<Text, Text>(r.params, "id", "") +
        "|" + r.raw_query + "|" + map_get_or<Text, Text>(r.query, "q", "") + "|" + map_get_or<Text, Text>(r.cookies, "sid", "") +
        "|" + map_get_or<Text, Text>(r.cookies, "v", "")
      return web_http.with_header(web_http.bytes_response(200, "application/octet-stream", r.body), "X-Info", info)
    }
    None => return web_http.not_found("missing")
  }
}

function main() -> Result<Unit, Text>
effects { net, clock, io, ffi, fs, env, random }
{
  const cfg = config()
  const listener = net_listen(cfg.host + ":" + text_of_int(cfg.port))?
  print(net_listener_address(listener))
  const stop = channel<Unit>(1)
  const handle = fn(req: web_http.Request) -> web_http.Response effects { io } {
    if req.path == "/stop" {
      print("stop")
      send<Unit>(stop, ())
      return web_http.no_content()
    }
    return route(req)
  }
  web_http.serve_on(listener, cfg, stop, handle)
  print("drained")
  return Ok(())
}

function custom() -> Result<Unit, Text>
effects { net, clock, io }
{
  const listener = net_listen("127.0.0.1:0")?
  print(net_listener_address(listener))
  const conn = net_accept(listener)?
  for i in list_range(0, 2) {
    match web_http.read_request(conn, config()) {
      Ok(req) => { web_http.write_response(conn, route(req), i == 0)? }
      Err(n) => { return Err(text_of_int(n)) }
    }
  }
  net_close(conn)
  net_close_listener(listener)
  return Ok(())
}
"#;

fn rift() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rift"))
}

#[test]
fn package_checks_without_lints_or_failed_examples() {
    let output = rift().args(["check", PACKAGE]).output().unwrap();
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success(), "{report}");
    assert!(report.contains("0 error(s), 0 lint(s), 0 of"), "{report}");
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Process {
    fn finish(&mut self) {
        let start = Instant::now();
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                assert!(status.success(), "rift exited with {status}");
                return;
            }
            assert!(start.elapsed() < TIMEOUT, "server did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn launch(command: &mut Command) -> (Process, String, std::thread::JoinHandle<String>) {
    let mut process = Process(command.stdout(Stdio::piped()).spawn().unwrap());
    let stdout = process.0.stdout.take().unwrap();
    let (send, recv) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut input = BufReader::new(stdout);
        let mut lines = String::new();
        input.read_line(&mut lines).unwrap();
        send.send(lines.trim().to_owned()).unwrap();
        input.read_to_string(&mut lines).unwrap();
        lines
    });
    let address = recv.recv_timeout(TIMEOUT).unwrap();
    assert!(!address.is_empty(), "server exited before listen");
    (process, address, reader)
}

struct Client(BufReader<TcpStream>);

impl Client {
    fn new(address: &str) -> Self {
        let conn = TcpStream::connect_timeout(&address.parse().unwrap(), TIMEOUT).unwrap();
        conn.set_read_timeout(Some(TIMEOUT)).unwrap();
        conn.set_write_timeout(Some(TIMEOUT)).unwrap();
        Self(BufReader::new(conn))
    }

    fn send(&mut self, data: &[u8]) {
        self.0.get_mut().write_all(data).unwrap();
    }

    fn response(&mut self, status: u16) -> (Vec<String>, Vec<u8>) {
        let mut line = String::new();
        self.0.read_line(&mut line).unwrap();
        assert!(line.starts_with(&format!("HTTP/1.1 {status} ")), "{line:?}");
        let mut headers = Vec::new();
        loop {
            line.clear();
            assert_ne!(self.0.read_line(&mut line).unwrap(), 0, "partial headers");
            if line == "\r\n" {
                break;
            }
            headers.push(line.strip_suffix("\r\n").unwrap().to_owned());
        }
        let mut body = Vec::new();
        if status != 204 {
            let n = headers
                .iter()
                .find_map(|s| s.strip_prefix("Content-Length: "))
                .unwrap()
                .parse()
                .unwrap();
            body.resize(n, 0);
            self.0.read_exact(&mut body).unwrap();
        }
        (headers, body)
    }

    fn closed(&mut self) {
        assert_eq!(self.0.read(&mut [0]).unwrap(), 0);
    }
}

/// The server in `dir` as `rift run` runs it and, where compiled programs have sockets,
/// compiled.
fn servers(dir: &TestDir) -> Vec<Command> {
    let mut interpreted = rift();
    interpreted.arg("run").arg(&**dir);
    let mut all = vec![interpreted];
    if cfg!(unix) {
        let exe = dir.join("server");
        let mut build = rift();
        build.arg("build").arg("--aot-c").arg(&**dir).arg("-o");
        let built = build.arg(&exe).output().unwrap();
        assert!(built.status.success(), "{built:?}");
        all.push(Command::new(exe));
    }
    all
}

#[test]
fn live_connections_and_offline_replay() {
    let dir = TestDir::with_files("http-server", &[("app.rift", APP), ("web_http.rift", HTTP)]);
    let trace = dir.join("server.trace");
    let command = || {
        let mut cmd = rift();
        cmd.arg("run").arg(&*dir);
        cmd
    };
    let (mut server, addr, output) = launch(command().arg("--record").arg(&trace));
    exchange(&addr);
    server.finish();
    let live = output.join().unwrap();
    assert_eq!(live, format!("{addr}\nstop\ndrained\n"));

    let (mut replay, replay_addr, recorded) = launch(command().arg("--replay").arg(&trace));
    assert_eq!(replay_addr, addr);
    replay.finish();
    assert_eq!(recorded.join().unwrap(), live);
}

/// Clients that are slow, wrong, idle, and send more than one message at a time, the last
/// of which stops the server.
fn exchange(addr: &str) {
    let mut slow = Client::new(addr);
    slow.send(b"GET /events HTTP/1.1\r\nHost: loopback\r\n");
    let mut client = Client::new(addr);
    client.send(b"GET /login HTTP/1.1\r\nHost: loopback\r\n\r\n");
    let (headers, _) = client.response(204);
    assert!(headers.contains(&"Connection: keep-alive".into()));
    let cookies: Vec<_> = headers
        .iter()
        .filter_map(|s| s.strip_prefix("Set-Cookie: "))
        .collect();
    assert_eq!(cookies, ["sid=abc; Path=/; HttpOnly; SameSite=Lax", "v=2"]);
    let pairs = cookies
        .iter()
        .map(|s| s.split(';').next().unwrap())
        .collect::<Vec<_>>()
        .join("; ");
    client.send(format!("POST /tenants/a%2Fb/notes/42?q=a+%2B HTTP/1.1\r\nHost: loopback\r\nCookie: {pairs}\r\ntRaNsFeR-EnCoDiNg: Chunked\r\n\r\n").as_bytes());
    client.send(b"2;tag=x\r\n\x00\xff\r\n3\r\nabc\r\n0\r\nX-End: done\r\n\r\n");
    let (headers, body) = client.response(200);
    assert!(headers.contains(&"x-info: a/b/42|q=a+%2B|a +|abc|2".into()));
    assert!(headers.contains(&"Connection: close".into()));
    assert_eq!(body, b"\x00\xffabc");
    client.closed();

    slow.send(b"Connection: upgrade, CLOSE\r\n\r\n");
    let (headers, body) = slow.response(200);
    assert!(headers.contains(&"content-type: text/event-stream".into()));
    assert_eq!(body, b"event: note\ndata: one\ndata: two\n\n");
    slow.closed();

    for (framing, status) in [
        ("Content-Length: 9\r\n\r\n", 413),
        ("Content-Length: 99999999999999999999999999\r\n\r\n", 413),
        ("Transfer-Encoding: chunked\r\n\r\n5\r\n12345\r\n4\r\n", 413),
        (
            "Content-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n",
            400,
        ),
        ("Content-Length: 1\r\nContent-Length: 2\r\n\r\n", 400),
        ("Transfer-Encoding: chunked\r\n\r\nx\r\n", 400),
    ] {
        let mut peer = Client::new(addr);
        peer.send(format!("POST / HTTP/1.1\r\nHost: h\r\n{framing}").as_bytes());
        peer.response(status);
        peer.closed();
    }

    let mut partial = Client::new(addr);
    partial.send(b"POST /json HTTP/1.1\r\nHost: h\r\nContent-Length: 2\r\n\r\n1");
    partial.response(408);
    partial.closed();

    let mut idle = Client::new(addr);
    idle.send(b"GET /login HTTP/1.1\r\nHost: h\r\n\r\n");
    idle.response(204);
    let mut pipeline = Client::new(addr);
    pipeline.send(b"POST /json HTTP/1.1\r\nHost: h\r\nContent-Length: 4\r\n\r\ntrueGET /stop HTTP/1.1\r\nHost: h\r\n\r\n");
    assert_eq!(pipeline.response(200).1, b"true");
    pipeline.response(204);
    pipeline.closed();
    idle.closed();
}

#[test]
fn a_compiled_server_answers_as_the_interpreter_does() {
    let dir = TestDir::with_files(
        "http-compiled",
        &[("app.rift", APP), ("web_http.rift", HTTP)],
    );
    for mut command in servers(&dir).into_iter().skip(1) {
        let (mut server, addr, output) = launch(&mut command);
        exchange(&addr);
        server.finish();
        assert_eq!(output.join().unwrap(), format!("{addr}\nstop\ndrained\n"));
    }
}

/// Idle connections past the four tasks that once served them all. The read timeout is an
/// hour, so a request that waits for one of them to end fails the test.
#[test]
fn idle_connections_do_not_hold_up_a_request() {
    let app = APP.replace("read_timeout_ms: 3000", "read_timeout_ms: 3600000");
    let dir = TestDir::with_files("http-idle", &[("app.rift", &app), ("web_http.rift", HTTP)]);
    for mut command in servers(&dir) {
        let (mut server, addr, output) = launch(&mut command);
        let mut idle: Vec<Client> = (0..40).map(|_| Client::new(&addr)).collect();
        for client in &mut idle[..20] {
            client.send(b"GET /missing HTTP/1.1\r\nHost: h\r\n\r\n");
            client.response(404);
        }
        let mut client = Client::new(&addr);
        client.send(b"GET /stop HTTP/1.1\r\nHost: h\r\n\r\n");
        client.response(204);
        for client in &mut idle {
            client.closed();
        }
        server.finish();
        assert_eq!(output.join().unwrap(), format!("{addr}\nstop\ndrained\n"));
    }
}

/// With room for two, a third client is answered when one of them leaves, and the server
/// stops while it is full.
#[test]
fn a_connection_past_the_limit_waits_until_another_closes() {
    let http = HTTP.replace(
        "most_connections() -> I64 => 512",
        "most_connections() -> I64 => 2",
    );
    assert_ne!(http, HTTP);
    let app = APP.replace("read_timeout_ms: 3000", "read_timeout_ms: 3600000");
    let dir = TestDir::with_files("http-full", &[("app.rift", &app), ("web_http.rift", &http)]);
    for mut command in servers(&dir) {
        let (mut server, addr, output) = launch(&mut command);
        let request = |path: &str| {
            let mut client = Client::new(&addr);
            client.send(format!("GET {path} HTTP/1.1\r\nHost: h\r\n\r\n").as_bytes());
            client
        };
        for _ in 0..5 {
            let (mut first, mut second) = (request("/missing"), request("/missing"));
            first.response(404);
            second.response(404);
            let mut third = request("/missing");
            drop(first);
            third.response(404);
        }
        let mut idle = request("/missing");
        idle.response(404);
        let mut last = request("/stop");
        last.response(204);
        idle.closed();
        server.finish();
        assert_eq!(output.join().unwrap(), format!("{addr}\nstop\ndrained\n"));
    }
}

#[test]
fn custom_loop_reads_one_message_at_a_time() {
    let dir = TestDir::with_files("http-custom", &[("app.rift", APP), ("web_http.rift", HTTP)]);
    let (mut server, addr, output) =
        launch(rift().arg("run").arg(&*dir).args(["--entry", "app.custom"]));
    let mut client = Client::new(&addr);
    client.send(b"POST /json HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n1\r\n1\r\n0\r\n\r\nGET /missing HTTP/1.1\r\nHost: h\r\n\r\n");
    assert_eq!(client.response(200).1, b"1");
    assert_eq!(client.response(404).1, b"missing");
    client.closed();
    server.finish();
    assert_eq!(output.join().unwrap(), format!("{addr}\n"));
}

#[test]
fn https_client_and_server_replay_without_certificates() {
    let app = APP.replace(
        "web_http.serve_on(listener, cfg",
        r#"web_http.serve_tls_on(listener, "cert.pem", "key.pem", cfg"#,
    );
    let dir = TestDir::with_files(
        "https-server",
        &[("app.rift", &app), ("web_http.rift", HTTP)],
    );
    let cert = Command::new("openssl")
        .current_dir(&*dir)
        .args([
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=localhost",
            "-addext",
            "subjectAltName=DNS:localhost",
            "-keyout",
            "key.pem",
            "-out",
            "cert.pem",
        ])
        .output()
        .unwrap();
    assert!(
        cert.status.success(),
        "{}",
        String::from_utf8_lossy(&cert.stderr)
    );
    let command = || {
        let mut cmd = rift();
        cmd.current_dir(&*dir).arg("run").arg(&*dir);
        cmd
    };
    let trace = dir.join("server.trace");
    let (mut server, addr, output) = launch(command().arg("--record").arg(&trace));
    let client = TestDir::with_files("https-client", &[("client.rift", &r#"module client

function main() -> Result<Unit, Text>
effects { net, fs, clock, io }
{
  const conn = tls_connect_with_ca("ADDRESS", "localhost", "cert.pem")?
  net_write(conn, b"GET /stop HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?
  var data = b""
  while true {
    const part = net_read_within(conn, 4096, 3000)?
    if part == b"" { break }
    data = bytes_concat(data, part)
    if bytes_find(data, b"\r\n\r\n", 0) != None { break }
  }
  net_close(conn)
  const response = text_of_bytes_lossy(data)
  if !text_starts_with(response, "HTTP/1.1 204 ") || !text_ends_with(response, "\r\n\r\n") { return Err(response) }
  print("HTTPS 204")
  return Ok(())
}
"#.replace("ADDRESS", &addr))]);
    let call = |flag: &str| {
        let out = rift()
            .current_dir(&*dir)
            .arg("run")
            .arg(&*client)
            .arg(flag)
            .arg(client.join("client.trace"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let response = call("--record");
    assert!(response.contains("HTTPS 204"), "{response}");
    server.finish();
    let live = output.join().unwrap();
    assert_eq!(live, format!("{addr}\nstop\ndrained\n"));
    for file in ["cert.pem", "key.pem"] {
        std::fs::remove_file(dir.join(file)).unwrap();
    }
    assert_eq!(call("--replay"), response);
    let (mut replay, replay_addr, recorded) = launch(command().arg("--replay").arg(&trace));
    assert_eq!(replay_addr, addr);
    replay.finish();
    assert_eq!(recorded.join().unwrap(), live);
}

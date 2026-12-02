//! Exercise the starter kit through its CLI and its HTTP interface.

mod common;

use common::TestDir;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const WEB: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/web");
const LIMIT: Duration = Duration::from_secs(20);
const ALPHA: &str = "Authorization: Bearer apple\r\n";
const BETA: &str = "Authorization: Bearer berry\r\n";
const ADMIN: &str = "Authorization: Bearer stop\r\n";

fn rift() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rift"))
}

#[test]
fn examples_laws_and_auth_proofs_pass() {
    let check = rift().args(["check", WEB]).output().unwrap();
    assert!(check.status.success(), "{check:?}");
    let report = String::from_utf8(check.stdout).unwrap();
    assert!(report.contains("0 error(s), 0 lint(s)"), "{report}");
    let stops = rift()
        .arg("stops")
        .arg(Path::new(WEB).join("auth.rift"))
        .output()
        .unwrap();
    assert!(stops.status.success(), "{stops:?}");
    let proof = String::from_utf8(stops.stdout).unwrap();
    assert!(
        proof
            .lines()
            .any(|line| line.starts_with("stops: ") && line.ends_with("0 open, 0 fail")),
        "{proof}"
    );
}

// A failed assertion must also stop a server that still waits for a client.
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
            assert!(start.elapsed() < LIMIT, "rift did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn connect(address: &str) -> TcpStream {
    let stream = TcpStream::connect_timeout(&address.parse().unwrap(), LIMIT).unwrap();
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    stream.set_write_timeout(Some(LIMIT)).unwrap();
    stream
}

fn response(mut stream: TcpStream) -> (u16, String) {
    stream.shutdown(Shutdown::Write).unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").expect("complete HTTP response");
    let status = head.strip_prefix("HTTP/1.1 ").unwrap()[..3]
        .parse()
        .unwrap();
    assert!(head.lines().any(|s| s == "Connection: close"));
    assert!(head.lines().any(|s| s == "Content-Type: application/json"));
    assert!(
        head.lines()
            .any(|s| s == format!("Content-Length: {}", body.len()))
    );
    (status, body.to_owned())
}

fn request(address: &str, method: &str, path: &str, headers: &str, body: &str) -> (u16, String) {
    let mut stream = connect(address);
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    response(stream)
}

#[test]
fn live_transactions_and_offline_replay() {
    let temp = TestDir::new("web");
    let trace = temp.join("flow.trace");
    let address = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    let mut server = Process(
        rift()
            .args(["run", WEB, "--record"])
            .arg(&trace)
            .args(["--", &address, "3000"])
            .env("WEB_ALPHA_TOKEN", "apple")
            .env("WEB_BETA_TOKEN", "berry")
            .env("WEB_SHUTDOWN_TOKEN", "stop")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stdout = server.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let output = std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        tx.send(first.clone()).unwrap();
        reader.read_to_string(&mut first).unwrap();
        first
    });
    assert_eq!(rx.recv_timeout(LIMIT).unwrap().trim(), address);
    let call = |method: &str, path: &str, headers: &str, body: &str| {
        request(&address, method, path, headers, body)
    };
    // Keep the first request incomplete until the second request has a reply.
    let mut slow = connect(&address);
    slow.write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\n")
        .unwrap();
    assert_eq!(call("GET", "/health", "", ""), (200, "\"ok\"".into()));
    slow.write_all(b"\r\n").unwrap();
    assert_eq!(response(slow).0, 200);

    assert_eq!(call("POST", "/accounts", "", "{}").0, 401);
    assert_eq!(
        call("GET", "/accounts", "Authorization: Bearer wrong\r\n", "").0,
        401
    );
    assert_eq!(
        call(
            "GET",
            "/accounts",
            &format!("{ALPHA}X-Tenant: beta\r\n"),
            ""
        )
        .0,
        403
    );
    assert_eq!(call("POST", "/shutdown", ALPHA, "").0, 401);
    let create = |body| call("POST", "/accounts", ALPHA, body).0;
    assert_eq!(create(r#"{"id":"a","balance":10}"#), 201);
    assert_eq!(create(r#"{"id":"b","balance":0}"#), 201);
    assert_eq!(create(r#"{"id":"a","balance":99}"#), 409);
    assert_eq!(create("bad"), 400);
    assert_eq!(call("GET", "/accounts/a", BETA, "").0, 404);
    assert_eq!(call("GET", "/accounts", BETA, "").1, "[]");
    assert_eq!(call("PUT", "/items/sample", ALPHA, r#"{"x":1}"#).0, 200);
    assert_eq!(call("GET", "/items/sample", ALPHA, "").1, r#"{"x":1}"#);
    assert_eq!(call("GET", "/items/sample", BETA, "").0, 404);

    let pay = |amount| {
        request(
            &address,
            "POST",
            "/transfers",
            ALPHA,
            &format!(r#"{{"from":"a","to":"b","amount":{amount}}}"#),
        )
        .0
    };
    assert_eq!(pay(0), 400);
    assert_eq!(pay(11), 422);
    // Only one of two debits can spend the same seven units.
    let mut statuses = std::thread::scope(|s| {
        let pending = s.spawn(|| pay(7));
        [pay(7), pending.join().unwrap()]
    });
    statuses.sort();
    assert_eq!(statuses, [200, 422]);
    assert_eq!(
        call("GET", "/accounts/a", ALPHA, "").1,
        r#"{"id":"a","balance":3}"#
    );
    assert_eq!(
        call("GET", "/accounts", ALPHA, "").1,
        r#"[{"id":"a","balance":3},{"id":"b","balance":7}]"#
    );
    assert_eq!(call("GET", "/missing", "", "").0, 404);
    assert_eq!(call("GET", "/health", "Content-Length: 1\r\n", "").0, 400);
    let mut idle = connect(&address);
    idle.write_all(b"POST /accounts HTTP/1.1\r\nHost: localhost\r\nContent-Length: 7\r\n\r\nx")
        .unwrap();
    let mut timeout = String::new();
    idle.read_to_string(&mut timeout).unwrap();
    assert!(timeout.starts_with("HTTP/1.1 408 "), "{timeout}");
    assert_eq!(call("POST", "/shutdown", ADMIN, "").0, 200);
    server.finish();
    let live = output.join().unwrap();
    assert_eq!(live, format!("{address}\nstopped\n"));

    // Occupy the recorded address. Replay must finish without a live listener or client.
    let guard = TcpListener::bind(&address).unwrap();
    let mut replay = Process(
        rift()
            .args(["run", WEB, "--replay"])
            .arg(&trace)
            .env_remove("WEB_ALPHA_TOKEN")
            .env_remove("WEB_BETA_TOKEN")
            .env_remove("WEB_SHUTDOWN_TOKEN")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    replay.finish();
    let mut recorded = String::new();
    replay
        .0
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut recorded)
        .unwrap();
    assert_eq!(recorded, live);
    guard.set_nonblocking(true).unwrap();
    assert_eq!(
        guard.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

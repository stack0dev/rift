//! The showcase service of `docs/showcase.md` (plan 088): `examples/kv`, a key-value
//! service over HTTP/1.1 with a bug in `/transfer`, `examples/kv_fixed`, the same
//! service with the bug fixed, and `examples/kv_load`, a load client, all in Rift.
//!
//! Each test starts the `rift` binary on `127.0.0.1:0` and talks to it with a client
//! written here. The mode is `RIFT_NATIVE`'s unless a test names one. A recording of a
//! run of `kv` that broke an invariant replays in this process, with no socket opened.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use common::TestDir;
use common::modes::workspace;

use rift::host::{ReplayHost, read_trace};
use rift::vm::{self, Limits, Native};

static SERIAL: Mutex<()> = Mutex::new(());

/// Holds the other tests of this file back while it lives: the test of the bug needs
/// the machine's threads for the race to happen, and the others start hundreds of
/// connections.
fn serial() -> (MutexGuard<'static, ()>, common::Bound) {
    let s = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    enough_descriptors();
    // No test of the file waits for ever (`common::Bound`).
    (
        s,
        common::Bound::new("the end of the test", common::TEST_BOUND),
    )
}

/// Lets this process, and the `rift` processes it starts, open 200 connections and
/// more: both ends of each are on this machine.
fn enough_descriptors() {
    // SAFETY: `rlimit` is two integers, which `getrlimit` writes.
    let mut r: libc::rlimit = unsafe { std::mem::zeroed() };
    // SAFETY: `r` is a valid place for `getrlimit` to write.
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) }, 0);
    let want: libc::rlim_t = 4096;
    if r.rlim_cur < want {
        r.rlim_cur = want.min(r.rlim_max);
        // SAFETY: `r` is a valid limit to read.
        unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &r) };
    }
}

fn example(name: &str) -> String {
    format!("{}/examples/{name}", env!("CARGO_MANIFEST_DIR"))
}

/// A run of the service through the `rift` binary. Dropping it kills the process if it
/// still runs, so a failed test leaves no server behind.
struct Service {
    child: Child,
    address: String,
    lines: mpsc::Receiver<String>,
    stderr: Option<std::thread::JoinHandle<String>>,
}

impl Service {
    /// Starts `rift run examples/DIR` on `127.0.0.1:0` with `tasks` threads, in `mode`
    /// when one is given, recording to `record` when one is given, and waits for the
    /// address it prints.
    fn start(dir: &str, tasks: usize, mode: Option<&str>, record: Option<&Path>) -> Service {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rift"));
        cmd.arg("run").arg(example(dir));
        if let Some(path) = record {
            cmd.arg("--record").arg(path);
        }
        cmd.args(["--tasks", &tasks.to_string(), "--", "127.0.0.1:0"]);
        if let Some(mode) = mode {
            cmd.env("RIFT_NATIVE", mode);
        }
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in out.lines() {
                if send.send(line.unwrap()).is_err() {
                    return;
                }
            }
        });
        let mut err = child.stderr.take().unwrap();
        let stderr = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = err.read_to_string(&mut text);
            text
        });
        let address = match lines.recv_timeout(Duration::from_secs(60)) {
            Ok(a) => a,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{dir}: no address: {}", stderr.join().unwrap());
            }
        };
        Service {
            child,
            address,
            lines,
            stderr: Some(stderr),
        }
    }

    /// Sends `POST /shutdown` and waits up to 60 seconds for the run to end: its exit
    /// status, the lines it printed after the address, and its standard error.
    fn stop(mut self) -> (ExitStatus, Vec<String>, String) {
        let mut c = Client::new(&self.address);
        let a = c.call("POST", "/shutdown", b"");
        assert_eq!(a.status, 204, "shutdown");
        assert_eq!(a.header("connection"), Some("close"));
        assert!(c.closed(), "the connection of the shutdown is closed");
        let start = Instant::now();
        let status = loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                break s;
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "the service did not end after /shutdown"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let stderr = self.stderr.take().unwrap().join().unwrap();
        let mut lines = Vec::new();
        while let Ok(l) = self.lines.recv_timeout(Duration::from_secs(10)) {
            lines.push(l);
        }
        (status, lines, stderr)
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// An answer as the client read it.
#[derive(Debug)]
struct Answer {
    status: u16,
    head: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        (self.headers.iter())
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn text(&self) -> String {
        String::from_utf8(self.body.clone()).unwrap()
    }
}

/// One connection to the service, kept alive between requests.
struct Client {
    s: TcpStream,
    buf: Vec<u8>,
}

impl Client {
    fn new(address: &str) -> Client {
        // The service is a child process, which `Service`'s drop kills when this panics.
        let s = common::connect_patiently(address)
            .unwrap_or_else(|e| panic!("cannot connect to {address}: {e}"));
        s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        s.set_nodelay(true).unwrap();
        Client { s, buf: Vec::new() }
    }

    fn send(&mut self, bytes: &[u8]) {
        self.s.write_all(bytes).unwrap();
    }

    /// Reads more bytes into the buffer: false at the end of the stream.
    fn fill(&mut self) -> bool {
        let mut chunk = [0u8; 65536];
        match self.s.read(&mut chunk) {
            Ok(0) => false,
            Ok(n) => {
                self.buf.extend_from_slice(&chunk[..n]);
                true
            }
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => false,
            Err(e) => panic!("read: {e}"),
        }
    }

    /// Reads one answer: a head, and a body of `Content-Length` bytes, none without one.
    fn answer(&mut self) -> Answer {
        let end = loop {
            if let Some(i) = self.buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            assert!(self.fill(), "the stream ended before an answer");
        };
        let head = String::from_utf8(self.buf[..end].to_vec()).unwrap();
        let mut lines = head.trim_end().split("\r\n");
        let status_line = lines.next().unwrap();
        assert!(status_line.starts_with("HTTP/1.1 "), "{status_line}");
        let status = status_line[9..12].parse().unwrap();
        let headers: Vec<(String, String)> = lines
            .map(|l| {
                let (n, v) = l.split_once(": ").unwrap();
                (n.to_string(), v.to_string())
            })
            .collect();
        let mut a = Answer {
            status,
            head,
            headers,
            body: Vec::new(),
        };
        let length: usize = a.header("content-length").map_or(0, |v| v.parse().unwrap());
        while self.buf.len() < end + length {
            assert!(self.fill(), "the stream ended in a body");
        }
        a.body = self.buf[end..end + length].to_vec();
        self.buf.drain(..end + length);
        a
    }

    fn call(&mut self, method: &str, path: &str, body: &[u8]) -> Answer {
        self.send(&request(method, path, body));
        self.answer()
    }

    /// Whether the service closed the connection, with nothing more sent.
    fn closed(&mut self) -> bool {
        !self.fill() && self.buf.is_empty()
    }
}

/// The bytes of a request with a `Content-Length` when it has a body or is a `PUT`.
fn request(method: &str, path: &str, body: &[u8]) -> Vec<u8> {
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: kv\r\n");
    if !body.is_empty() || method == "PUT" {
        head += &format!("Content-Length: {}\r\n", body.len());
    }
    head += "\r\n";
    let mut out = head.into_bytes();
    out.extend_from_slice(body);
    out
}

/// Checks that the service ended well: status 0, nothing on standard error, and the
/// last line it printed.
fn ended_well(stopped: (ExitStatus, Vec<String>, String), what: &str) {
    let (status, lines, stderr) = stopped;
    assert!(status.success(), "{what}: {status}: {stderr}");
    assert_eq!(stderr, "", "{what}");
    let last = lines.last().map(String::as_str).unwrap_or("");
    assert!(last.starts_with("stopped after "), "{what}: {lines:?}");
}

#[test]
fn every_route_answers_with_its_status_headers_and_body() {
    let _s = serial();
    let s = Service::start("kv_fixed", 8, None, None);
    let mut c = Client::new(&s.address);

    let a = c.call("PUT", "/kv/a%20b", b"hello");
    assert_eq!(a.head, "HTTP/1.1 204 No Content\r\n\r\n");
    let a = c.call("GET", "/kv/a%20b", b"");
    assert_eq!(a.head, "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n");
    assert_eq!(a.body, b"hello");
    let binary: Vec<u8> = (0..=255).collect();
    assert_eq!(c.call("PUT", "/kv/bin", &binary).status, 204);
    assert_eq!(c.call("GET", "/kv/bin", b"").body, binary);
    let a = c.call("GET", "/kv/missing", b"");
    assert_eq!(
        a.head,
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n"
    );
    assert_eq!(c.call("DELETE", "/kv/a%20b", b"").status, 204);
    assert_eq!(c.call("DELETE", "/kv/a%20b", b"").status, 404);
    assert_eq!(c.call("GET", "/kv/a%20b", b"").status, 404);

    let a = c.call("GET", "/counter/x", b"");
    assert_eq!((a.status, a.text()), (200, "0".into()));
    assert_eq!(c.call("POST", "/counter/x/add?n=5", b"").text(), "5");
    assert_eq!(c.call("POST", "/counter/x/add?n=-2", b"").text(), "3");
    assert_eq!(c.call("POST", "/transfer?from=x&to=y&n=2", b"").status, 204);
    let a = c.call("POST", "/transfer?from=x&to=y&n=5", b"");
    assert_eq!(a.head, "HTTP/1.1 409 Conflict\r\nContent-Length: 0\r\n\r\n");
    assert_eq!(c.call("GET", "/counter/x", b"").text(), "1");
    assert_eq!(c.call("GET", "/counter/y", b"").text(), "2");
    assert_eq!(c.call("GET", "/sum", b"").text(), "3");
    assert_eq!(c.call("POST", "/transfer?from=x&to=y&n=0", b"").status, 400);
    assert_eq!(c.call("POST", "/transfer?from=x&n=1", b"").status, 400);

    for (method, path) in [
        ("GET", "/"),
        ("GET", "/nothing"),
        ("POST", "/kv/a"),
        ("GET", "/transfer"),
        ("POST", "/sum"),
        ("GET", "/counter/x/add"),
        ("GET", "/kv/a/b"),
        ("GET", "/shutdown"),
    ] {
        let a = c.call(method, path, b"");
        assert_eq!(a.status, 404, "{method} {path}");
        assert_eq!(a.header("connection"), None, "{method} {path}");
    }

    // `Connection: close`, and HTTP/1.0 without `keep-alive`, close after the answer.
    c.send(b"GET /sum HTTP/1.1\r\nConnection: close\r\n\r\n");
    let a = c.answer();
    assert_eq!(a.text(), "3");
    assert_eq!(a.header("connection"), Some("close"));
    assert!(c.closed());
    let mut c = Client::new(&s.address);
    c.send(b"GET /sum HTTP/1.0\r\n\r\n");
    assert_eq!(c.answer().header("connection"), Some("close"));
    assert!(c.closed());
    let mut c = Client::new(&s.address);
    c.send(b"GET /sum HTTP/1.0\r\nConnection: keep-alive\r\n\r\n");
    assert_eq!(c.answer().header("connection"), None);
    assert_eq!(c.call("GET", "/sum", b"").text(), "3");
    drop(c);

    ended_well(s.stop(), "kv_fixed");
}

#[test]
fn a_request_split_at_any_byte_two_in_one_write_and_a_late_body_parse_the_same() {
    let _s = serial();
    let s = Service::start("kv_fixed", 8, None, None);
    let mut c = Client::new(&s.address);

    // One byte per write.
    for b in request("PUT", "/kv/split", b"one byte at a time") {
        c.send(&[b]);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(c.answer().status, 204);
    assert_eq!(c.call("GET", "/kv/split", b"").body, b"one byte at a time");

    // Two parts, split at each byte of the request in turn.
    let whole = request("PUT", "/kv/k%41?x=1", b"value");
    for at in 0..=whole.len() {
        c.send(&whole[..at]);
        std::thread::sleep(Duration::from_millis(2));
        c.send(&whole[at..]);
        assert_eq!(c.answer().status, 204, "split at {at}");
    }
    assert_eq!(c.call("GET", "/kv/kA", b"").body, b"value");

    // Two requests in one write, and a third cut after its head.
    let mut two = request("POST", "/counter/n/add?n=4", b"");
    two.extend(request("GET", "/counter/n", b""));
    two.extend(b"PUT /kv/late HTTP/1.1\r\nContent-Length: 4\r\n\r\n");
    c.send(&two);
    assert_eq!(c.answer().text(), "4");
    assert_eq!(c.answer().text(), "4");
    // The body of the third arrives late.
    std::thread::sleep(Duration::from_millis(200));
    c.send(b"la");
    std::thread::sleep(Duration::from_millis(200));
    c.send(b"te");
    assert_eq!(c.answer().status, 204);
    assert_eq!(c.call("GET", "/kv/late", b"").body, b"late");
    drop(c);

    ended_well(s.stop(), "kv_fixed");
}

#[test]
fn hostile_input_gets_a_4xx_or_a_501_and_the_service_keeps_serving() {
    let _s = serial();
    let s = Service::start("kv_fixed", 8, None, None);
    let mut big = b"GET / HTTP/1.1\r\nX: ".to_vec();
    big.extend(std::iter::repeat_n(b'a', 1 << 20));
    big.extend(b"\r\n\r\n");
    let mut unterminated = b"GET /".to_vec();
    unterminated.extend(std::iter::repeat_n(b'a', 20000));
    let cases: Vec<(&str, Vec<u8>, u16)> = vec![
        ("a header line of 1 MB", big, 413),
        ("a head of 20 KB with no end", unterminated, 413),
        (
            "Content-Length: -1",
            b"PUT /kv/a HTTP/1.1\r\nContent-Length: -1\r\n\r\n".to_vec(),
            400,
        ),
        (
            "Content-Length: 99999999999999999999",
            b"PUT /kv/a HTTP/1.1\r\nContent-Length: 99999999999999999999\r\n\r\n".to_vec(),
            413,
        ),
        (
            "a body above 1 MB",
            b"PUT /kv/a HTTP/1.1\r\nContent-Length: 1048577\r\n\r\n".to_vec(),
            413,
        ),
        (
            "two lengths",
            b"PUT /kv/a HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab".to_vec(),
            400,
        ),
        (
            "bytes that are not UTF-8 in the path",
            b"GET /kv/\xff\xfe HTTP/1.1\r\n\r\n".to_vec(),
            400,
        ),
        (
            "a control byte in a header",
            b"GET /sum HTTP/1.1\r\nX: a\x01b\r\n\r\n".to_vec(),
            400,
        ),
        ("not a request", b"hello\r\n\r\n".to_vec(), 400),
        (
            "a bare line feed",
            b"GET /sum HTTP/1.1\n\n\r\n\r\n".to_vec(),
            400,
        ),
        (
            "chunked transfer encoding",
            b"POST /kv/a HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n".to_vec(),
            501,
        ),
    ];
    // A head the reader refuses: the next request cannot be found, so the service
    // answers and closes the connection.
    for (what, bytes, want) in cases {
        let mut c = Client::new(&s.address);
        // The server can answer and close before the last write completes.
        // Even then, require the full response and EOF below.
        if let Err(error) = c.s.write_all(&bytes) {
            use std::io::ErrorKind::{BrokenPipe, ConnectionReset};
            assert!(
                matches!(error.kind(), BrokenPipe | ConnectionReset),
                "{what}: write: {error}"
            );
        }
        let a = c.answer();
        assert_eq!(a.status, want, "{what}");
        assert_eq!(a.header("connection"), Some("close"), "{what}");
        let _ = c.s.shutdown(std::net::Shutdown::Write);
        assert!(c.closed(), "{what}: the service closes the connection");
    }
    // A request with a wrong key, name, or number: the connection goes on.
    let wrong: Vec<(&str, Vec<u8>, u16)> = vec![
        ("a key with %zz", request("GET", "/kv/a%zz", b""), 400),
        ("a key with %ff", request("GET", "/kv/%ff", b""), 400),
        ("an empty key", request("GET", "/kv/", b""), 400),
        (
            "a number that overflows I64",
            request("POST", "/counter/x/add?n=9223372036854775808", b""),
            400,
        ),
        (
            "a number that is not a number",
            request("POST", "/transfer?from=a&to=b&n=1e3", b""),
            400,
        ),
        (
            "a counter name with %zz",
            request("GET", "/counter/%zz", b""),
            400,
        ),
    ];
    let mut c = Client::new(&s.address);
    for (what, bytes, want) in wrong {
        c.send(&bytes);
        let a = c.answer();
        assert_eq!(a.status, want, "{what}");
        assert_eq!(a.header("connection"), None, "{what}");
        assert_eq!(c.call("GET", "/sum", b"").status, 200, "after {what}");
    }
    drop(c);
    // Numbers that do not fit after an add are refused, and nothing changes.
    let mut c = Client::new(&s.address);
    let max = i64::MAX.to_string();
    assert_eq!(
        c.call("POST", &format!("/counter/m/add?n={max}"), b"")
            .text(),
        max
    );
    assert_eq!(c.call("POST", "/counter/m/add?n=1", b"").status, 409);
    assert_eq!(c.call("POST", "/counter/o/add?n=1", b"").status, 409);
    assert_eq!(c.call("GET", "/sum", b"").text(), max);
    // The service still serves.
    assert_eq!(c.call("PUT", "/kv/after", b"still here").status, 204);
    assert_eq!(c.call("GET", "/kv/after", b"").body, b"still here");
    drop(c);
    ended_well(s.stop(), "kv_fixed");
}

/// A generator of numbers for the clients of the load (xorshift64).
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

const COUNTERS: [&str; 4] = ["acct0", "acct1", "acct2", "acct3"];

/// One connection of the load: `requests` requests of every route on its own keys and
/// the four shared counters, each answer checked as far as one client can check it.
/// Returns the sum of what it added to counters.
fn client(address: &str, me: u64, requests: usize) -> i64 {
    let mut c = Client::new(address);
    let mut r = Rng(me * 7919 + 1);
    let mut mine: std::collections::HashMap<String, Vec<u8>> = Default::default();
    let mut added = 0;
    for _ in 0..requests {
        let key = format!("c{me}%20k{}", r.below(3));
        let name = COUNTERS[r.below(4) as usize];
        let what = r.below(100);
        if what < 20 {
            let body: Vec<u8> = (0..r.below(40)).map(|_| r.below(256) as u8).collect();
            assert_eq!(c.call("PUT", &format!("/kv/{key}"), &body).status, 204);
            mine.insert(key, body);
        } else if what < 40 {
            let a = c.call("GET", &format!("/kv/{key}"), b"");
            match mine.get(&key) {
                Some(v) => assert_eq!((a.status, &a.body), (200, v), "{key}"),
                None => assert_eq!(a.status, 404, "{key}"),
            }
        } else if what < 45 {
            let want = if mine.remove(&key).is_some() {
                204
            } else {
                404
            };
            assert_eq!(c.call("DELETE", &format!("/kv/{key}"), b"").status, want);
        } else if what < 55 {
            let a = c.call("GET", &format!("/counter/{name}"), b"");
            assert_eq!(a.status, 200);
            assert!(
                a.text().parse::<i64>().unwrap() >= 0,
                "{name}: {}",
                a.text()
            );
        } else if what < 65 {
            let n = r.below(4) as i64;
            let a = c.call("POST", &format!("/counter/{name}/add?n={n}"), b"");
            assert_eq!(a.status, 200);
            assert!(a.text().parse::<i64>().unwrap() >= n);
            added += n;
        } else if what < 95 {
            let to = COUNTERS[r.below(4) as usize];
            let n = 1 + r.below(60);
            let a = c.call("POST", &format!("/transfer?from={name}&to={to}&n={n}"), b"");
            assert!(a.status == 204 || a.status == 409, "{}", a.status);
        } else {
            assert_eq!(c.call("GET", "/sum", b"").status, 200);
        }
    }
    added
}

#[test]
fn two_hundred_connections_of_fifty_mixed_requests_get_right_answers_in_every_mode() {
    let _s = serial();
    for mode in ["off", "tir", "typed"] {
        for tasks in [1, 8] {
            let what = format!("{mode} on {tasks}");
            let s = Service::start("kv_fixed", tasks, Some(mode), None);
            let mut c = Client::new(&s.address);
            for name in COUNTERS {
                assert_eq!(
                    c.call("POST", &format!("/counter/{name}/add?n=100"), b"")
                        .status,
                    200
                );
            }
            drop(c);
            let address = s.address.clone();
            let added: i64 = std::thread::scope(|scope| {
                let clients: Vec<_> = (0..200)
                    .map(|me| {
                        let address = &address;
                        scope.spawn(move || client(address, me, 50))
                    })
                    .collect();
                (clients.into_iter())
                    .map(|t| common::bounded("a client of the service", || t.join()).unwrap())
                    .sum()
            });
            let mut c = Client::new(&s.address);
            let sum: i64 = c.call("GET", "/sum", b"").text().parse().unwrap();
            assert_eq!(sum, 400 + added, "{what}: the sum");
            for name in COUNTERS {
                let n: i64 = c
                    .call("GET", &format!("/counter/{name}"), b"")
                    .text()
                    .parse()
                    .unwrap();
                assert!(n >= 0, "{what}: {name} is {n}");
            }
            drop(c);
            ended_well(s.stop(), &what);
        }
    }
}

#[test]
fn shutdown_ends_the_run_with_status_zero_once_the_open_connections_close() {
    let _s = serial();
    let s = Service::start("kv_fixed", 2, None, None);
    let mut open = Client::new(&s.address);
    assert_eq!(open.call("GET", "/sum", b"").text(), "0");
    let mut c = Client::new(&s.address);
    let a = c.call("POST", "/shutdown", b"");
    assert_eq!(a.status, 204);
    assert!(c.closed());
    // The worker of `open` still serves it.
    assert_eq!(open.call("GET", "/sum", b"").text(), "0");
    drop(open);
    let mut child = s;
    let start = Instant::now();
    let status = loop {
        if let Some(st) = child.child.try_wait().unwrap() {
            break st;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the service did not end"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let stderr = child.stderr.take().unwrap().join().unwrap();
    assert!(status.success(), "{status}: {stderr}");
    assert_eq!(stderr, "");
}

/// Plan 094: a worker reads with a time limit of 30 seconds (`read_limit_ms`), so a
/// client that connects and sends nothing holds its worker, and the shutdown, for that
/// long and no longer.
#[test]
fn shutdown_ends_within_the_read_limit_while_a_client_stays_silent() {
    let _s = serial();
    let mut s = Service::start("kv_fixed", 2, None, None);
    let mut silent = common::connect(&s.address);
    // The other worker serves this one, so the silent client has a worker by now or
    // gets one before the workers end.
    let mut c = Client::new(&s.address);
    assert_eq!(c.call("GET", "/sum", b"").text(), "0");
    let a = c.call("POST", "/shutdown", b"");
    assert_eq!(a.status, 204);
    let start = Instant::now();
    let status = loop {
        if let Some(st) = s.child.try_wait().unwrap() {
            break st;
        }
        // The limit is 30 seconds: the bound is a guard against a hang.
        assert!(
            start.elapsed() < Duration::from_secs(180),
            "the service did not end while a client stayed silent"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let stderr = s.stderr.take().unwrap().join().unwrap();
    assert!(status.success(), "{status}: {stderr}");
    assert_eq!(stderr, "");
    // The service closed the silent connection: the client reads the end, having sent
    // nothing.
    let mut rest = Vec::new();
    common::bounded("the end of the silent connection", || {
        silent.read_to_end(&mut rest)
    })
    .unwrap();
    assert_eq!(rest, b"");
}

/// Removes the function `transfer` and the comment above it from a source file.
fn without_transfer(src: &str) -> String {
    let start = src.find("function transfer(").unwrap();
    let comment = src[..start].rfind("\n\n").unwrap() + 2;
    let end = start + src[start..].find("\n}\n").unwrap() + 3;
    format!("{}{}", &src[..comment], &src[end..])
}

#[test]
fn kv_and_kv_fixed_differ_in_the_function_transfer_only() {
    for file in ["http.rift", "store.rift", "laws.rift"] {
        let a = std::fs::read_to_string(format!("{}/{file}", example("kv"))).unwrap();
        let b = std::fs::read_to_string(format!("{}/{file}", example("kv_fixed"))).unwrap();
        assert_eq!(a, b, "{file}");
    }
    let a = std::fs::read_to_string(format!("{}/kv.rift", example("kv"))).unwrap();
    let b = std::fs::read_to_string(format!("{}/kv.rift", example("kv_fixed"))).unwrap();
    assert_ne!(a, b);
    assert_eq!(without_transfer(&a), without_transfer(&b));
}

/// The `.rift` files of `examples/DIR`, by name, as a workspace.
fn example_workspace(dir: &str) -> rift::store::Workspace {
    let mut files: Vec<(String, String)> = std::fs::read_dir(example(dir))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "rift"))
        .map(|p| {
            let name = p.file_name().unwrap().to_str().unwrap().to_string();
            (name, std::fs::read_to_string(&p).unwrap())
        })
        .collect();
    files.sort();
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(n, t)| (n.as_str(), t.as_str()))
        .collect();
    workspace(&refs)
}

#[test]
fn the_load_breaks_an_invariant_of_kv_and_the_recording_replays_byte_equal_forty_times() {
    let _s = serial();
    let dir = TestDir::new("p088-kv-trace");
    let trace = dir.join("kv.trace");
    let s = Service::start("kv", 8, None, Some(&trace));
    let mut rounds = 0;
    let mut broken = None;
    for seed in 1..=150 {
        rounds = seed;
        let out = Command::new(env!("CARGO_BIN_EXE_rift"))
            .arg("run")
            .arg(example("kv_load"))
            .args([
                "--tasks",
                "8",
                "--",
                &s.address,
                "16",
                "200",
                &seed.to_string(),
            ])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr);
        match out.status.code() {
            Some(0) => assert!(text.contains("invariants: hold"), "seed {seed}: {text}"),
            Some(1) => {
                assert!(text.contains("invariants: broken"), "seed {seed}: {text}");
                broken = Some(text);
                break;
            }
            other => panic!("seed {seed}: status {other:?}: {text}{stderr}"),
        }
    }
    let broken = broken.unwrap_or_else(|| panic!("no invariant broke in {rounds} rounds"));
    println!("an invariant broke in round {rounds}:\n{broken}");
    let address = s.address.clone();
    let (status, lines, stderr) = s.stop();
    assert!(status.success(), "{status}: {stderr}");
    assert_eq!(stderr, "");
    let recorded = format!("{address}\n{}\n", lines.join("\n"));
    assert!(recorded.contains("\nstore: counter "), "{recorded}");

    let ws = example_workspace("kv");
    let main = vm::find_entry(&ws, None).unwrap();
    let text = std::fs::read_to_string(&trace).unwrap();
    for tasks in [1, 8] {
        for k in 0..20 {
            let what = format!("replay {k} on {tasks}");
            let mut out = Vec::new();
            let opened = rift::net::opened();
            let mut host = ReplayHost::new(&mut out, read_trace(&text).unwrap());
            let limits = Limits {
                max_steps: None,
                native: Native::from_env(),
                tasks,
            };
            let r = vm::run(&ws, main, Vec::new(), &mut host, limits);
            assert!(host.divergence.is_none(), "{what}: {:?}", host.divergence);
            drop(host);
            assert_eq!(
                rift::net::opened(),
                opened,
                "{what}: the replay opened a socket"
            );
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            assert_eq!(String::from_utf8(out).unwrap(), recorded, "{what}");
        }
    }
}

/// Records `kv` on 8 threads under the load, a new seed each round, until an invariant
/// breaks: the trace.
fn record_a_broken_run(dir: &TestDir) -> std::path::PathBuf {
    let trace = dir.join("kv.trace");
    let s = Service::start("kv", 8, None, Some(&trace));
    let broke = (1..=150).any(|seed| {
        let out = Command::new(env!("CARGO_BIN_EXE_rift"))
            .arg("run")
            .arg(example("kv_load"))
            .args([
                "--tasks",
                "8",
                "--",
                &s.address,
                "16",
                "200",
                &seed.to_string(),
            ])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        match out.status.code() {
            Some(0) => false,
            Some(1) => true,
            other => panic!("seed {seed}: status {other:?}"),
        }
    });
    assert!(broke, "no invariant broke in 150 rounds");
    let (status, _, stderr) = s.stop();
    assert!(status.success(), "{status}: {stderr}");
    trace
}

/// The events `rift trace` prints for a trace of `kv`, as JSON.
fn trace_events(trace: &Path, args: &[&str]) -> Vec<rift::json::Json> {
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("trace")
        .arg(example("kv"))
        .arg("--replay")
        .arg(trace)
        .args(["--format", "json"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    (String::from_utf8(out.stdout).unwrap().lines())
        .map(|l| rift::json::parse(l).unwrap())
        .collect()
}

fn field(j: &rift::json::Json, key: &str) -> String {
    match j.get(key) {
        Some(rift::json::Json::Str(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

#[test]
fn rift_trace_shows_the_counts_and_adds_of_the_two_transfers_that_broke_a_counter() {
    let _s = serial();
    let dir = TestDir::new("p091-kv-trace");
    let trace = record_a_broken_run(&dir);
    // The first time the store printed that a counter went below zero.
    let first = trace_events(&trace, &["--grep", "store: counter", "--limit", "1"]);
    let [print] = &first[..] else {
        panic!("{first:?}")
    };
    assert_eq!(field(print, "effect"), "print");
    let args = print.get("args").unwrap().to_string();
    let name = args.split("store: counter ").nth(1).unwrap();
    let name = name.split(' ').next().unwrap();
    let seq = field(print, "seq");
    // The store's events up to it, as the store received them: each request carries the
    // reply channel of the worker that asked (`Channel 2#1`, made by worker task 2) and the
    // operation, so the messages are found by their values.
    let around = trace_events(
        &trace,
        &["--around", &seq, "--context", "4000", "--to", &seq],
    );
    let count = format!("Op.Count(\"{name}\")");
    let take = format!("Op.Add(\"{name}\", -");
    let mut ops: Vec<(String, &str, u64)> = Vec::new();
    for e in &around {
        if field(e, "kind") != "receive" || field(e, "task") != field(print, "task") {
            continue;
        }
        let value = field(e, "value");
        let kind = if value.contains(&count) {
            "Count"
        } else if value.contains(&take) {
            "Add"
        } else {
            continue;
        };
        let worker = value.split("reply: Channel ").nth(1).unwrap();
        let worker = worker.split([',', ' ', '}']).next().unwrap().to_string();
        ops.push((worker, kind, field(e, "seq").parse().unwrap()));
    }
    // The last of them is the `Add` that took the counter below zero. The `Add` of another
    // worker came after this worker's `Count`, and both `Count`s came before both `Add`s.
    let (a, kind, add_a) = ops.last().cloned().unwrap_or_else(|| panic!("{around:?}"));
    assert_eq!(kind, "Add", "{ops:?}");
    let count_of = |w: &str, before: u64| {
        (ops.iter().rev())
            .find(|(x, k, s)| x == w && *k == "Count" && *s < before)
            .map(|o| o.2)
    };
    let count_a = count_of(&a, add_a).unwrap_or_else(|| panic!("{ops:?}"));
    let other = ops.iter().find(|(w, k, s)| {
        *w != a && *k == "Add" && count_a < *s && *s < add_a && count_of(w, *s).is_some()
    });
    let Some((b, _, add_b)) = other else {
        panic!("no other transfer between the Count and the Add of worker {a}: {ops:?}")
    };
    let count_b = count_of(b, *add_b).unwrap();
    let mut order = [
        (count_a, "Count"),
        (count_b, "Count"),
        (*add_b, "Add"),
        (add_a, "Add"),
    ];
    order.sort();
    let kinds: Vec<&str> = order.iter().map(|o| o.1).collect();
    assert_eq!(kinds, ["Count", "Count", "Add", "Add"], "{ops:?}");
    println!("counter {name}: workers {a} and {b}: {order:?}");
}

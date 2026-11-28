//! End-to-end test for `examples/studio`: live-sync HTTP/SSE broker, WAL persistence,
//! and live `rift check` / `rift stops` / `rift run` + `rift trace` endpoints.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::time::Duration;

use common::TestDir;

fn http_request(addr: &str, method: &str, path: &str, body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).expect("connect to studio");
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes()).unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let (head, rest) = raw
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("bad HTTP response: {raw:?}"));
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, rest.to_string())
}

fn read_sse_until(reader: &mut BufReader<TcpStream>, needle: &str) -> String {
    let mut buf = String::new();
    let mut line = String::new();
    while !buf.contains(needle) {
        line.clear();
        let n = reader.read_line(&mut line).expect("read SSE line");
        assert!(n > 0, "SSE closed before finding `{needle}`; got:\n{buf}");
        buf.push_str(&line);
    }
    buf
}

#[test]
fn studio_serves_ui_streams_live_sse_deltas_and_runs_inspector() {
    let rift_bin = env!("CARGO_BIN_EXE_rift");
    let manifest = env!("CARGO_MANIFEST_DIR");
    let studio_dir = format!("{manifest}/examples/studio");
    let ui_path = format!("{studio_dir}/ui.html");
    let data = TestDir::new("rift-studio-test");

    let mut child = Command::new(rift_bin)
        .args([
            "run",
            &studio_dir,
            "--",
            "127.0.0.1:0",
            rift_bin,
            data.to_str().unwrap(),
        ])
        .env("STUDIO_UI", &ui_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn studio");

    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut first_line = String::new();
    stdout.read_line(&mut first_line).unwrap();
    let addr = first_line
        .trim()
        .strip_prefix("Rift Studio listening on http://")
        .unwrap_or_else(|| panic!("unexpected startup line: {first_line:?}"))
        .to_string();

    // 1. UI HTML is served cleanly.
    let (status, html) = http_request(&addr, "GET", "/", "");
    assert_eq!(status, 200);
    assert!(html.contains("Rift Studio"), "missing title in HTML");

    // 2. Connect a live SSE subscriber and confirm initial snapshot arrives.
    let mut sse_stream = TcpStream::connect(&addr).unwrap();
    sse_stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    sse_stream
        .write_all(format!("GET /events HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
        .unwrap();
    let mut sse = BufReader::new(sse_stream);
    let snap = read_sse_until(&mut sse, "stops-demo");
    assert!(snap.contains("text/event-stream"), "{snap}");
    assert!(snap.contains("event: snapshot"), "{snap}");

    // 3. Mutate an item on another connection and confirm SSE pushes the delta live.
    let (status, body) = http_request(
        &addr,
        "POST",
        "/api/items",
        r#"{"id":"live-1","title":"Ship live sync","status":"doing","owner":"test"}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("Ship live sync"), "{body}");

    let delta = read_sse_until(&mut sse, "Ship live sync");
    assert!(delta.contains("event: delta"), "{delta}");
    assert!(delta.contains("item.upsert"), "{delta}");

    // 4. Live check & prove endpoint returns check + stops JSON.
    let check_payload = r#"{"code":"module t\nfunction sub(x: U32) -> U32 { return x - 1 }\nfunction main() -> Unit { return () }\n"}"#;
    let (status, checked) = http_request(&addr, "POST", "/api/check", check_payload);
    assert_eq!(status, 200, "{checked}");
    assert!(checked.contains("\"ok\":true"), "{checked}");
    assert!(checked.contains("\"open\""), "{checked}");

    // 5. Live run & record endpoint returns stdout + trace events.
    let run_payload = r#"{"code":"module t\nfunction main() -> Unit\neffects { io }\n{\n  print(\"hello studio\")\n}\n"}"#;
    let (status, ran) = http_request(&addr, "POST", "/api/run", run_payload);
    assert_eq!(status, 200, "{ran}");
    assert!(ran.contains("hello studio"), "{ran}");
    assert!(ran.contains("\"effect\":\"print\""), "{ran}");

    // 6. Clean shutdown closes SSE stream and exits 0 with WAL persisted.
    let (status, _) = http_request(&addr, "POST", "/shutdown", "");
    assert_eq!(status, 204);
    drop(sse);

    let out = child.wait().expect("wait studio");
    assert!(out.success(), "studio exit status: {out}");
    let wal = std::fs::read_to_string(data.join("sync.wal")).expect("read sync.wal");
    assert!(
        wal.contains("Ship live sync"),
        "WAL missing mutation: {wal}"
    );
}

//! Integration tests for `rift new` scaffolding and the `live-board` full-stack example.
mod common;

use common::TestDir;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");
const RIFT: &str = env!("CARGO_BIN_EXE_rift");
const TIMEOUT: Duration = Duration::from_secs(60);

// HMAC-SHA-256 test session for user "user", tenant "acme", role "writer", secret "local-test-key", expiry 2100-01-01.
const ACME: &str = "WyJ1c2VyIiwiYWNtZSIsIndyaXRlciIsNDEwMjQ0NDgwMDAwMF0.MntdPuWxj1-dJzLo_AyewE8QBmGyFryPMlctdWnVvUY";

fn checked(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn rift_in(dir: &Path) -> Command {
    let mut cmd = Command::new(RIFT);
    cmd.current_dir(dir);
    cmd
}

fn assert_zero_open_stops(json_output: &str) {
    let parsed = rift::json::parse(json_output).unwrap();
    assert_eq!(
        parsed.get("sites"),
        Some(&rift::json::Json::Array(vec![])),
        "expected zero open stops: {json_output}"
    );
    let counts = parsed.get("counts").expect("missing counts");
    assert_eq!(
        counts.get("open"),
        Some(&rift::json::Json::Num("0".into())),
        "expected counts.open == 0: {json_output}"
    );
}

#[test]
fn scaffold_basic_checks_proves_and_runs() {
    let root = TestDir::new("scaffold-basic");
    let target = root.join("hello-rift");
    let out = checked(Command::new(RIFT).args(["new"]).arg(&target));
    assert!(out.contains("basic"), "{out}");
    assert!(target.join("rift.json").is_file());
    assert!(target.join(".rift/policy.json").is_file());
    assert!(target.join("main.rift").is_file());

    let check = checked(rift_in(&target).args(["check", "."]));
    assert!(check.contains("0 error(s), 0 lint(s)"), "{check}");

    let deny_open = checked(rift_in(&target).args(["check", "--deny-open", "."]));
    assert!(deny_open.contains("0 error(s), 0 lint(s)"), "{deny_open}");

    let policy = checked(rift_in(&target).args(["check", "--policy", "."]));
    assert!(policy.contains("0 error(s), 0 lint(s)"), "{policy}");

    let open_stops = checked(rift_in(&target).args(["stops", "--open", "--format", "json", "."]));
    assert_zero_open_stops(&open_stops);

    let run = checked(rift_in(&target).args(["run", "."]));
    assert_eq!(run, "requests: 3\n");
}

#[test]
fn scaffold_json_and_custom_name_and_empty_dir() {
    let root = TestDir::new("scaffold-json");
    let target = root.join("existing-empty");
    fs::create_dir_all(&target).unwrap();

    let out = checked(Command::new(RIFT).args(["new"]).arg(&target).args([
        "--template",
        "basic",
        "--name",
        "custom-pkg",
        "--json",
    ]));
    let doc = rift::json::parse(out.trim()).unwrap();
    assert_eq!(
        doc.get("template"),
        Some(&rift::json::Json::Str("basic".into()))
    );
    assert_eq!(
        doc.get("dir"),
        Some(&rift::json::Json::Str(
            target.to_string_lossy().into_owned()
        ))
    );
    let Some(rift::json::Json::Array(files)) = doc.get("files") else {
        panic!("expected files array: {out}");
    };
    assert!(files.contains(&rift::json::Json::Str("rift.json".into())));
    assert!(files.contains(&rift::json::Json::Str(".rift/policy.json".into())));
    assert!(files.contains(&rift::json::Json::Str("main.rift".into())));

    let manifest = fs::read_to_string(target.join("rift.json")).unwrap();
    assert!(manifest.contains("\"custom-pkg\""), "{manifest}");
}

#[test]
fn scaffold_rejects_non_empty_dir_and_unknown_template() {
    let root = TestDir::new("scaffold-errors");
    let busy = root.join("busy");
    fs::create_dir_all(&busy).unwrap();
    fs::write(busy.join("keep.txt"), "do not touch").unwrap();

    let non_empty = Command::new(RIFT)
        .args(["new"])
        .arg(&busy)
        .output()
        .unwrap();
    assert!(!non_empty.status.success());
    let stderr = String::from_utf8_lossy(&non_empty.stderr);
    assert!(stderr.contains("not empty"), "{stderr}");
    assert_eq!(
        fs::read_to_string(busy.join("keep.txt")).unwrap(),
        "do not touch"
    );

    let file_target = root.join("plain-file");
    fs::write(&file_target, "x").unwrap();
    let not_dir = Command::new(RIFT)
        .args(["new"])
        .arg(&file_target)
        .output()
        .unwrap();
    assert!(!not_dir.status.success());
    assert!(
        String::from_utf8_lossy(&not_dir.stderr).contains("not a directory"),
        "{}",
        String::from_utf8_lossy(&not_dir.stderr)
    );

    let fresh = root.join("bad-tpl");
    let bad = Command::new(RIFT)
        .args(["new"])
        .arg(&fresh)
        .args(["--template", "unknown-tpl"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    let bad_err = String::from_utf8_lossy(&bad.stderr);
    assert!(bad_err.contains("unknown template"), "{bad_err}");
    assert!(!fresh.exists());
}

#[test]
fn scaffold_web_checks_cleanly_with_rift_web() {
    let root = TestDir::new("scaffold-web");
    let target = root.join("my-web-app");
    let out = checked(Command::new(RIFT).args(["new"]).arg(&target).args([
        "--template",
        "web",
        "--json",
    ]));
    let doc = rift::json::parse(out.trim()).unwrap();
    assert_eq!(
        doc.get("template"),
        Some(&rift::json::Json::Str("web".into()))
    );
    assert!(target.join("rift.json").is_file());
    assert!(target.join("app.rift").is_file());
    assert!(target.join("README.md").is_file());

    checked(
        rift_in(&target)
            .args(["pkg", "add", "rift-web"])
            .arg(Path::new(ROOT).join("packages/rift-web")),
    );
    let check = checked(rift_in(&target).args(["check", "."]));
    assert!(check.contains("0 error(s), 0 lint(s)"), "{check}");
}

#[test]
fn scaffold_fullstack_checks_emits_ts_and_wasm() {
    let root = TestDir::new("scaffold-fullstack");
    let target = root.join("my-fullstack");
    let out = checked(Command::new(RIFT).args(["new"]).arg(&target).args([
        "--template",
        "fullstack",
        "--json",
    ]));
    let doc = rift::json::parse(out.trim()).unwrap();
    assert_eq!(
        doc.get("template"),
        Some(&rift::json::Json::Str("fullstack".into()))
    );
    let server = target.join("server");
    assert!(server.join("rift.json").is_file());
    assert!(server.join("validate.rift").is_file());
    assert!(server.join("app.rift").is_file());
    assert!(target.join("web/package.json").is_file());
    assert!(target.join("web/src/App.tsx").is_file());
    assert!(target.join("README.md").is_file());

    checked(
        rift_in(&server)
            .args(["pkg", "add", "rift-web"])
            .arg(Path::new(ROOT).join("packages/rift-web")),
    );
    let check = checked(rift_in(&server).args(["check", "."]));
    assert!(check.contains("0 error(s), 0 lint(s)"), "{check}");

    let open =
        checked(rift_in(&server).args(["stops", "--open", "--format", "json", "validate.rift"]));
    assert_zero_open_stops(&open);

    let ts = checked(rift_in(&target).args(["ts-types", "server", "--json"]));
    assert!(ts.contains("export interface Item {"), "{ts}");
    assert!(ts.contains("export type ItemEvent ="), "{ts}");

    let wasm_out = target.join("web/src/validate.wasm");
    checked(
        rift_in(&target)
            .args(["build", "--wasm", "--js", "server/validate.rift", "-o"])
            .arg(&wasm_out),
    );
    assert!(wasm_out.is_file());
    assert!(target.join("web/src/validate.mjs").is_file());
    let dts = fs::read_to_string(target.join("web/src/validate.d.ts")).unwrap();
    assert!(dts.contains("validate_item"), "{dts}");
}

struct ServerProcess(Child);

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    auth: &str,
    body: &str,
    expected_status: u16,
) -> String {
    let mut conn = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
    conn.set_read_timeout(Some(TIMEOUT)).unwrap();
    conn.set_write_timeout(Some(TIMEOUT)).unwrap();
    write!(
        conn,
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    conn.read_to_string(&mut response).unwrap();
    let (head, resp_body) = response.split_once("\r\n\r\n").unwrap();
    assert!(
        head.starts_with(&format!("HTTP/1.1 {expected_status} ")),
        "{method} {path}: {response}"
    );
    resp_body.to_owned()
}

fn ws_handshake(addr: SocketAddr, path: &str) -> BufReader<TcpStream> {
    let mut conn = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
    conn.set_read_timeout(Some(TIMEOUT)).unwrap();
    conn.set_write_timeout(Some(TIMEOUT)).unwrap();
    write!(
        conn,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
    )
    .unwrap();
    let mut reader = BufReader::new(conn);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut head).unwrap(), 0);
    }
    assert!(head.starts_with("HTTP/1.1 101 "), "{head}");
    assert!(
        head.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"),
        "{head}"
    );
    reader
}

fn read_ws_frame(reader: &mut BufReader<TcpStream>) -> (u8, Vec<u8>) {
    let mut hdr = [0u8; 2];
    reader.read_exact(&mut hdr).unwrap();
    let opcode = hdr[0] & 0x0f;
    let len_byte = hdr[1] & 0x7f;
    let len = match len_byte {
        0..=125 => len_byte as usize,
        126 => {
            let mut ext = [0u8; 2];
            reader.read_exact(&mut ext).unwrap();
            u16::from_be_bytes(ext) as usize
        }
        127 => {
            let mut ext = [0u8; 8];
            reader.read_exact(&mut ext).unwrap();
            u64::from_be_bytes(ext) as usize
        }
        _ => unreachable!(),
    };
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).unwrap();
    (opcode, payload)
}

fn send_ws_close(stream: &mut TcpStream, code: u16) {
    let mask = [0x37, 0xfa, 0x21, 0x3d];
    let payload = code.to_be_bytes();
    let mut frame = vec![0x88, 0x82];
    frame.extend_from_slice(&mask);
    frame.push(payload[0] ^ mask[0]);
    frame.push(payload[1] ^ mask[1]);
    stream.write_all(&frame).unwrap();
}

#[test]
fn live_board_end_to_end_http_ws_wasm_ts_and_replay() {
    let _bound = common::Bound::new("live-board end-to-end", common::WAIT_BOUND);
    let dir = TestDir::new("live-board-e2e");
    let src_dir = Path::new(ROOT).join("packages/rift-web-examples/live-board");
    for file in ["validate.rift", "db.rift", "server.rift"] {
        fs::copy(src_dir.join(file), dir.join(file)).unwrap();
    }
    fs::create_dir_all(dir.join("ui")).unwrap();
    fs::copy(src_dir.join("ui/board.tsx"), dir.join("ui/board.tsx")).unwrap();

    // 1. Install rift-web package and check project (0 errors, 0 lints).
    checked(rift_in(&dir).args(["pkg", "init", "--name", "live-board"]));
    checked(
        rift_in(&dir)
            .args(["pkg", "add", "rift-web"])
            .arg(Path::new(ROOT).join("packages/rift-web")),
    );
    let check = checked(rift_in(&dir).args(["check", "."]));
    assert!(check.contains("0 error(s), 0 lint(s)"), "{check}");

    // 2. Verify 0 open stops on shared validate.rift.
    let stops =
        checked(rift_in(&dir).args(["stops", "--open", "--format", "json", "validate.rift"]));
    assert_zero_open_stops(&stops);

    // 3. Generate TypeScript types and WASM + JS bindings.
    checked(rift_in(&dir).args(["ts-types", ".", "--json", "-o", "ui/types.d.ts"]));
    let ts = fs::read_to_string(dir.join("ui/types.d.ts")).unwrap();
    assert!(ts.contains("export interface Task {"), "{ts}");
    assert!(ts.contains("export type BoardEvent ="), "{ts}");
    assert!(ts.contains("\"TaskCreated\""), "{ts}");
    assert!(ts.contains("\"TaskToggled\""), "{ts}");

    checked(rift_in(&dir).args([
        "build",
        "--wasm",
        "--js",
        "validate.rift",
        "-o",
        "ui/validate.wasm",
    ]));
    assert!(dir.join("ui/validate.wasm").is_file());
    assert!(dir.join("ui/validate.mjs").is_file());
    let dts = fs::read_to_string(dir.join("ui/validate.d.ts")).unwrap();
    assert!(dts.contains("validate_task"), "{dts}");

    // Channels/tasks require stack switching, which Windows does not implement yet.
    if cfg!(windows) {
        return;
    }

    // 4. Start live server on SQLite with --record for offline replay verification.
    let log = dir.join("server.log");
    let stderr_log = dir.join("server.err");
    let mut server = ServerProcess(
        rift_in(&dir)
            .args(["run", ".", "--record", "board.trace"])
            .env("BOARD_SECRET", "local-test-key")
            .env("BOARD_PORT", "0")
            .env("BOARD_DB", "sqlite")
            .env("BOARD_SQLITE_PATH", "board.db")
            .env("BOARD_MAX_CONNECTIONS", "6")
            .stdout(Stdio::from(fs::File::create(&log).unwrap()))
            .stderr(Stdio::from(fs::File::create(&stderr_log).unwrap()))
            .spawn()
            .unwrap(),
    );

    let start = Instant::now();
    let addr: SocketAddr = loop {
        let output = fs::read_to_string(&log).unwrap();
        if let Some(line) = output.lines().next()
            && let Ok(parsed) = line.trim().parse::<SocketAddr>()
        {
            break parsed;
        }
        assert!(
            server.0.try_wait().unwrap().is_none(),
            "server exited early:\nstdout: {output}\nstderr: {}",
            fs::read_to_string(&stderr_log).unwrap()
        );
        assert!(start.elapsed() < TIMEOUT, "server timed out listening");
        thread::sleep(Duration::from_millis(20));
    };

    let acme_auth = format!("Authorization: Bearer {ACME}\r\n");

    // Connection 1: /health
    assert_eq!(
        http_request(addr, "GET", "/health", "", "", 200),
        r#"{"ok":true}"#
    );

    // Connection 2: WebSocket subscriber on /ws/acme
    let mut ws_reader = ws_handshake(addr, &format!("/ws/acme?token={ACME}"));

    // Connection 3: Create task over HTTP -> verify HTTP response AND live WebSocket broadcast!
    let created_body = http_request(
        addr,
        "POST",
        "/boards/acme/tasks",
        &acme_auth,
        r#"{"title":"  Ship live board  ","column":"todo"}"#,
        201,
    );
    let created = rift::json::parse(&created_body).unwrap();
    assert_eq!(
        created,
        rift::json::parse(r#"{"id":1,"title":"Ship live board","column":"todo","done":false}"#)
            .unwrap()
    );

    let (op1, frame1) = read_ws_frame(&mut ws_reader);
    assert_eq!(op1, 1, "expected text frame");
    let event1 = rift::json::parse(&String::from_utf8(frame1).unwrap()).unwrap();
    assert_eq!(
        event1,
        rift::json::parse(
            r#"{"tag":"TaskCreated","value":{"id":1,"title":"Ship live board","column":"todo","done":false}}"#
        )
        .unwrap()
    );

    // Connection 4: Toggle task over HTTP -> verify HTTP response AND live WebSocket broadcast!
    let toggled_body = http_request(
        addr,
        "POST",
        "/boards/acme/tasks/1/toggle",
        &acme_auth,
        "{}",
        200,
    );
    let toggled = rift::json::parse(&toggled_body).unwrap();
    assert_eq!(
        toggled,
        rift::json::parse(r#"{"id":1,"title":"Ship live board","column":"todo","done":true}"#)
            .unwrap()
    );

    let (op2, frame2) = read_ws_frame(&mut ws_reader);
    assert_eq!(op2, 1, "expected text frame");
    let event2 = rift::json::parse(&String::from_utf8(frame2).unwrap()).unwrap();
    assert_eq!(
        event2,
        rift::json::parse(
            r#"{"tag":"TaskToggled","value":{"id":1,"title":"Ship live board","column":"todo","done":true}}"#
        )
        .unwrap()
    );

    // Connection 5: List tasks
    let listed_body = http_request(addr, "GET", "/boards/acme/tasks", &acme_auth, "", 200);
    assert_eq!(
        rift::json::parse(&listed_body).unwrap(),
        rift::json::Json::Array(vec![toggled])
    );

    // Connection 6: Cross-tenant rejection (403)
    http_request(
        addr,
        "POST",
        "/boards/other/tasks",
        &acme_auth,
        r#"{"title":"Sneaky","column":"todo"}"#,
        403,
    );

    // Close WebSocket cleanly so server finishes all 6 connection tasks and writes board.trace.
    send_ws_close(ws_reader.get_mut(), 1000);
    let (close_op, _) = read_ws_frame(&mut ws_reader);
    assert_eq!(close_op, 8, "expected close frame");
    drop(ws_reader);

    let status = server.0.wait().unwrap();
    assert!(
        status.success(),
        "server failed:\nstdout: {}\nstderr: {}",
        fs::read_to_string(&log).unwrap(),
        fs::read_to_string(&stderr_log).unwrap()
    );
    let live_output = fs::read_to_string(&log).unwrap();

    // 5. Offline deterministic replay: remove SQLite DB and occupy the recorded port.
    let db_path = dir.join("board.db");
    assert!(fs::metadata(&db_path).unwrap().len() > 0);
    fs::remove_file(&db_path).unwrap();
    let _occupy = TcpListener::bind(addr).unwrap();

    let replay_output = checked(rift_in(&dir).args(["run", ".", "--replay", "board.trace"]));
    assert_eq!(replay_output, live_output);
    assert!(!db_path.exists(), "replay must not touch SQLite on disk");
}

//! Install the package and run the same Notes requests against both databases.
mod common;

use common::TestDir;
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");
const RIFT: &str = env!("CARGO_BIN_EXE_rift");
const TIMEOUT: Duration = Duration::from_secs(120);

// HMAC-SHA-256 test sessions for user "user", role "writer", expiry 2100-01-01.
const ACME: &str = "WyJ1c2VyIiwiYWNtZSIsIndyaXRlciIsNDEwMjQ0NDgwMDAwMF0.MntdPuWxj1-dJzLo_AyewE8QBmGyFryPMlctdWnVvUY";
const OTHER: &str = "WyJ1c2VyIiwib3RoZXIiLCJ3cml0ZXIiLDQxMDI0NDQ4MDAwMDBd.s8pCNUbePisx4zWu1Ka0ksglmr2YhEcXv7OgYr-IvHM";

fn checked(command: &mut Command) -> String {
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{command:?}\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn rift(dir: &Path) -> Command {
    let mut cmd = Command::new(RIFT);
    cmd.current_dir(dir);
    cmd
}

fn project() -> TestDir {
    let dir = TestDir::new("rift-web-notes");
    for file in ["main.rift", "scripts.rift", "db.rift"] {
        fs::copy(
            Path::new(ROOT)
                .join("packages/rift-web-examples/notes")
                .join(file),
            dir.join(file),
        )
        .unwrap();
    }
    checked(rift(&dir).args(["pkg", "init"]));
    checked(
        rift(&dir)
            .args(["pkg", "add", "rift-web"])
            .arg(Path::new(ROOT).join("packages/rift-web")),
    );
    dir
}

#[test]
fn install_audit_and_check() {
    let dir = project();
    assert!(checked(rift(&dir).args(["pkg", "audit"])).contains("rift-web"));
    assert!(checked(rift(&dir).args(["check", "."])).contains("0 error(s), 0 lint(s)"));
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Process {
    fn until(&mut self, mut ready: impl FnMut() -> bool) {
        let start = Instant::now();
        while !ready() {
            assert!(
                self.0.try_wait().unwrap().is_none(),
                "server exited before it was ready"
            );
            assert!(start.elapsed() < TIMEOUT, "server timed out");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    auth: &str,
    body: &str,
    status: u16,
    mime: &str,
) -> String {
    let mut conn = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
    conn.set_read_timeout(Some(TIMEOUT)).unwrap();
    conn.set_write_timeout(Some(TIMEOUT)).unwrap();
    write!(conn, "{method} {path} HTTP/1.1\r\nHost: localhost\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    let mut response = String::new();
    conn.read_to_string(&mut response).unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(
        head.starts_with(&format!("HTTP/1.1 {status} ")),
        "{method} {path}: {response}"
    );
    assert!(
        head.lines()
            .any(|line| line == format!("content-type: {mime}")),
        "{head}"
    );
    body.to_owned()
}

fn record(dir: &Path, kind: &str, pg_port: u16) -> String {
    let log = dir.join("app.log");
    let mut app = Process(
        rift(dir)
            .args(["run", ".", "--record", "notes.trace"])
            .env("NOTES_PORT", "0")
            .env("NOTES_SECRET", "local-test-key")
            .env("NOTES_MAX_REQUESTS", "12")
            .env("NOTES_DB", kind)
            .env("NOTES_SQLITE_PATH", "notes.db")
            .env("NOTES_PG_HOST", "127.0.0.1")
            .env("NOTES_PG_USER", "notes")
            .env("NOTES_PG_PASS", "pencil")
            .env("NOTES_PG_DB", "postgres")
            .env("NOTES_PG_PORT", pg_port.to_string())
            .stdout(fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    app.until(|| {
        fs::read_to_string(&log)
            .unwrap()
            .lines()
            .next()
            .is_some_and(|s| s.parse::<SocketAddr>().is_ok())
    });
    let addr = fs::read_to_string(&log).unwrap().trim().parse().unwrap();
    let acme = format!("Authorization: Bearer {ACME}\r\n");
    let cookie = format!("Cookie: session={ACME}\r\n");
    let other = format!("Authorization: Bearer {OTHER}\r\n");
    let path = "/tenants/acme/notes";
    let other_path = "/tenants/other/notes";
    let text = "text/plain; charset=utf-8";
    let json = "application/json";
    let payload = r#"{"title":"O'Brien","body":"<script>alert(1)</script>"}"#;
    assert_eq!(
        request(addr, "GET", "/health", "", "", 200, json),
        r#"{"ok":true}"#
    );
    request(addr, "POST", path, "", payload, 401, text);
    request(addr, "POST", other_path, &acme, payload, 403, text);
    request(
        addr,
        "GET",
        path,
        "Cookie: session=invalid\r\n",
        "",
        401,
        text,
    );
    request(addr, "POST", path, &acme, "{}", 400, text);
    let created = request(addr, "POST", path, &acme, payload, 201, json);
    let note = rift::json::parse(&created).unwrap();
    assert_eq!(
        note,
        rift::json::parse(r#"{"id":1,"title":"O'Brien","body":"<script>alert(1)</script>"}"#)
            .unwrap()
    );
    let listed = request(addr, "GET", path, &cookie, "", 200, json);
    assert_eq!(
        rift::json::parse(&listed).unwrap(),
        rift::json::Json::Array(vec![note.clone()])
    );
    let page = request(
        addr,
        "GET",
        &format!("{path}.html"),
        &acme,
        "",
        200,
        "text/html; charset=utf-8",
    );
    assert!(
        page.contains("&lt;script&gt;alert(1)&lt;/script&gt;") && !page.contains("<script>"),
        "{page}"
    );
    let detail = request(addr, "GET", &format!("{path}/1"), &acme, "", 200, json);
    assert_eq!(rift::json::parse(&detail).unwrap(), note);
    request(addr, "GET", &format!("{path}/2"), &acme, "", 404, text);
    assert_eq!(
        request(addr, "GET", other_path, &other, "", 200, json),
        "[]"
    );
    request(
        addr,
        "GET",
        &format!("{other_path}/1"),
        &other,
        "",
        404,
        text,
    );
    assert!(app.0.wait().unwrap().success());
    fs::read_to_string(log).unwrap()
}

fn replay(dir: &Path, output: &str) {
    // A live bind at the recorded address would fail during replay.
    let _listener = TcpListener::bind(output.trim()).unwrap();
    assert_eq!(
        checked(rift(dir).args(["run", ".", "--replay", "notes.trace"])),
        output
    );
}

#[test]
fn sqlite_http_and_offline_replay() {
    let _bound = common::Bound::new("SQLite HTTP and replay", common::WAIT_BOUND);
    let dir = project();
    let output = record(&dir, "sqlite", 0);
    let db = dir.join("notes.db");
    assert!(fs::metadata(&db).unwrap().len() > 0);
    fs::remove_file(&db).unwrap();
    replay(&dir, &output);
    assert!(!db.exists());
}

fn pg16() -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .chain([PathBuf::from("/opt/homebrew/opt/postgresql@16/bin")])
        .find(|dir| {
            dir.join("initdb").is_file()
                && dir.join("postgres").is_file()
                && checked(Command::new(dir.join("postgres")).arg("--version")).contains(" 16.")
        })
}

#[test]
fn postgres_16_scram_http_and_offline_replay() {
    let Some(bin) = pg16() else {
        eprintln!("Skipping live PostgreSQL test. PostgreSQL 16 initdb and postgres are missing.");
        return;
    };
    let _bound = common::Bound::new("PostgreSQL HTTP and replay", common::WAIT_BOUND);
    let dir = project();
    let cluster = TestDir::new("notes-cluster");
    let data = cluster.join("data");
    let password = cluster.join("password");
    fs::write(&password, "pencil\n").unwrap();
    checked(
        Command::new(bin.join("initdb"))
            .arg("-D")
            .arg(&data)
            .args([
                "--username=notes",
                "--no-locale",
                "--encoding=UTF8",
                "--auth=scram-sha-256",
                "--pwfile",
            ])
            .arg(password),
    );
    let port = TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let log = cluster.join("postgres.log");
    let mut pg = Process(
        Command::new(bin.join("postgres"))
            .arg("-D")
            .arg(&data)
            .args([
                "-h",
                "127.0.0.1",
                "-p",
                &port.to_string(),
                "-c",
                "unix_socket_directories=",
            ])
            .env("LC_ALL", "C")
            .stdout(Stdio::null())
            .stderr(fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    pg.until(|| {
        fs::read_to_string(&log)
            .unwrap()
            .contains("ready to accept connections")
    });
    let output = record(&dir, "postgres", port);
    checked(
        Command::new(bin.join("pg_ctl"))
            .arg("-D")
            .arg(data)
            .args(["stop", "-m", "fast", "-w"]),
    );
    assert!(pg.0.wait().unwrap().success());
    replay(&dir, &output);
}

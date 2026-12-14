//! Integration tests for PostgreSQL connection pooling (`PgPool`) and `LISTEN`/`NOTIFY`
//! with a live WebSocket push bridge and offline record/replay.

mod common;

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::TestDir;

const RIFT: &str = env!("CARGO_BIN_EXE_rift");
const TIMEOUT: Duration = Duration::from_secs(30);

struct Project(TestDir);

impl Project {
    fn new(label: &str, modules: &[&str]) -> Self {
        let dir = TestDir::new(&format!("rift-pg-pool-{label}"));
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/rift-web");
        for name in modules {
            fs::copy(root.join(name), dir.join(name)).unwrap();
        }
        Self(dir)
    }

    fn program(&self, source: &str) {
        fs::write(self.0.join("app.rift"), source).unwrap();
    }

    fn rift(&self, action: &str) -> Command {
        let mut cmd = Command::new(RIFT);
        cmd.arg(action).arg(&*self.0);
        cmd
    }
}

fn checked(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn pg_bin() -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .chain([
            PathBuf::from("/opt/homebrew/opt/postgresql@16/bin"),
            PathBuf::from("/usr/lib/postgresql/16/bin"),
        ])
        .find(|dir| {
            let postgres = dir.join(format!("postgres{}", env::consts::EXE_SUFFIX));
            let initdb = dir.join(format!("initdb{}", env::consts::EXE_SUFFIX));
            postgres.is_file()
                && initdb.is_file()
                && checked(Command::new(postgres).arg("--version")).contains(" 16.")
        })
}

struct Cluster {
    process: Child,
    bin: PathBuf,
    data: PathBuf,
    port: u16,
}

impl Cluster {
    fn start(bin: PathBuf, dir: &Path) -> Self {
        let data = dir.join("data");
        let pw = dir.join("password");
        fs::write(&pw, "pencil\n").unwrap();
        checked(
            Command::new(bin.join("initdb"))
                .arg("-D")
                .arg(&data)
                .args([
                    "--username=reader",
                    "--encoding=UTF8",
                    "--no-locale",
                    "--auth-host=scram-sha-256",
                    "--auth-local=trust",
                    "--pwfile",
                ])
                .arg(&pw),
        );
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let log = fs::File::create(dir.join("server.log")).unwrap();
        let process = Command::new(bin.join("postgres"))
            .env("LC_ALL", "C")
            .arg("-D")
            .arg(&data)
            .args([
                "-p",
                &port.to_string(),
                "-h",
                "127.0.0.1",
                "-c",
                "unix_socket_directories=",
                "-c",
                "ssl=off",
            ])
            .stdout(Stdio::from(log.try_clone().unwrap()))
            .stderr(log)
            .spawn()
            .unwrap();
        let mut cluster = Self {
            process,
            bin,
            data,
            port,
        };
        let start = Instant::now();
        while !fs::read_to_string(dir.join("server.log"))
            .unwrap()
            .contains("database system is ready to accept connections")
        {
            assert!(
                cluster.process.try_wait().unwrap().is_none() && start.elapsed() < TIMEOUT,
                "{}",
                fs::read_to_string(dir.join("server.log")).unwrap()
            );
            thread::sleep(Duration::from_millis(25));
        }
        cluster
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        if self.process.try_wait().unwrap().is_none() {
            let status = Command::new(self.bin.join("pg_ctl"))
                .arg("-D")
                .arg(&self.data)
                .args(["stop", "-m", "immediate", "-w"])
                .stdout(Stdio::null())
                .status();
            if !status.is_ok_and(|s| s.success()) {
                let _ = self.process.kill();
            }
            self.process.wait().unwrap();
        }
    }
}

struct BridgeServer(Child);

impl Drop for BridgeServer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl BridgeServer {
    fn start(cmd: &mut Command, log_dir: &Path) -> (Self, String) {
        let stdout_log = log_dir.join("bridge.stdout");
        let stderr_log = log_dir.join("bridge.stderr");
        let mut server = Self(
            cmd.stdout(Stdio::from(fs::File::create(&stdout_log).unwrap()))
                .stderr(Stdio::from(fs::File::create(&stderr_log).unwrap()))
                .spawn()
                .unwrap(),
        );
        let start = Instant::now();
        loop {
            let output = fs::read_to_string(&stdout_log).unwrap();
            if let Some((addr, _)) = output.split_once('\n') {
                addr.parse::<std::net::SocketAddr>()
                    .unwrap_or_else(|_| panic!("{output}"));
                return (server, addr.to_owned());
            }
            if server.0.try_wait().unwrap().is_some() {
                let err = fs::read_to_string(&stderr_log).unwrap();
                panic!("bridge exited early:\nstdout:\n{output}\nstderr:\n{err}");
            }
            assert!(start.elapsed() < TIMEOUT, "bridge listen timed out");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn finish(&mut self, log_dir: &Path) -> String {
        let start = Instant::now();
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                let out = fs::read_to_string(log_dir.join("bridge.stdout")).unwrap();
                let err = fs::read_to_string(log_dir.join("bridge.stderr")).unwrap();
                assert!(
                    status.success(),
                    "bridge failed ({status}):\nstdout:\n{out}\nstderr:\n{err}"
                );
                return out;
            }
            assert!(start.elapsed() < TIMEOUT, "bridge did not finish");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn rift_web_package_checks_and_examples_pass() {
    let output = Command::new(RIFT)
        .args([
            "check",
            concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-web"),
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        output.status.success()
            && stdout.contains("0 error(s), 0 lint(s), 0 of ")
            && stdout.contains("example(s) failed"),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

const POOL_PROGRAM: &str = r#"module app
import web_db
import web_pg

function config() -> web_pg.PgConfig {
  return web_pg.default_config("127.0.0.1", PORT, "reader", "pencil", "postgres")
}

function worker(pool: web_pg.PgPool, id: I64) -> Result<I64, web_db.DbError>
effects { net, clock }
{
  const conn = web_pg.pool_acquire_within(pool, 10000)?
  const res = web_pg.query_one(conn, "SELECT $1::bigint AS id, pg_backend_pid()::bigint AS pid, pg_sleep(0.02)", [web_db.SqlValue.Int(id)])
  web_pg.pool_release(pool, conn)
  const out = res?
  const row = match out.row {
    Some(r) => r
    None => { return Err(web_db.db_error("TEST", "missing worker row")) }
  }
  if web_db.row_int(row, "id")? != id {
    return Err(web_db.db_error("TEST", "wrong worker id"))
  }
  return web_db.row_int(row, "pid")
}

function waiter_pid(pool: web_pg.PgPool) -> Result<I64, web_db.DbError>
effects { net, clock }
{
  const conn = web_pg.pool_acquire_within(pool, 10000)?
  const res = web_pg.query_one(conn, "SELECT pg_backend_pid()::bigint AS pid", [])
  web_pg.pool_release(pool, conn)
  const out = res?
  const row = match out.row {
    Some(r) => r
    None => { return Err(web_db.db_error("TEST", "missing waiter row")) }
  }
  return web_db.row_int(row, "pid")
}

function distinct_count(values: List<I64>) -> I64 {
  var seen: List<I64> = []
  for v in values {
    if !list_contains<I64>(seen, v) {
      seen = list_push<I64>(seen, v)
    }
  }
  return list_length<I64>(seen)
}

function run_pool_suite() -> Result<Unit, web_db.DbError>
effects { net, fs, clock, random, io }
{
  const cfg = config()
  match web_pg.pool_open(cfg, "disable", "", 0) {
    Ok(p) => { web_pg.pool_close(p) return Err(web_db.db_error("TEST", "accepted size 0")) }
    Err(_) => {}
  }
  match web_pg.pool_open(cfg, "bogus", "", 2) {
    Ok(p) => { web_pg.pool_close(p) return Err(web_db.db_error("TEST", "accepted invalid ssl_mode")) }
    Err(e) => { if e.code != "08000" { return Err(e) } }
  }

  const pool = web_pg.pool_open(cfg, "disable", "", 2)?
  // Close on errors too. A waiting pool actor masks the original failure.
  const result = exercise_pool(pool)
  web_pg.pool_close(pool)
  const _ = result?
  web_pg.pool_close(pool)

  match web_pg.pool_acquire_within(pool, 1000) {
    Ok(_) => return Err(web_db.db_error("TEST", "acquired from closed pool"))
    Err(e) => { if e.code != "POOL" { return Err(e) } }
  }
  match web_pg.pool_acquire(pool) {
    Ok(_) => return Err(web_db.db_error("TEST", "blocking acquire succeeded on closed pool"))
    Err(e) => { if e.code != "POOL" { return Err(e) } }
  }

  print("POOL OK")
  return Ok(())
}

function exercise_pool(pool: web_pg.PgPool) -> Result<Unit, web_db.DbError>
effects { net, clock }
{
  var tasks: List<Task<Result<I64, web_db.DbError>>> = []
  for id in list_range(0, 6) {
    tasks = list_push<Task<Result<I64, web_db.DbError>>>(tasks, spawn worker(pool, id))
  }
  var pids: List<I64> = []
  for task in tasks {
    pids = list_push<I64>(pids, wait<Result<I64, web_db.DbError>>(task)?)
  }
  const unique_pids = distinct_count(pids)
  if unique_pids < 1 || unique_pids > 2 {
    return Err(web_db.db_error("TEST", "pool exceeded max_conns=2: saw " + text_of_int(unique_pids)))
  }

  const c1 = web_pg.pool_acquire_within(pool, 5000)?
  const c2 = web_pg.pool_acquire_within(pool, 5000)?
  const r1 = web_pg.query_one(c1, "SELECT pg_backend_pid()::bigint AS pid", [])?
  const pid1 = match r1.row {
    Some(r) => web_db.row_int(r, "pid")?
    None => { return Err(web_db.db_error("TEST", "missing pid1")) }
  }

  match web_pg.pool_acquire_within(pool, 60) {
    Ok(extra) => {
      web_pg.pool_release(pool, extra)
      return Err(web_db.db_error("TEST", "acquired connection from exhausted pool"))
    }
    Err(e) => {
      if e.code != "POOL" || e.message != timed_out() {
        return Err(web_db.db_error("TEST", "unexpected exhaustion error: " + web_db.format_error(e)))
      }
    }
  }

  // Break c1, start a waiter while c2 is still held, then discard c1 so the waiter gets a replacement.
  net_close(c1.socket)
  match web_pg.query_one(c1, "SELECT 1", []) {
    Ok(_) => return Err(web_db.db_error("TEST", "query on broken socket succeeded"))
    Err(e) => { if e.code != "IO" { return Err(e) } }
  }
  const replacement_task = spawn waiter_pid(pool)
  sleep_ms(30)
  web_pg.pool_discard(pool, c1)
  const pid_new = wait<Result<I64, web_db.DbError>>(replacement_task)?
  if pid_new == pid1 {
    return Err(web_db.db_error("TEST", "replacement reused discarded backend pid"))
  }

  web_pg.pool_release(pool, c2)
  return Ok(())
}

function main() -> Result<Unit, Text>
effects { net, fs, clock, random, io }
{
  return match run_pool_suite() {
    Ok(_) => Ok(())
    Err(e) => Err(web_db.format_error(e))
  }
}
"#;

#[test]
fn postgres_16_actor_pool_concurrency_discard_timeout_and_close() {
    let Some(bin) = pg_bin() else {
        eprintln!("Skipping live pool test. PostgreSQL 16 initdb and postgres are missing.");
        return;
    };
    let project = Project::new("pool", &["web_db.rift", "web_pg.rift"]);
    let cluster_dir = TestDir::new("rift-pg-pool-cluster");
    let cluster = Cluster::start(bin, &cluster_dir);
    project.program(&POOL_PROGRAM.replace("PORT", &cluster.port.to_string()));
    let output = checked(&mut project.rift("run"));
    assert!(output.contains("POOL OK"), "{output}");
}

const BRIDGE_PROGRAM: &str = r#"module app
import web_db
import web_http
import web_pg
import web_ws

function config() -> web_pg.PgConfig {
  return web_pg.default_config("127.0.0.1", PORT, "reader", "pencil", "postgres")
}

function upgrade(server: Listener) -> Result<web_ws.WsConn, Text>
effects { net, clock }
{
  const conn = net_accept_within(server, 20000)?
  const cfg = web_http.ServeConfig { host: "", port: 0, max_body_bytes: 0, max_keep_alive: 1, read_timeout_ms: 10000 }
  var buf = web_http.Input { data: b"", pos: 0 }
  const req = match web_http.read_buffered(conn, cfg, inout buf, 4096) {
    Ok(value) => value
    Err(n) => { return Err(text_of_int(n)) }
  }
  return web_ws.accept(conn, req, bytes_slice(buf.data, buf.pos, bytes_length(buf.data)))
}

function bridge() -> Result<Unit, Text>
effects { net, clock, random, io }
{
  const server = net_listen("127.0.0.1:0")?
  const listener_conn = match web_pg.connect(config()) {
    Ok(c) => c
    Err(e) => { return Err(web_db.format_error(e)) }
  }
  const publisher_conn = match web_pg.connect(config()) {
    Ok(c) => c
    Err(e) => { web_pg.close(listener_conn) return Err(web_db.format_error(e)) }
  }

  // Validate SQL identifier checks on listen and unlisten.
  match web_pg.listen(listener_conn, "bad; DROP TABLE x") {
    Ok(_) => return Err("accepted unsafe listen channel")
    Err(e) => { if e.code != "PROTOCOL" { return Err(web_db.format_error(e)) } }
  }
  match web_pg.unlisten(listener_conn, "1bad") {
    Ok(_) => return Err("accepted unsafe unlisten channel")
    Err(e) => { if e.code != "PROTOCOL" { return Err(web_db.format_error(e)) } }
  }

  const pub_pid_out = match web_pg.query_one(publisher_conn, "SELECT pg_backend_pid()::bigint AS pid", []) {
    Ok(r) => r
    Err(e) => { return Err(web_db.format_error(e)) }
  }
  const pub_pid = match pub_pid_out.row {
    Some(row) => match web_db.row_int(row, "pid") {
      Ok(v) => v
      Err(e) => { return Err(web_db.format_error(e)) }
    }
    None => { return Err("missing publisher pid") }
  }

  match web_pg.listen(listener_conn, "live_events") {
    Ok(_) => {}
    Err(e) => { return Err(web_db.format_error(e)) }
  }

  // Verify notifications arriving before/during a normal query are buffered without breaking queries.
  match web_pg.notify(publisher_conn, "live_events", "buffered-during-query") {
    Ok(_) => {}
    Err(e) => { return Err(web_db.format_error(e)) }
  }
  const check_row = match web_pg.query_one(listener_conn, "SELECT 42::bigint AS n", []) {
    Ok(r) => r
    Err(e) => { return Err(web_db.format_error(e)) }
  }
  if check_row.row != Some(web_db.make_row(["n"], [web_db.SqlValue.Int(42)])) {
    return Err("normal query failed with pending notification")
  }
  match web_pg.wait_notification(listener_conn, 0) {
    Ok(Some(note)) => {
      if note.channel != "live_events" || note.payload != "buffered-during-query" || note.pid != pub_pid {
        return Err("buffered notification mismatch")
      }
    }
    Ok(None) => return Err("lost buffered notification")
    Err(e) => return Err(web_db.format_error(e))
  }
  match web_pg.wait_notification(listener_conn, 40) {
    Ok(None) => {}
    Ok(Some(_)) => return Err("unexpected extra notification")
    Err(e) => return Err(web_db.format_error(e))
  }

  // Announce listening WebSocket address now that PostgreSQL LISTEN is active.
  print(net_listener_address(server))
  const ws = upgrade(server)?
  const trigger = match web_ws.recv(ws, 10000)? {
    web_ws.WsMessage.Text(s) => s
    _ => { return Err("expected WebSocket text trigger") }
  }
  match web_pg.notify(publisher_conn, "live_events", trigger) {
    Ok(_) => {}
    Err(e) => { return Err(web_db.format_error(e)) }
  }
  const pushed = match web_pg.wait_notification(listener_conn, 5000) {
    Ok(Some(note)) => note
    Ok(None) => { return Err("timed out waiting for live notification") }
    Err(e) => { return Err(web_db.format_error(e)) }
  }
  if pushed.pid != pub_pid {
    return Err("wrong notification sender pid")
  }
  web_ws.send_text(ws, pushed.channel + ":" + pushed.payload)?
  match web_ws.recv(ws, 10000)? {
    web_ws.WsMessage.Close(_, _) => {}
    _ => return Err("expected WebSocket close")
  }

  // Verify UNLISTEN stops further notifications.
  match web_pg.unlisten(listener_conn, "live_events") {
    Ok(_) => {}
    Err(e) => { return Err(web_db.format_error(e)) }
  }
  match web_pg.notify(publisher_conn, "live_events", "after-unlisten") {
    Ok(_) => {}
    Err(e) => { return Err(web_db.format_error(e)) }
  }
  match web_pg.wait_notification(listener_conn, 40) {
    Ok(None) => {}
    Ok(Some(_)) => return Err("received notification after UNLISTEN")
    Err(e) => return Err(web_db.format_error(e))
  }

  web_pg.close(listener_conn)
  web_pg.close(publisher_conn)
  net_close_listener(server)
  print("BRIDGE OK")
  return Ok(())
}

function main() -> Result<Unit, Text>
effects { net, clock, random, io }
{
  return bridge()
}
"#;

const WS_HANDSHAKE: &str = "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";

fn ws_masked_frame(first: u8, data: &[u8]) -> Vec<u8> {
    assert!(data.len() <= 125);
    let key = [0x37, 0xfa, 0x21, 0x3d];
    let mut wire = vec![first, 128 | data.len() as u8];
    wire.extend(key);
    wire.extend(data.iter().enumerate().map(|(i, b)| b ^ key[i % 4]));
    wire
}

fn ws_read_server_frame<R: Read>(reader: &mut R) -> (u8, Vec<u8>) {
    let mut head = [0u8; 2];
    reader.read_exact(&mut head).unwrap();
    let opcode = head[0] & 0x0f;
    assert_eq!(head[1] & 0x80, 0, "server frames must be unmasked");
    let len = match head[1] & 0x7f {
        126 => {
            let mut ext = [0u8; 2];
            reader.read_exact(&mut ext).unwrap();
            u16::from_be_bytes(ext) as usize
        }
        n => n as usize,
    };
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).unwrap();
    (opcode, payload)
}

#[test]
fn postgres_16_listen_notify_websocket_bridge_and_replay() {
    let Some(bin) = pg_bin() else {
        eprintln!("Skipping live LISTEN/NOTIFY bridge test. PostgreSQL 16 is missing.");
        return;
    };
    let project = Project::new(
        "bridge",
        &["web_db.rift", "web_http.rift", "web_pg.rift", "web_ws.rift"],
    );
    let cluster_dir = TestDir::new("rift-pg-bridge-cluster");
    let cluster = Cluster::start(bin, &cluster_dir);
    project.program(&BRIDGE_PROGRAM.replace("PORT", &cluster.port.to_string()));

    let trace = cluster_dir.join("bridge.trace");
    let mut cmd = project.rift("run");
    cmd.arg("--record").arg(&trace);
    let (mut server, addr) = BridgeServer::start(&mut cmd, &cluster_dir);

    let mut conn = TcpStream::connect(&addr).unwrap();
    conn.set_read_timeout(Some(TIMEOUT)).unwrap();
    conn.write_all(WS_HANDSHAKE.as_bytes()).unwrap();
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

    // Trigger pg_notify on the server and read back the pushed WebSocket text frame.
    let trigger_msg = "hello-from-postgres";
    reader
        .get_mut()
        .write_all(&ws_masked_frame(0x81, trigger_msg.as_bytes()))
        .unwrap();
    let (opcode, payload) = ws_read_server_frame(&mut reader);
    assert_eq!(opcode, 1);
    assert_eq!(
        String::from_utf8(payload).unwrap(),
        format!("live_events:{trigger_msg}")
    );

    // Close the WebSocket cleanly and await server completion.
    reader
        .get_mut()
        .write_all(&ws_masked_frame(0x88, &[0x03, 0xe8]))
        .unwrap();
    let (close_op, _) = ws_read_server_frame(&mut reader);
    assert_eq!(close_op, 8);
    drop(reader);

    let live_output = server.finish(&cluster_dir);
    assert!(live_output.contains("BRIDGE OK"), "{live_output}");

    // Stop PostgreSQL completely and replay the entire bridge offline.
    let port = cluster.port;
    drop(cluster);
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());

    let replay_output = checked(project.rift("run").arg("--replay").arg(&trace));
    assert_eq!(replay_output, live_output);
}

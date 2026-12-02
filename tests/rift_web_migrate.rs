//! Run the same migration plan against both databases and replay it offline.

mod common;

use common::TestDir;
use std::env;
use std::fs;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

const RIFT: &str = env!("CARGO_BIN_EXE_rift");
const PACKAGE: &str = "packages/rift-web";

fn output(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn package_checks_with_examples() {
    let check = output(Command::new(RIFT).args(["check", PACKAGE]));
    assert!(check.contains("0 error(s), 0 lint(s), 0 of "), "{check}");
}

// The two drivers have different connection types and effects.
const SESSION: &str = r#"module test
import web_migrate
import web_db
import DRIVER

function run_plan(conn: CONNECTION) -> Result<Unit, web_db.DbError>
effects { EFFECTS }
{
  const first = web_migrate.migration(1, "user's table", "CREATE TABLE users(id BIGINT PRIMARY KEY)")
  const second = web_migrate.migration(2, "seed", "INSERT INTO users VALUES (42)")
  const third = web_migrate.migration(3, "index", "CREATE INDEX users_id ON users(id)")
  match MIGRATE(conn, [second, first]) {
    Ok(_) => return Err(web_db.db_error("TEST", "accepted an unordered plan"))
    Err(e) => { if e.code != "PLAN" { return Err(e) } }
  }
  if count_tables(conn, "_rift_migrations")? != 0 { return Err(web_db.db_error("TEST", "invalid plan created history")) }
  const initial = MIGRATE(conn, [first, second])?
  if initial.applied != [1, 2] || initial.skipped != [] { return Err(web_db.db_error("TEST", "initial report")) }
  const repeat = MIGRATE(conn, [first, second])?
  if repeat.applied != [] || repeat.skipped != [1, 2] { return Err(web_db.db_error("TEST", "repeat report")) }
  const increment = MIGRATE(conn, [first, second, third])?
  if increment.applied != [3] || increment.skipped != [1, 2] { return Err(web_db.db_error("TEST", "incremental report")) }
  const history = APPLIED(conn)?
  if list_length<web_migrate.AppliedMigration>(history) != 3 { return Err(web_db.db_error("TEST", "history length")) }
  var i = 0
  for item in [first, second, third] {
    const row = history[i]
    if row.version != item.version || row.name != item.name || row.checksum != web_migrate.checksum(item.sql) {
      return Err(web_db.db_error("TEST", "wrong history row"))
    }
    i = i + 1
  }
  const pending = web_migrate.migration(4, "pending", "CREATE TABLE pending(id BIGINT)")
  const last = web_migrate.migration(5, "last", "CREATE TABLE last_item(id BIGINT)")
  const _ = MIGRATE(conn, [last])?
  for changed in [web_migrate.migration(5, last.name, last.sql + " "), web_migrate.migration(5, "renamed", last.sql)] {
    match MIGRATE(conn, [pending, changed]) {
      Ok(_) => return Err(web_db.db_error("TEST", "accepted a changed migration"))
      Err(e) => { if e.code != "CHECKSUM" { return Err(e) } }
    }
  }
  if count_tables(conn, "pending")? != 0 { return Err(web_db.db_error("TEST", "wrote before checking history")) }
  const before = APPLIED(conn)?
  if list_length<web_migrate.AppliedMigration>(before) != 4 { return Err(web_db.db_error("TEST", "tamper check changed history")) }
  const broken = web_migrate.migration(6, "broken", "CREATE TABLE partial(id BIGINT); INSERT INTO missing_table VALUES (1)")
  match MIGRATE(conn, [broken]) {
    Ok(_) => return Err(web_db.db_error("TEST", "accepted a failed migration"))
    Err(e) => { if e.code != "SQL_ERROR" { return Err(e) } }
  }
  if count_tables(conn, "partial")? != 0 || APPLIED(conn)? != before {
    return Err(web_db.db_error("TEST", "failed migration changed the database"))
  }
  const deferred = web_migrate.migration(6, "deferred", "CREATE TABLE partial(id BIGINT REFERENCES users(id) DEFERRABLE INITIALLY DEFERRED); INSERT INTO partial VALUES (99)")
  match MIGRATE(conn, [deferred]) {
    Ok(_) => return Err(web_db.db_error("TEST", "committed an invalid reference"))
    Err(e) => { if e.code != "FK_ERROR" { return Err(e) } }
  }
  if count_tables(conn, "partial")? != 0 || APPLIED(conn)? != before {
    return Err(web_db.db_error("TEST", "failed commit changed the database"))
  }
  const retry = MIGRATE(conn, [web_migrate.migration(6, "fixed", "CREATE TABLE partial(id BIGINT)")])?
  if retry.applied != [6] { return Err(web_db.db_error("TEST", "retry failed")) }
  return Ok(())
}

function count_tables(conn: CONNECTION, name: Text) -> Result<I64, web_db.DbError>
effects { EFFECTS }
{
  const rows = DRIVER.query(conn, "CATALOG_QUERY", [web_db.SqlValue.Text(name)])?QUERY_RESULT
  return web_db.row_int(rows.rows[0], "n")
}

function session() -> Result<Unit, web_db.DbError>
effects { OPEN_EFFECTS }
{
  const conn = OPEN_DATABASE?
  const result = run_plan(conn)
  CLOSE_DATABASE
  return result
}

function main() -> Result<Unit, Text>
effects { OPEN_EFFECTS, io }
{
  match session() {
    Err(e) => return Err(web_db.format_error(e))
    Ok(_) => { print("migrations passed") return Ok(()) }
  }
}
"#;

fn fixture(driver: &str, source: String) -> TestDir {
    let dir = TestDir::new(&format!("migrate-{driver}"));
    for name in ["web_auth", "web_db", "web_migrate", "web_pg", "web_sqlite"] {
        let file = format!("{name}.rift");
        fs::copy(Path::new(PACKAGE).join(&file), dir.join(file)).unwrap();
    }
    let program = source
        .replace("DRIVER", &format!("web_{driver}"))
        .replace("MIGRATE", &format!("web_migrate.migrate_{driver}"))
        .replace("APPLIED", &format!("web_migrate.applied_{driver}"));
    fs::write(dir.join("test.rift"), program).unwrap();
    dir
}

fn run(dir: &Path, flag: &str) -> String {
    output(
        Command::new(RIFT)
            .current_dir(dir)
            .args(["run", ".", flag, "session.trace"]),
    )
}

#[test]
fn sqlite_migrations_and_offline_replay() {
    let dir = fixture(
        "sqlite",
        SESSION
            .replace("CONNECTION", "web_sqlite.SqliteConn")
            .replace("OPEN_EFFECTS", "ffi")
            .replace("EFFECTS", "ffi")
            .replace("OPEN_DATABASE", r#"web_sqlite.open("session.db")"#)
            .replace("CLOSE_DATABASE", "web_sqlite.close(conn)?")
            .replace(
                "CATALOG_QUERY",
                "SELECT COUNT(*) AS n FROM sqlite_master WHERE type='table' AND name=?",
            )
            .replace("QUERY_RESULT", "")
            .replace("FK_ERROR", "19")
            .replace("SQL_ERROR", "1"),
    );
    let recorded = run(&dir, "--record");
    assert_eq!(recorded, "migrations passed\n");
    let db = dir.join("session.db");
    fs::remove_file(&db).unwrap();
    assert_eq!(run(&dir, "--replay"), recorded);
    assert!(!db.exists());
}

fn postgres_bin() -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .chain([PathBuf::from("/opt/homebrew/opt/postgresql@16/bin")])
        .find(|dir| {
            ["postgres", "initdb"].iter().all(|tool| {
                Command::new(dir.join(tool))
                    .arg("--version")
                    .output()
                    .is_ok_and(|out| {
                        out.status.success()
                            && String::from_utf8_lossy(&out.stdout).contains(" 16.")
                    })
            })
        })
}

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        self.0.wait().unwrap();
    }
}

#[test]
fn postgres_16_migrations_and_offline_replay() {
    let Some(bin) = postgres_bin() else {
        eprintln!("Skipping live test. PostgreSQL 16 initdb and postgres are missing.");
        return;
    };
    let cluster = TestDir::new("migrate-pg-cluster");
    let data = cluster.join("data");
    output(
        Command::new(bin.join("initdb"))
            .args([
                "-A",
                "trust",
                "-U",
                "tester",
                "--no-locale",
                "-E",
                "UTF8",
                "-D",
            ])
            .arg(&data),
    );
    let port = TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let log_path = cluster.join("server.log");
    let log = fs::File::create(&log_path).unwrap();
    let mut server = Server(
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
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let start = Instant::now();
    loop {
        let log = fs::read_to_string(&log_path).unwrap();
        if log.contains("database system is ready to accept connections") {
            break;
        }
        assert!(
            server.0.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(30),
            "{log}"
        );
        thread::sleep(Duration::from_millis(25));
    }
    let dir = fixture("pg", SESSION
        .replace("CONNECTION", "web_pg.PgConn")
        .replace("OPEN_EFFECTS", "net, clock, random")
        .replace("EFFECTS", "net, clock")
        .replace("OPEN_DATABASE", &format!(r#"web_pg.connect(web_pg.default_config("127.0.0.1", {port}, "tester", "", "postgres"))"#))
        .replace("CLOSE_DATABASE", "web_pg.close(conn)")
        .replace("CATALOG_QUERY", "SELECT COUNT(*) AS n FROM pg_tables WHERE schemaname=current_schema() AND tablename=$1")
        .replace("QUERY_RESULT", ".result")
        .replace("FK_ERROR", "23503").replace("SQL_ERROR", "42P01"));
    let recorded = run(&dir, "--record");
    assert_eq!(recorded, "migrations passed\n");
    output(
        Command::new(bin.join("pg_ctl"))
            .arg("-D")
            .arg(&data)
            .args(["stop", "-m", "fast", "-w"]),
    );
    drop(server);
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    assert_eq!(run(&dir, "--replay"), recorded);
}

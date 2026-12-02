//! Exercise the packaged driver through the CLI and the standalone C backend.

mod common;

use std::{fs, process::Command};

const RIFT: &str = env!("CARGO_BIN_EXE_rift");
const PACKAGE: &str = "packages/rift-web";

fn output(command: &mut Command) -> String {
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "{command:?}\n{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}

#[test]
fn package_checks_without_lints() {
    let check = output(Command::new(RIFT).args(["check", PACKAGE]));
    assert!(check.contains("0 error(s), 0 lint(s)"), "{check}");
}

const SESSION: &str = r#"module app
import web_db
import web_sqlite

function session(db: web_sqlite.SqliteConn) -> Result<Text, web_db.DbError>
effects { ffi }
{
  web_sqlite.exec_script(db, "CREATE TABLE t(id INTEGER PRIMARY KEY, n, f, s UNIQUE, b, data, empty); CREATE TABLE child(id REFERENCES t(id));")?
  const attack = "' OR 1=1 --"
  const data = bytes_of_list([u8_wrap(0), u8_wrap(255), u8_wrap(128), u8_wrap(0)])
  const params = [web_db.SqlValue.Null, web_db.SqlValue.Float(3.25), web_db.SqlValue.Text(attack), web_db.SqlValue.Bool(true), web_db.SqlValue.Blob(data), web_db.SqlValue.Blob(bytes_empty())]
  web_sqlite.begin_immediate(db)?
  const insert = "INSERT INTO t(n,f,s,b,data,empty) VALUES(?,?,?,?,?,?)"
  if web_sqlite.exec(db, insert, params)? != 1 { return Ok("insert count") }
  const id = web_sqlite.last_insert_rowid(db)
  if id != 1 { return Ok("insert id") }
  web_sqlite.commit(db)?
  const row = match web_sqlite.query_one(db, "SELECT n,f,s,b,data,empty FROM t WHERE id=?", [web_db.SqlValue.Int(id)])? {
    Some(r) => r
    None => { return Ok("missing row") }
  }
  if row.columns != ["n", "f", "s", "b", "data", "empty"] { return Ok("column names") }
  if row.values != list_set<web_db.SqlValue>(params, 3, web_db.SqlValue.Int(1)) { return Ok("column values") }
  const updated = web_sqlite.exec(db, "UPDATE t SET s=? WHERE s=?", [web_db.SqlValue.Text("updated"), web_db.SqlValue.Text(attack)])?
  if updated != 1 { return Ok("update count") }
  const injected = web_sqlite.query_one(db, "SELECT id FROM t WHERE s=?", [web_db.SqlValue.Text(attack)])?
  if injected != None { return Ok("injection") }
  web_sqlite.begin(db)?
  if web_sqlite.exec(db, "DELETE FROM t", [])? != 1 { return Ok("delete count") }
  if web_sqlite.query_one(db, "SELECT id FROM t", [])? != None { return Ok("delete") }
  web_sqlite.rollback(db)?
  const rows = web_sqlite.query(db, "SELECT s FROM t UNION ALL SELECT 'second'", [])?
  if rows.rows_affected != 0 || list_length<web_db.Row>(rows.rows) != 2 { return Ok("query count") }
  if web_db.row_text(rows.rows[0], "s")? != "updated" || web_db.row_text(rows.rows[1], "s")? != "second" { return Ok("rollback") }
  const written = web_sqlite.query(db, "UPDATE t SET b=0 RETURNING b", [])?
  if written.rows_affected != 1 || written.rows[0].values != [web_db.SqlValue.Int(0)] { return Ok("returning") }
  const ddl = web_sqlite.query(db, "CREATE INDEX by_s ON t(s)", [])?
  if ddl.rows_affected != 0 { return Ok("DDL change count") }
  match web_sqlite.exec(db, "INSERT INTO child VALUES(2)", []) {
    Err(e) => { if e.code != "19" || !text_contains(e.message, "FOREIGN KEY") { return Ok("constraint error") } }
    Ok(_) => return Ok("missing constraint")
  }
  match web_sqlite.query(db, "SELECT ?", []) {
    Err(e) => { if e.code != "25" { return Ok("parameter error") } }
    Ok(_) => return Ok("missing parameter error")
  }
  match web_sqlite.exec(db, "INSRT", []) {
    Err(e) => { if e.code != "1" { return Ok("prepare error") } }
    Ok(_) => return Ok("missing prepare error")
  }
  return Ok("session passed")
}

function main() -> Unit
effects { ffi, io }
{
  const db = match OPEN_DATABASE {
    Ok(c) => c
    Err(e) => { print(web_db.format_error(e)) return }
  }
  match session(db) {
    Ok(message) => { print(message) }
    Err(e) => { print(web_db.format_error(e)) }
  }
  match web_sqlite.close(db) {
    Ok(_) => { print("closed") }
    Err(e) => { print(web_db.format_error(e)) }
  }
}
"#;

fn fixture(open: &str) -> common::TestDir {
    let dir = common::TestDir::new("web-sqlite");
    for file in ["web_db.rift", "web_sqlite.rift"] {
        fs::copy(format!("{PACKAGE}/{file}"), dir.join(file)).unwrap();
    }
    fs::write(dir.join("app.rift"), SESSION.replace("OPEN_DATABASE", open)).unwrap();
    dir
}

const EXPECTED: &str = "session passed\nclosed\n";

#[test]
fn memory_session() {
    let dir = fixture("web_sqlite.open_memory()");
    assert_eq!(output(Command::new(RIFT).arg("run").arg(&dir)), EXPECTED);
}

#[test]
fn file_session_replays_after_database_deletion() {
    let dir = fixture(r#"web_sqlite.open("session.db")"#);
    let run = |flag| {
        output(
            Command::new(RIFT)
                .current_dir(&dir)
                .args(["run", ".", flag, "session.trace"]),
        )
    };
    let recorded = run("--record");
    assert_eq!(recorded, EXPECTED);
    let db = dir.join("session.db");
    assert!(fs::metadata(&db).unwrap().len() > 0);
    fs::remove_file(&db).unwrap();
    assert_eq!(run("--replay"), recorded);
    assert!(!db.exists());
}

#[test]
fn standalone_c_session() {
    let dir = fixture("web_sqlite.open_memory()");
    let binary = dir.join("session");
    output(
        Command::new(RIFT)
            .args(["build", "--aot-c"])
            .arg(&dir)
            .arg("-o")
            .arg(&binary),
    );
    assert_eq!(output(&mut Command::new(binary)), EXPECTED);
}

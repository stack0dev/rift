//! Exercise the PostgreSQL client through the Rift CLI.

mod common;

use std::env;
use std::fs;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::TestDir;

struct Project(TestDir);

impl Project {
    fn new(label: &str) -> Self {
        let dir = TestDir::new(&format!("rift-pg-{label}"));
        for name in ["web_db.rift", "web_pg.rift"] {
            fs::copy(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("packages/rift-web")
                    .join(name),
                dir.join(name),
            )
            .unwrap();
        }
        Self(dir)
    }

    fn program(&self, source: &str) {
        fs::write(self.0.join("test.rift"), source).unwrap();
    }

    fn rift(&self, action: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rift"));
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

#[test]
fn crypto_and_wire_vectors() {
    let project = Project::new("vectors");
    project.program(r#"module test
import web_pg
import web_db

function vectors() -> Result<Unit,web_db.DbError> {
  if hex_of_bytes(web_pg.sha256(b"abc")) != "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad" { return Err(web_db.db_error("TEST","SHA-256")) }
  if hex_of_bytes(web_pg.md5(b"abc")) != "900150983cd24fb0d6963f7d28e17f72" { return Err(web_db.db_error("TEST","MD5")) }
  var key = b""
  for _ in list_range(0,20) { key = bytes_push(key,11) }
  if hex_of_bytes(web_pg.hmac(web_pg.hmac_key(key),b"Hi There")) != "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7" { return Err(web_db.db_error("TEST","HMAC-SHA-256")) }
  const salt = web_pg.unbase64("W22ZaJ0SNY7soEsUEjb6gQ==")?
  if hex_of_bytes(web_pg.salted_password("pencil",salt,4096)) != "c4a49510323ab4f952cac1fa99441939e78ea74d6be81ddf7096e87513dc615d" {
    return Err(web_db.db_error("TEST","PBKDF2 block"))
  }
  const nonce = "rOprNGfwEbeRWgbNEkqO"
  const both = nonce + "%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0"
  const proof = web_pg.scram_proof("pencil","n=user,r="+nonce,nonce,"r="+both+",s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096")?
  if proof.final_message != "c=biws,r=" + both + ",p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ=" || proof.verifier != "v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=" { return Err(web_db.db_error("TEST","SCRAM exchange")) }
  web_pg.verify_server(proof.verifier, bytes_of_text(proof.verifier + ",a=extension"))?
  match web_pg.verify_server(proof.verifier,b"v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G0=") {
    Ok(_) => return Err(web_db.db_error("TEST","accepted a different server signature"))
    Err(_) => {}
  }
  for challenge in ["r=other,s=YQ==,i=1","r=nonce,s=YQ==,i=1","r=nonce1,s=Y!==,i=1","r=nonce1,s=YQ==,i=-1","r=nonce1,s=YQ==,i=1,","r=nonce1,s=YQ==,i=1,r=duplicate"] {
    match web_pg.scram_proof("pass","n=u,r=nonce","nonce",challenge) {
      Ok(_) => return Err(web_db.db_error("TEST","accepted invalid SCRAM challenge"))
      Err(_) => {}
    }
  }
  if web_pg.prepared_password(text_of_codes([73,173,88,160,8548])) != "IX V" ||
    web_pg.prepared_password(text_of_codes([101,769])) != "é" ||
    web_pg.prepared_password(text_of_codes([4352,4449,4520])) != "각" ||
    web_pg.prepared_password(text_of_codes([1575,8548])) != text_of_codes([1575,8548]) { return Err(web_db.db_error("TEST","SASLprep mismatch")) }
  const cfg = web_pg.default_config("localhost",5432,"u","p","db")
  if web_pg.startup(cfg) != b"\0\0\0\x31\0\x03\0\0user\0u\0database\0db\0client_encoding\0UTF8\0\0" { return Err(web_db.db_error("TEST","startup packet")) }
  const err = web_pg.parse_error(b"SERROR\0C23505\0Mduplicate\0\0")
  if err != web_db.db_error("23505","duplicate") { return Err(web_db.db_error("TEST","ErrorResponse")) }
  const cols = web_pg.description(b"\0\x01id\0\0\0\0\0\0\0\0\0\0\x17\0\x04\xff\xff\xff\xff\0\0")?
  if cols.names != ["id"] || cols.oids != [23] { return Err(web_db.db_error("TEST","RowDescription")) }
  const row = web_pg.data_row(cols,b"\0\x01\0\0\0\x02-9")?
  if row.values != [web_db.SqlValue.Int(-9)] { return Err(web_db.db_error("TEST","DataRow integer")) }
  if web_pg.data_row(cols,b"\0\x01\xff\xff\xff\xff")? != web_db.make_row(["id"],[web_db.SqlValue.Null]) { return Err(web_db.db_error("TEST","DataRow null")) }
  match web_pg.data_row(cols,b"\0\x01\0\0\0\x04x") { Ok(_) => return Err(web_db.db_error("TEST","truncated DataRow")) Err(_) => {} }
  return Ok(())
}

function main() -> Result<Unit,Text> {
  return match vectors() { Ok(_) => Ok(()) Err(e) => Err(web_db.format_error(e)) }
}
"#);
    checked(&mut project.rift("run"));
}

#[test]
fn every_split_of_a_frame_preserves_the_next_frame() {
    let project = Project::new("frames");
    project.program(r#"module test
import web_pg
import web_db

function frames(reader: Conn, writer: Conn) -> Result<Unit,Text>
effects {net,clock}
{
  const conn = web_pg.PgConn {socket:reader,unread:channel<Bytes>(1),timeout_ms:2000}
  const first = b"C\0\0\0\x0eUPDATE 19\0"
  const next = b"Z\0\0\0\x05I"
  for cut in list_range(0,bytes_length(first)+1) {
    const prefix = bytes_slice(first,0,cut)
    net_write(writer,bytes_concat(bytes_slice(first,cut,bytes_length(first)),next))?
    match web_pg.read_frame(conn,prefix) {
      Ok(f) => {
        if f.tag != b'C' || f.body != b"UPDATE 19\0" { return Err("wrong command frame") }
        match web_pg.read_frame(conn,f.rest) {
          Ok(z) => { if z.tag != b'Z' || z.body != b"I" || z.rest != b"" { return Err("wrong ready frame") } }
          Err(e) => return Err(web_db.format_error(e))
        }
      }
      Err(e) => return Err(web_db.format_error(e))
    }
  }
  match web_pg.read_frame(conn,bytes_concat(first,next)) {
    Ok(f) => { if f.rest != next { return Err("lost buffered frame") } }
    Err(e) => return Err(web_db.format_error(e))
  }
  net_close(writer)
  match web_pg.read_frame(conn,b"D\0\0\0\x08xx") {
    Err(e) => { if e.code != "IO" { return Err(web_db.format_error(e)) } }
    Ok(_) => return Err("accepted a truncated frame")
  }
  net_close(reader)
  return Ok(())
}

function main() -> Result<Unit,Text>
effects {net,clock}
{
  const listener = net_listen("127.0.0.1:0")?
  const writer = net_connect(net_listener_address(listener))?
  const reader = net_accept(listener)?
  net_close_listener(listener)
  return frames(reader,writer)
}
"#);
    checked(&mut project.rift("run"));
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
    fn start(bin: PathBuf, dir: &Path, tls: bool) -> Self {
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
        let hba = data.join("pg_hba.conf");
        if tls {
            fs::write(hba, "hostssl all all 127.0.0.1/32 scram-sha-256\n").unwrap();
            make_certificates(&data);
        } else {
            let defaults = fs::read_to_string(&hba).unwrap();
            let rules = "host template1 reader 127.0.0.1/32 trust\n\
                host postgres pgtest_md5 127.0.0.1/32 md5\n\
                host postgres pgtest_plain 127.0.0.1/32 password\n";
            fs::write(hba, format!("{rules}{defaults}")).unwrap();
        }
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
                if tls { "ssl=on" } else { "ssl=off" },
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
                cluster.process.try_wait().unwrap().is_none()
                    && start.elapsed() < Duration::from_secs(30),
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

const LIVE: &str = r#"module test
import web_db
import web_pg

function config(db: Text) -> web_pg.PgConfig {
  return web_pg.default_config("127.0.0.1",PORT,"reader",text_of_codes([112,101,110,173,99,105,108]),db)
}

function crud() -> Result<Unit,web_db.DbError>
effects {net, clock, random, io}
{
  const conn = web_pg.connect(config("postgres"))?
  const fail = web_db.db_error("TEST","unexpected query result")
  const _ = web_pg.exec_simple(conn,"CREATE TEMP TABLE sample(id bigint primary key, f double precision, s text, b boolean, raw bytea, missing text); CREATE INDEX ON sample(s)")?
  const sql = "INSERT INTO sample VALUES($1,$2,$3,$4,$5,$6)"
  const input = [web_db.SqlValue.Int(-9),web_db.SqlValue.Float(1.25),web_db.SqlValue.Text("a'); DROP TABLE sample; -- é"),web_db.SqlValue.Bool(true),web_db.SqlValue.Blob(b"\0\xff"),web_db.SqlValue.Null]
  const _ = web_pg.begin(conn)?
  if web_pg.exec(conn,sql,input)?.rows_affected != 1 { return Err(fail) }
  const _ = web_pg.commit(conn)?
  match web_pg.exec(conn,sql,input) {
    Ok(_) => return Err(fail)
    Err(e) => { if e.code != "23505" || !text_contains(e.message,"duplicate") { return Err(e) } }
  }
  const row = web_pg.query_one(conn,"SELECT * FROM sample WHERE s=$1",[input[2]])?
  if row.row != Some(web_db.make_row(["id","f","s","b","raw","missing"],input)) { return Err(fail) }
  const first = web_pg.query_one(conn,"SELECT n::smallint AS n FROM generate_series(1,1000) AS n ORDER BY n",[])?
  if first.row != Some(web_db.make_row(["n"],[web_db.SqlValue.Int(1)])) { return Err(fail) }
  const mixed = web_pg.query(conn,"SELECT n::integer AS id, n::real AS value FROM generate_series(1,2) n ORDER BY id",[])?
  if list_length<web_db.Row>(mixed.result.rows) != 2 || mixed.result.rows[1].values != [web_db.SqlValue.Int(2),web_db.SqlValue.Float(2.0)] { return Err(fail) }
  const _ = web_pg.begin(conn)?
  if web_pg.exec(conn,"UPDATE sample SET id=$1",[web_db.SqlValue.Int(11)])?.rows_affected != 1 { return Err(fail) }
  const _ = web_pg.rollback(conn)?
  if web_pg.exec(conn,"DELETE FROM sample WHERE id=$1",[input[0]])?.rows_affected != 1 { return Err(fail) }
  if web_pg.query_one(conn,"SELECT * FROM sample",[])?.row != None { return Err(fail) }
  web_pg.close(conn)
  print("CRUD 23505")
  return Ok(())
}

function other_auth() -> Result<Unit,web_db.DbError>
effects {net,clock,random}
{
  const admin = web_pg.connect(config("template1"))?
  const _ = web_pg.exec_simple(admin,"SET password_encryption='md5'; CREATE ROLE pgtest_md5 LOGIN PASSWORD 'pencil'; CREATE ROLE pgtest_plain LOGIN PASSWORD 'pencil'")?
  web_pg.close(admin)
  for role in ["pgtest_md5","pgtest_plain"] {
    const conn = web_pg.connect(web_pg.default_config("127.0.0.1",PORT,role,"pencil","postgres"))?
    const row = web_pg.query_one(conn,"SELECT current_user AS name",[])?
    if row.row != Some(web_db.make_row(["name"],[web_db.SqlValue.Text(role)])) {
      return Err(web_db.db_error("TEST","wrong password role"))
    }
    web_pg.close(conn)
  }
  return Ok(())
}

function worker(pool: web_pg.PgPool, id: I64) -> Result<I64,web_db.DbError>
effects {net, clock}
{
  const conn = web_pg.pool_acquire(pool)?
  const query = web_pg.query(conn,"SELECT $1::bigint AS worker",[web_db.SqlValue.Int(id)])
  web_pg.pool_release(pool,conn)
  match query {
    Ok(result) => return web_db.row_int(result.result.rows[0],"worker")
    Err(e) => return Err(e)
  }
}

function pool_test() -> Result<Unit,web_db.DbError>
effects {net, clock, random}
{
  other_auth()?
  const pool = web_pg.pool_new(config("template1"),2)?
  var tasks: List<Task<Result<I64,web_db.DbError>>> = []
  for id in list_range(0,8) { tasks = list_push<Task<Result<I64,web_db.DbError>>>(tasks,spawn worker(pool,id)) }
  var id = 0
  for task in tasks {
    if wait<Result<I64,web_db.DbError>>(task)? != id { return Err(web_db.db_error("TEST","wrong worker")) }
    id = id+1
  }
  web_pg.pool_close(pool)
  return Ok(())
}

function tls_refused() -> Result<Unit, Text>
effects { net, clock, random, fs }
{
  const cfg = config("template1")
  match web_pg.connect_with_ssl(cfg, "require", "") {
    Ok(c) => { web_pg.close(c) return Err("connected without required TLS") }
    Err(e) => { if e.code != "08000" { return Err(web_db.format_error(e)) } }
  }
  return match web_pg.connect_with_ssl(cfg, "prefer", "") {
    Ok(c) => { web_pg.close(c) return Ok(()) }
    Err(e) => Err(web_db.format_error(e))
  }
}

function pool_main() -> Result<Unit,Text>
effects {net, clock, random}
{
  return match pool_test() { Ok(_) => Ok(()) Err(e) => Err(web_db.format_error(e)) }
}

function main() -> Result<Unit,Text>
effects {net, clock, random, io}
{
  return match crud() { Ok(_) => Ok(()) Err(e) => Err(web_db.format_error(e)) }
}
"#;

#[test]
fn postgres_16_crud_pool_aot_and_offline_replay() {
    let Some(bin) = pg_bin() else {
        eprintln!("Skipping live tests. PostgreSQL 16 initdb and postgres are missing.");
        return;
    };
    let project = Project::new("live");
    let cluster_dir = TestDir::new("rift-pg-cluster");
    let cluster = Cluster::start(bin, &cluster_dir, false);
    project.program(&LIVE.replace("PORT", &cluster.port.to_string()));
    let trace = cluster_dir.join("session.trace");
    let output = checked(project.rift("run").arg("--record").arg(&trace));
    assert!(output.contains("CRUD 23505"), "{output}");
    checked(project.rift("run").args(["--entry", "test.tls_refused"]));
    checked(project.rift("run").args(["--entry", "test.pool_main"]));
    let client = cluster_dir.join("client");
    checked(project.rift("build").args(["--aot-c", "-o"]).arg(&client));
    assert_eq!(checked(&mut Command::new(client)), output);
    let port = cluster.port;
    drop(cluster);
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    assert_eq!(
        checked(project.rift("run").arg("--replay").arg(trace)),
        output
    );
}

fn make_certificates(dir: &Path) {
    let openssl = |args: &[&str]| {
        checked(Command::new("openssl").current_dir(dir).args(args));
    };
    openssl(&[
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-days",
        "1",
        "-subj",
        "/CN=Rift test CA",
        "-keyout",
        "ca.key",
        "-out",
        "ca.crt",
    ]);
    openssl(&[
        "req",
        "-new",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-subj",
        "/CN=localhost",
        "-keyout",
        "server.key",
        "-out",
        "server.csr",
    ]);
    fs::write(
        dir.join("server.ext"),
        "subjectAltName=DNS:localhost,IP:127.0.0.1\nextendedKeyUsage=serverAuth\n",
    )
    .unwrap();
    openssl(&[
        "x509",
        "-req",
        "-in",
        "server.csr",
        "-CA",
        "ca.crt",
        "-CAkey",
        "ca.key",
        "-CAcreateserial",
        "-days",
        "1",
        "-extfile",
        "server.ext",
        "-out",
        "server.crt",
    ]);
}

#[test]
fn postgres_16_requires_tls_and_replays_offline() {
    let Some(bin) = pg_bin() else {
        eprintln!("Skipping TLS test. PostgreSQL 16 is missing.");
        return;
    };
    let project = Project::new("tls");
    let dir = TestDir::new("rift-pg-tls-cluster");
    let cluster = Cluster::start(bin, &dir, true);
    let ca = cluster.data.join("ca.crt");
    fs::copy(&ca, project.0.join("ca.crt")).unwrap();
    project.program(&r#"module test
import web_db
import web_pg

function main() -> Result<Unit, Text>
effects { net, fs, random, clock, io }
{
  const cfg = web_pg.default_config("127.0.0.1", PORT, "reader", "pencil", "postgres")
  match web_pg.connect_with_ssl(cfg, "disable", "") {
    Ok(c) => { web_pg.close(c) return Err("plaintext connection succeeded") }
    Err(e) => { if e.code != "28000" { return Err(web_db.format_error(e)) } }
  }
  match web_pg.connect_with_ssl(cfg, "prefer", "") {
    Ok(c) => { web_pg.close(c) return Err("accepted an untrusted certificate") }
    Err(e) => { if e.code != "08000" { return Err(web_db.format_error(e)) } }
  }
  const conn = match web_pg.connect_with_ssl(cfg, "require", "ca.crt") {
    Ok(c) => c
    Err(e) => { return Err(web_db.format_error(e)) }
  }
  const param = web_db.SqlValue.Int(42)
  const sql = "SELECT $1::bigint AS n FROM pg_stat_ssl WHERE pid=pg_backend_pid() AND ssl"
  match web_pg.query_one(conn, sql, [param]) {
    Ok(result) => { if result.row != Some(web_db.make_row(["n"], [param])) { return Err("TLS query mismatch") } }
    Err(e) => { return Err(web_db.format_error(e)) }
  }
  web_pg.close(conn)
  print("TLS query passed")
  return Ok(())
}
"#.replace("PORT", &cluster.port.to_string()));
    let trace = dir.join("tls.trace");
    let run = |flag: &str| {
        checked(
            project
                .rift("run")
                .current_dir(&*project.0)
                .arg(flag)
                .arg(&trace),
        )
    };
    let output = run("--record");
    assert!(output.contains("TLS query passed"), "{output}");
    drop(cluster);
    fs::remove_file(project.0.join("ca.crt")).unwrap();
    assert_eq!(run("--replay"), output);
}

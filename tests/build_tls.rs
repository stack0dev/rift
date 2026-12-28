//! Test standalone TLS connections with local peers.
#![cfg(unix)]

mod common;

use common::TestDir;
use std::env;
use std::fs;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn run(cmd: &mut Command) -> String {
    let output = common::bounded("command", || cmd.output().unwrap());
    assert!(
        output.status.success(),
        "{cmd:?}\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn certificates(dir: &Path) {
    let openssl = |args: &[&str]| {
        run(Command::new("openssl").current_dir(dir).args(args));
    };
    for ca in ["ca", "other"] {
        openssl(&[
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            &format!("/CN={ca}"),
            "-keyout",
            &format!("{ca}.key"),
            "-out",
            &format!("{ca}.crt"),
        ]);
    }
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

fn build(dir: &Path, source: &str, sanitizer: &str) -> PathBuf {
    fs::write(dir.join("app.rift"), source).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rift"));
    cmd.current_dir(dir)
        .args(["build", "--aot-c", "app.rift", "-o", "app"]);
    let cc = env::var_os("CC").unwrap_or_else(|| "cc".into());
    let probe = dir.join("probe");
    fs::write(dir.join("probe.c"), "int main(void) { return 0; }\n").unwrap();
    if Command::new(&cc)
        .current_dir(dir)
        .args([sanitizer, "probe.c", "-o"])
        .arg(&probe)
        .status()
        .unwrap()
        .success()
        && Command::new(probe).status().unwrap().success()
    {
        let wrapper = dir.join("cc-sanitized");
        fs::write(&wrapper, "#!/bin/sh\nexec \"$RIFT_TEST_CC\" \"$@\" \"$RIFT_TEST_SANITIZER\" -fno-sanitize-recover=all\n").unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
        cmd.env("CC", wrapper)
            .env("RIFT_TEST_CC", cc)
            .env("RIFT_TEST_SANITIZER", sanitizer);
    }
    run(&mut cmd);
    dir.join("app")
}

const LOOPBACK: &str = r#"module app

function echo(l: Listener) -> Result<Unit, Text>
effects { net, fs, clock }
{
  const c = tls_accept_within(l, "server.crt", "server.key", 5000)?
  const proto = tls_protocol(c)
  if proto != "TLSv1.3" && proto != "TLSv1.2" { return Err("unexpected TLS protocol: " + proto) }
  // OpenSSL 3.0+ reports the negotiated TLS 1.3 group; OpenSSL 1.1.1 returns "".
  const _group = tls_group(c)
  var data = b""
  while true {
    const got = select {
      net_read(c, 8191) as got => got
      after 5000 => Err("no more bytes")
    }
    const part = got?
    if bytes_length(part) == 0 { break }
    data = bytes_concat(data, part)
  }
  net_write_within(c, data, 5000)?
  net_close(c)
  return Ok(())
}

function reject(l: Listener) -> Bool effects { net, fs } {
  match tls_accept(l, "server.crt", "server.key") {
    Ok(_) => return false
    Err(_) => return true
  }
}

function handshake(addr: Text) -> Result<Conn, Text> effects { net } {
  return tls_connect(addr, "localhost")
}

function reader(c: Conn) -> Result<Bytes, Text> effects { net } {
  return net_read(c, 1)
}

function main() -> Result<Unit, Text> effects { net, fs, clock, io } {
  const l = net_listen("127.0.0.1:0")?
  const addr = net_listener_address(l)
  const pending = spawn handshake(addr)
  const peer = net_accept(l)?
  // The first TLS record proves that the handshake has started.
  const hello = net_read_within(peer, 1, 5000)?
  if bytes_length(hello) != 1 { return Err("missing client hello") }
  match cancel<Result<Conn, Text>>(pending) {
    Some(_) => return Err("handshake finished before cancellation")
    None => {}
  }
  net_close(peer)
  const plain_l = net_listen("127.0.0.1:0")?
  const plain_addr = net_listener_address(plain_l)
  const plain = net_connect(plain_addr)?
  match tls_accept_within(plain_l, "server.crt", "server.key", 100) {
    Ok(_) => return Err("accepted plain peer")
    Err(e) => { if e != timed_out() { return Err(e) } }
  }
  net_close_listener(plain_l)
  net_close_write(plain)
  match tls_upgrade(plain, "localhost") {
    Ok(_) => return Err("upgraded half-closed connection")
    Err(e) => { if e != "the connection is closed for writing" { return Err(e) } }
  }
  net_close(plain)
  match tls_upgrade(plain, "localhost") {
    Ok(_) => return Err("upgraded closed connection")
    Err(e) => { if e != "the connection is closed" { return Err(e) } }
  }
  const quiet_l = net_listen("127.0.0.1:0")?
  const quiet_addr = net_listener_address(quiet_l)
  match tls_connect_within(quiet_addr, "localhost", 100) {
    Ok(_) => return Err("connected without server handshake")
    Err(e) => { if e != timed_out() { return Err(e) } }
  }
  net_close_listener(quiet_l)
  for i in [0, 1, 2] {
    const task = spawn reject(l)
    const result = if i == 0 { tls_connect_with_ca(addr, "wrong.example", "ca.crt") }
      else if i == 1 { tls_connect_with_ca(addr, "localhost", "other.crt") }
      else { tls_connect_with_ca(addr, "127.0.0.2", "ca.crt") }
    match result {
      Ok(_) => return Err("accepted invalid certificate")
      Err(e) => { if !text_contains(e, "verification failed") { return Err(e) } }
    }
    if !wait<Bool>(task) { return Err("server accepted invalid client handshake") }
  }
  for host in ["localhost", "127.0.0.1"] {
    const task = spawn echo(l)
    const conn = if host == "localhost" { tls_connect_with_ca(addr, host, "ca.crt") }
      else { tls_connect(addr, host) }
    const c = conn?
    if net_peer_address(c) != addr { return Err("wrong peer") }
    match tls_upgrade(c, host) {
      Ok(_) => return Err("upgraded TLS twice")
      Err(e) => { if e != "the connection already uses TLS" { return Err(e) } }
    }
    match net_read_within(c, 1, 10) {
      Ok(_) => return Err("read before write")
      Err(e) => { if e != timed_out() { return Err(e) } }
    }
    const reading = spawn reader(c)
    // A busy read excludes upgrade. The check also synchronizes cancellation.
    while true {
      match tls_upgrade(c, host) {
        Ok(_) => return Err("upgraded twice")
        Err(e) => {
          if e == "the connection is in use" { break }
          if e != "the connection already uses TLS" { return Err(e) }
          sleep_ms(1)
        }
      }
    }
    match cancel<Result<Bytes, Text>>(reading) {
      Some(_) => return Err("read completed before cancellation")
      None => {}
    }
    var data = b"123456789"
    while bytes_length(data) <= 65536 { data = bytes_concat(data, data) }
    net_write(c, data)?
    net_close_write(c)
    var reply = b""
    while bytes_length(reply) < bytes_length(data) {
      const part = net_read(c, 65536)?
      if bytes_length(part) == 0 { return Err("short echo") }
      reply = bytes_concat(reply, part)
    }
    if reply != data { return Err("wrong echo") }
    net_close(c)
    wait<Result<Unit, Text>>(task)?
  }
  net_close_listener(l)
  print("ok")
  return Ok(())
}
"#;

#[test]
fn loopback() {
    let dir = TestDir::new("aot-tls-loopback");
    certificates(&dir);
    for sanitizer in ["-fsanitize=address,undefined", "-fsanitize=thread"] {
        let app = build(&dir, LOOPBACK, sanitizer);
        assert_eq!(
            run(Command::new(app)
                .current_dir(&dir)
                .env("SSL_CERT_FILE", dir.join("ca.crt"))),
            "ok\n"
        );
    }
}

const UPGRADE: &str = r#"module app
function main() -> Result<Unit, Text> effects { net, fs, clock, env, io } {
  const args = program_args()
  const plain = net_connect(args[0])?
  net_write(plain, bytes_push_u32_be(bytes_push_u32_be(b"", 8), 80877103))?
  if net_read_within(plain, 1, 5000)? != b"S" { return Err("server refused TLS") }
  const c = tls_upgrade_with_ca(plain, "localhost", "ca.crt")?
  if net_peer_address(plain) != "" { return Err("plain connection is still open") }
  const params = bytes_concat(bytes_push_u32_be(b"", 196608), b"user\x00postgres\x00database\x00postgres\x00\x00")
  net_write(c, bytes_concat(bytes_push_u32_be(b"", u32_wrap(bytes_length(params) + 4)), params))?
  var reply = b""
  while bytes_length(reply) < 9 {
    const part = net_read_within(c, 9 - bytes_length(reply), 5000)?
    if bytes_length(part) == 0 { return Err("short authentication response") }
    reply = bytes_concat(reply, part)
  }
  if reply != bytes_push_u32_be(bytes_push_u32_be(b"R", 8), 0) { return Err("authentication failed") }
  net_close(c)
  print("ok")
  return Ok(())
}
"#;

/// The clients of this program use Apple's TLS, and its servers OpenSSL.
#[cfg(target_os = "macos")]
const APPLE: &str = include_str!("tls/apple.rift");
#[cfg(target_os = "macos")]
const APPLE_PRINTS: &str = "waits\nrefusals\ntransfers\nends\ncloses\n";

#[cfg(target_os = "macos")]
#[test]
fn apple_tls_in_a_built_program() {
    let dir = TestDir::new("aot-tls-apple");
    certificates(&dir);
    std::thread::scope(|s| {
        for (name, sanitizer) in [
            ("a", "-fsanitize=address,undefined"),
            ("t", "-fsanitize=thread"),
        ] {
            let sub = dir.join(name);
            fs::create_dir(&sub).unwrap();
            copy_certificates(&dir, &sub);
            s.spawn(move || {
                let app = build(&sub, APPLE, sanitizer);
                let mut cmd = Command::new(app);
                cmd.current_dir(&sub).env("RIFT_TLS", "apple");
                assert_eq!(run(&mut cmd), APPLE_PRINTS, "{sanitizer}");
            });
        }
    });
}

#[cfg(target_os = "macos")]
fn copy_certificates(from: &Path, to: &Path) {
    for file in ["ca.crt", "other.crt", "server.crt", "server.key"] {
        fs::copy(from.join(file), to.join(file)).unwrap();
    }
}

#[cfg(target_os = "macos")]
#[test]
fn apple_tls_in_every_mode_and_in_a_replay_without_a_network() {
    let dir = TestDir::new("tls-apple");
    certificates(&dir);
    fs::write(dir.join("app.rift"), APPLE).unwrap();
    let rift = |mode: &str, args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rift"));
        cmd.current_dir(&*dir)
            .env("RIFT_TLS", "apple")
            .env("RIFT_NATIVE", mode)
            .arg("run")
            .args(args)
            .arg("app.rift");
        run(&mut cmd)
    };
    std::thread::scope(|s| {
        for mode in ["typed", "tir", "off"] {
            for tasks in ["1", "8"] {
                s.spawn(move || {
                    let printed = rift(mode, &["--tasks", tasks]);
                    assert_eq!(printed, APPLE_PRINTS, "{mode} {tasks}");
                });
            }
        }
    });
    assert_eq!(
        rift("typed", &["--tasks", "8", "--record", "trace"]),
        APPLE_PRINTS
    );
    // A replay reads the answers of the network and of the files from the trace.
    for file in ["ca.crt", "server.crt", "server.key"] {
        fs::remove_file(dir.join(file)).unwrap();
    }
    for mode in ["typed", "tir", "off"] {
        assert_eq!(rift(mode, &["--replay", "trace"]), APPLE_PRINTS, "{mode}");
    }
}

/// A program that finds no OpenSSL makes its connections with Apple's TLS, and says that a
/// server needs OpenSSL.
#[cfg(target_os = "macos")]
#[test]
fn a_mac_without_openssl_has_clients_and_no_servers() {
    let dir = TestDir::new("tls-no-openssl");
    certificates(&dir);
    let sub = dir.join("built");
    fs::create_dir(&sub).unwrap();
    copy_certificates(&dir, &sub);
    let source = r#"module app

function connect(address: Text) -> Result<Conn, Text> effects { net } {
  return net_connect(address)
}

function main() -> Result<Unit, Text> effects { net, fs, io } {
  const l = net_listen("127.0.0.1:0")?
  const plain = spawn connect(net_listener_address(l))
  match tls_accept(l, "server.crt", "server.key") {
    Ok(_) => return Err("a server without OpenSSL")
    Err(e) => print(e)
  }
  const _plain = wait<Result<Conn, Text>>(plain)?
  match tls_connect_with_ca(net_listener_address(l), "localhost", "missing.crt") {
    Ok(_) => return Err("connected without the CA file")
    Err(e) => print(text_slice(e, 0, 19))
  }
  net_close_listener(l)
  return Ok(())
}
"#;
    let app = build(&sub, source, "-fsanitize=address,undefined");
    let mut rift = Command::new(env!("CARGO_BIN_EXE_rift"));
    rift.args(["run", "app.rift"]);
    // The loader finds no library by a name when it looks only in an empty folder; the
    // sandbox hides the ones of Homebrew.
    let hide =
        "(version 1)(allow default)(deny file-read* (regex #\"/lib(ssl|crypto)[.0-9]*dylib$\"))";
    for program in [Command::new(app), rift] {
        let mut hidden = Command::new("sandbox-exec");
        hidden
            .args(["-p", hide])
            .arg(program.get_program())
            .args(program.get_args())
            .current_dir(&sub)
            .env_remove("RIFT_TLS")
            .env_remove("RIFT_LIBSSL");
        assert_eq!(
            run(&mut hidden),
            "TLS requires OpenSSL (libssl); install OpenSSL or set RIFT_LIBSSL\ncannot load CA file\n"
        );
    }
}

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn upgrade_after_postgres_ssl_request() {
    let dir = TestDir::new("aot-tls-upgrade");
    certificates(&dir);
    let app = build(&dir, UPGRADE, "-fsanitize=address,undefined");
    // This peer also runs on hosts that have no PostgreSQL installation.
    let script = r#"
import socket, ssl, struct
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain('server.crt', 'server.key')
with socket.socket() as listener:
    listener.bind(('127.0.0.1', 0))
    listener.listen()
    print(listener.getsockname()[1], flush=True)
    conn, _ = listener.accept()
    with conn:
        with conn.makefile('rb', buffering=0) as raw:
            data = b''
            while len(data) < 8:
                part = raw.read(8 - len(data))
                assert part
                data += part
            assert data == struct.pack('!II', 8, 80877103)
        conn.sendall(b'S')
        with ctx.wrap_socket(conn, server_side=True) as secure:
            with secure.makefile('rb') as reader:
                size, = struct.unpack('!I', reader.read(4))
                assert reader.read(size - 4).startswith(struct.pack('!I', 196608))
                secure.sendall(b'R' + struct.pack('!II', 8, 0))
"#;
    let mut peer = Server(
        Command::new("python3")
            .args(["-c", script])
            .current_dir(&dir)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    use std::io::{BufRead, BufReader};
    let mut port = String::new();
    common::bounded("test peer", || {
        BufReader::new(peer.0.stdout.take().unwrap()).read_line(&mut port)
    })
    .unwrap();
    assert_eq!(
        run(Command::new(&app)
            .current_dir(&dir)
            .arg(format!("127.0.0.1:{}", port.trim()))),
        "ok\n"
    );
    assert!(peer.0.wait().unwrap().success());

    let Some(bin) = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .chain([
            PathBuf::from("/opt/homebrew/opt/postgresql@16/bin"),
            PathBuf::from("/usr/lib/postgresql/16/bin"),
        ])
        .find(|p| {
            p.join("initdb").is_file()
                && p.join("postgres").is_file()
                && run(Command::new(p.join("postgres")).arg("--version")).contains(" 16.")
        })
    else {
        return;
    };
    run(Command::new(bin.join("initdb")).current_dir(&dir).args([
        "-D",
        "data",
        "-U",
        "postgres",
        "--auth=trust",
        "--no-locale",
    ]));
    fs::write(
        dir.join("data/pg_hba.conf"),
        "hostssl all all 127.0.0.1/32 trust\n",
    )
    .unwrap();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let log = fs::File::create(dir.join("postgres.log")).unwrap();
    let mut pg = Server(
        Command::new(bin.join("postgres"))
            .env("LC_ALL", "C")
            .current_dir(&dir)
            .args([
                "-D",
                "data",
                "-h",
                "127.0.0.1",
                "-p",
                &port.to_string(),
                "-c",
                "unix_socket_directories=",
                "-c",
                "ssl=on",
                "-c",
            ])
            .arg(format!(
                "ssl_cert_file={}",
                dir.join("server.crt").display()
            ))
            .arg("-c")
            .arg(format!("ssl_key_file={}", dir.join("server.key").display()))
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let start = Instant::now();
    loop {
        let log = fs::read_to_string(dir.join("postgres.log")).unwrap();
        if log.contains("database system is ready to accept connections") {
            break;
        }
        assert!(
            pg.0.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(30),
            "{log}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        run(Command::new(app)
            .current_dir(&dir)
            .arg(format!("127.0.0.1:{port}"))),
        "ok\n"
    );
    run(Command::new(bin.join("pg_ctl"))
        .current_dir(&dir)
        .args(["-D", "data", "-m", "fast", "-w", "stop"]));
}

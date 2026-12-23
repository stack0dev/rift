//! End-to-end tests for `web_client` (HTTP/HTTPS client) and `web_mw` (web middleware).

mod common;

use common::TestDir;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const PACKAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-web");
const WEB_HTTP: &str = include_str!("../packages/rift-web/web_http.rift");
const WEB_AUTH: &str = include_str!("../packages/rift-web/web_auth.rift");
const WEB_CLIENT: &str = include_str!("../packages/rift-web/web_client.rift");
const WEB_MW: &str = include_str!("../packages/rift-web/web_mw.rift");
const TIMEOUT: Duration = Duration::from_secs(20);

fn rift() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rift"))
}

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
            assert!(start.elapsed() < TIMEOUT, "server did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn launch(command: &mut Command) -> (Process, String, std::thread::JoinHandle<String>) {
    let mut process = Process(command.stdout(Stdio::piped()).spawn().unwrap());
    let stdout = process.0.stdout.take().unwrap();
    let (send, recv) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut input = BufReader::new(stdout);
        let mut lines = String::new();
        input.read_line(&mut lines).unwrap();
        send.send(lines.trim().to_owned()).unwrap();
        input.read_to_string(&mut lines).unwrap();
        lines
    });
    let address = recv.recv_timeout(TIMEOUT).unwrap();
    assert!(!address.is_empty(), "server exited before listen");
    (process, address, reader)
}

fn run_rift_dir(cwd: &Path, project_dir: &Path, extra_args: &[&str]) -> String {
    let output = rift()
        .current_dir(cwd)
        .arg("run")
        .arg(project_dir)
        .args(extra_args)
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    stdout
}

fn run_openssl(dir: &Path, args: &[&str]) {
    let out = Command::new("openssl")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "openssl {:?} failed:\n{}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn package_checks_without_lints_or_failed_examples() {
    let output = rift().args(["check", PACKAGE]).output().unwrap();
    let report = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{report}\n{stderr}");
    assert!(report.contains("0 error(s), 0 lint(s), 0 of "), "{report}");
    assert!(report.contains("example(s) failed, 0 of "), "{report}");
}

#[test]
fn http_client_get_post_chunked_eof_and_redirects() {
    // Peer server on a separate port (cross-origin from the Rift HTTP server) that serves
    // chunked and EOF-terminated responses and checks that sensitive headers were stripped.
    let peer_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let peer_addr = peer_listener.local_addr().unwrap().to_string();
    let peer_handle = std::thread::spawn(move || {
        // Expect 2 connections: /target (cross-origin redirect target, chunked) and /eof.
        for _ in 0..2 {
            let (mut stream, _) = peer_listener.accept().unwrap();
            stream.set_read_timeout(Some(TIMEOUT)).unwrap();
            stream.set_write_timeout(Some(TIMEOUT)).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            reader.read_line(&mut req_line).unwrap();
            let mut headers = Vec::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                headers.push(line.trim().to_ascii_lowercase());
            }
            if req_line.starts_with("GET /target ") {
                let has_auth = headers.iter().any(|h| h.starts_with("authorization:"));
                let has_cookie = headers.iter().any(|h| h.starts_with("cookie:"));
                let has_trace = headers.iter().any(|h| h == "x-trace: trace-42");
                assert!(!has_auth, "Authorization leaked cross-origin: {headers:?}");
                assert!(!has_cookie, "Cookie leaked cross-origin: {headers:?}");
                assert!(has_trace, "Non-sensitive header missing: {headers:?}");
                // Send multi-chunk response with chunk extension and trailer in two writes.
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\nX-Peer: two\r\n\r\n5;ext=a\r\nhello\r\n",
                    )
                    .unwrap();
                stream.flush().unwrap();
                stream
                    .write_all(b"8\r\n chunked\r\n0\r\nX-Trailer: done\r\n\r\n")
                    .unwrap();
            } else if req_line.starts_with("GET /eof ") {
                stream
                    .write_all(b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\r\nuntil-")
                    .unwrap();
                stream.flush().unwrap();
                stream.write_all(b"eof-done").unwrap();
            } else {
                panic!("unexpected peer request: {req_line:?}");
            }
        }
    });

    let server_src = r#"module server
import web_http

function route(req: web_http.Request, peer_addr: Text) -> web_http.Response {
  if req.path == "/hello" {
    const who = map_get_or<Text, Text>(req.query, "who", "world")
    return web_http.with_header(web_http.text_response(200, "hello " + who), "X-Server", "one")
  }
  if req.path == "/echo" {
    return match web_http.body_json(req) {
      Ok(val) => {
        var obj = map_empty<Text, Json>()
        obj = map_set<Text, Json>(obj, "method", Json.Text(req.method))
        obj = map_set<Text, Json>(obj, "received", val)
        web_http.json_response(200, Json.Object(obj))
      }
      Err(e) => web_http.bad_request(e)
    }
  }
  if req.path == "/same-redirect" {
    return web_http.with_header(web_http.text_response(302, ""), "Location", "/protected")
  }
  if req.path == "/protected" {
    var obj = map_empty<Text, Json>()
    obj = map_set<Text, Json>(obj, "auth", Json.Text(map_get_or<Text, Text>(req.headers, "authorization", "")))
    obj = map_set<Text, Json>(obj, "cookie", Json.Text(map_get_or<Text, Text>(req.headers, "cookie", "")))
    obj = map_set<Text, Json>(obj, "trace", Json.Text(map_get_or<Text, Text>(req.headers, "x-trace", "")))
    return web_http.json_response(200, Json.Object(obj))
  }
  if req.path == "/post-302" {
    return web_http.with_header(web_http.text_response(302, ""), "Location", "/after-post")
  }
  if req.path == "/after-post" {
    return web_http.text_response(200, req.method + "|" + text_of_bytes_lossy(req.body))
  }
  if req.path == "/post-307" {
    return web_http.with_header(web_http.text_response(307, ""), "Location", "/echo")
  }
  if req.path == "/cross-redirect" {
    return web_http.with_header(web_http.text_response(302, ""), "Location", "http://" + peer_addr + "/target")
  }
  if req.path == "/loop" {
    return web_http.with_header(web_http.text_response(302, ""), "Location", "/loop")
  }
  return web_http.not_found("missing")
}

function main() -> Result<Unit, Text>
effects { net, clock, io, fs, ffi, random, env }
{
  const cfg = web_http.ServeConfig { host: "127.0.0.1", port: 0, read_timeout_ms: 5000, max_body_bytes: 65536, max_keep_alive: 1 }
  const listener = net_listen("127.0.0.1:0")?
  print(net_listener_address(listener))
  const stop = channel<Unit>(1)
  const peer_addr = "PEER_ADDR"
  const handle = fn(req: web_http.Request) -> web_http.Response effects { io } {
    if req.path == "/stop" {
      send<Unit>(stop, ())
      return web_http.no_content()
    }
    return route(req, peer_addr)
  }
  web_http.serve_on(listener, cfg, stop, handle)
  print("stopped")
  return Ok(())
}
"#
    .replace("PEER_ADDR", &peer_addr);

    let server_dir = TestDir::with_files(
        "web-client-http-srv",
        &[("server.rift", &server_src), ("web_http.rift", WEB_HTTP)],
    );
    let (mut server, srv_addr, srv_out) = launch(rift().arg("run").arg(&*server_dir));

    let client_src = r#"module client
import web_client

function main() -> Result<Unit, Text>
effects { net, clock, fs, io }
{
  const cfg = web_client.default_config()
  const base = "http://SRV_ADDR"

  // 1. Simple GET with query string and custom response header.
  const r1 = web_client.get(base + "/hello?who=rift", cfg)?
  if r1.status != 200 || web_client.response_text(r1)? != "hello rift" { return Err("get failed") }
  if web_client.header(r1, "X-Server") != Some("one") { return Err("header lookup failed") }

  // 2. POST JSON helper and response_json decoding.
  var payload = map_empty<Text, Json>()
  payload = map_set<Text, Json>(payload, "count", Json.Int(7))
  payload = map_set<Text, Json>(payload, "ok", Json.Bool(true))
  const r2 = web_client.post_json(base + "/echo", Json.Object(payload), cfg)?
  if r2.status != 200 { return Err("post_json status") }
  match web_client.response_json(r2)? {
    Json.Object(obj) => {
      if map_get<Text, Json>(obj, "method") != Some(Json.Text("POST")) { return Err("post method") }
      if map_get<Text, Json>(obj, "received") != Some(Json.Object(payload)) { return Err("post body mismatch") }
    }
    _ => return Err("expected json object")
  }

  // 3. Same-origin 302 redirect preserves Authorization & Cookie headers.
  var h_auth = map_empty<Text, Text>()
  h_auth = map_set<Text, Text>(h_auth, "Authorization", "Bearer top-secret")
  h_auth = map_set<Text, Text>(h_auth, "Cookie", "sid=abc")
  h_auth = map_set<Text, Text>(h_auth, "X-Trace", "trace-42")
  const r3 = web_client.request(web_client.ClientRequest {
    method: "GET",
    url: base + "/same-redirect",
    headers: h_auth,
    body: b""
  }, cfg)?
  if r3.status != 200 || r3.final_url != base + "/protected" { return Err("same-origin redirect") }
  match web_client.response_json(r3)? {
    Json.Object(obj) => {
      if map_get<Text, Json>(obj, "auth") != Some(Json.Text("Bearer top-secret")) { return Err("same-origin auth lost") }
      if map_get<Text, Json>(obj, "cookie") != Some(Json.Text("sid=abc")) { return Err("same-origin cookie lost") }
      if map_get<Text, Json>(obj, "trace") != Some(Json.Text("trace-42")) { return Err("same-origin trace lost") }
    }
    _ => return Err("expected protected json")
  }

  // 4. 302 redirect from POST switches to GET and clears body.
  const r4 = web_client.post_json(base + "/post-302", Json.Int(1), cfg)?
  if r4.status != 200 || web_client.response_text(r4)? != "GET|" { return Err("post 302 switch failed") }

  // 5. 307 redirect from POST preserves method and body.
  const r5 = web_client.post_json(base + "/post-307", Json.Int(99), cfg)?
  if r5.status != 200 { return Err("post 307 status") }
  match web_client.response_json(r5)? {
    Json.Object(obj) => {
      if map_get<Text, Json>(obj, "method") != Some(Json.Text("POST")) { return Err("307 lost POST") }
      if map_get<Text, Json>(obj, "received") != Some(Json.Int(99)) { return Err("307 lost body") }
    }
    _ => return Err("expected 307 json")
  }

  // 6. Cross-origin 302 redirect strips Authorization & Cookie and decodes chunked body!
  const r6 = web_client.request(web_client.ClientRequest {
    method: "GET",
    url: base + "/cross-redirect",
    headers: h_auth,
    body: b""
  }, cfg)?
  if r6.status != 200 || web_client.response_text(r6)? != "hello chunked" { return Err("chunked/cross-origin failed") }
  if web_client.header(r6, "x-peer") != Some("two") { return Err("peer header missing") }
  if r6.final_url != "http://PEER_ADDR/target" { return Err("cross-origin final_url") }

  // 7. Read-to-EOF fallback without Content-Length or Transfer-Encoding.
  const r7 = web_client.get("http://PEER_ADDR/eof", cfg)?
  if r7.status != 200 || web_client.response_text(r7)? != "until-eof-done" { return Err("eof body failed") }

  // 8. Redirect loop fails with too many redirects.
  const loop_cfg = web_client.ClientConfig { ..cfg, max_redirects: 2 }
  match web_client.get(base + "/loop", loop_cfg) {
    Ok(_) => return Err("redirect loop should fail")
    Err(e) => { if e != "too many redirects" { return Err("wrong loop error: " + e) } }
  }

  // Stop server cleanly.
  const stop_r = web_client.get(base + "/stop", cfg)?
  if stop_r.status != 204 { return Err("stop failed") }
  print("HTTP_CLIENT_OK")
  return Ok(())
}
"#
    .replace("SRV_ADDR", &srv_addr)
    .replace("PEER_ADDR", &peer_addr);

    let client_dir = TestDir::with_files(
        "web-client-http-cli",
        &[
            ("client.rift", &client_src),
            ("web_client.rift", WEB_CLIENT),
        ],
    );
    let out = run_rift_dir(&client_dir, &client_dir, &[]);
    assert!(out.contains("HTTP_CLIENT_OK"), "{out}");

    peer_handle.join().unwrap();
    server.finish();
    assert_eq!(srv_out.join().unwrap(), format!("{srv_addr}\nstopped\n"));
}

#[test]
fn https_client_and_server_with_custom_ca_and_offline_replay() {
    let cert_dir = TestDir::new("web-client-https-certs");

    // Create a dedicated test CA and sign a leaf certificate for localhost / 127.0.0.1.
    run_openssl(
        &cert_dir,
        &[
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=Rift Test CA",
            "-keyout",
            "ca.key",
            "-out",
            "ca.pem",
        ],
    );
    run_openssl(
        &cert_dir,
        &[
            "req",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-subj",
            "/CN=localhost",
            "-keyout",
            "server.key",
            "-out",
            "server.csr",
        ],
    );
    std::fs::write(
        cert_dir.join("ext.cnf"),
        "subjectAltName=DNS:localhost,IP:127.0.0.1\n",
    )
    .unwrap();
    run_openssl(
        &cert_dir,
        &[
            "x509",
            "-req",
            "-in",
            "server.csr",
            "-CA",
            "ca.pem",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-out",
            "server.pem",
            "-days",
            "1",
            "-extfile",
            "ext.cnf",
        ],
    );
    // Create an unrelated CA to verify untrusted server certificates are rejected.
    run_openssl(
        &cert_dir,
        &[
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=Untrusted CA",
            "-keyout",
            "other.key",
            "-out",
            "other_ca.pem",
        ],
    );

    let server_src = r#"module tls_server
import web_http

function main() -> Result<Unit, Text>
effects { net, clock, io, fs, ffi, random, env }
{
  const cfg = web_http.ServeConfig { host: "127.0.0.1", port: 0, read_timeout_ms: 5000, max_body_bytes: 65536, max_keep_alive: 1 }
  const listener = net_listen("127.0.0.1:0")?
  print(net_listener_address(listener))
  const stop = channel<Unit>(1)
  const handle = fn(req: web_http.Request) -> web_http.Response effects { io } {
    if req.path == "/stop" {
      print("stop")
      send<Unit>(stop, ())
      return web_http.no_content()
    }
    if req.path == "/ping" {
      return web_http.text_response(200, "pong-tls")
    }
    if req.path == "/json" {
      return match web_http.body_json(req) {
        Ok(v) => web_http.json_response(200, v)
        Err(e) => web_http.bad_request(e)
      }
    }
    return web_http.not_found("missing")
  }
  web_http.serve_tls_on(listener, "server.pem", "server.key", cfg, stop, handle)
  print("drained")
  return Ok(())
}
"#;
    std::fs::write(cert_dir.join("tls_server.rift"), server_src).unwrap();
    std::fs::write(cert_dir.join("web_http.rift"), WEB_HTTP).unwrap();

    let server_trace = cert_dir.join("server.trace");
    let server_cmd = || {
        let mut cmd = rift();
        cmd.current_dir(&*cert_dir).arg("run").arg(&*cert_dir);
        cmd
    };
    let (mut server, addr, srv_out) = launch(server_cmd().arg("--record").arg(&server_trace));
    let port = addr.rsplit(':').next().unwrap();

    let client_src = r#"module tls_client
import web_client

function main() -> Result<Unit, Text>
effects { net, clock, fs, io }
{
  const trusted = web_client.ClientConfig { ..web_client.default_config(), ca_file: "ca.pem" }
  const untrusted = web_client.ClientConfig { ..web_client.default_config(), ca_file: "other_ca.pem" }
  const base = "https://localhost:PORT"

  // 1. HTTPS GET verified against custom CA.
  const r1 = web_client.get(base + "/ping", trusted)?
  if r1.status != 200 || web_client.response_text(r1)? != "pong-tls" { return Err("tls get failed") }

  // 2. HTTPS POST JSON verified against custom CA.
  const payload = Json.Object(map_set<Text, Json>(map_empty<Text, Json>(), "secure", Json.Bool(true)))
  const r2 = web_client.post_json(base + "/json", payload, trusted)?
  if r2.status != 200 || web_client.response_json(r2)? != payload { return Err("tls post_json failed") }

  // 3. Untrusted CA must fail certificate verification.
  match web_client.get(base + "/ping", untrusted) {
    Ok(_) => return Err("untrusted CA should have been rejected")
    Err(_) => {}
  }

  // 4. Stop server cleanly over HTTPS.
  const r3 = web_client.get(base + "/stop", trusted)?
  if r3.status != 204 { return Err("tls stop failed") }
  print("HTTPS_CLIENT_OK")
  return Ok(())
}
"#
    .replace("PORT", port);

    let client_dir = TestDir::with_files(
        "web-client-https-cli",
        &[
            ("tls_client.rift", &client_src),
            ("web_client.rift", WEB_CLIENT),
        ],
    );
    let client_trace = client_dir.join("client.trace");
    let live_client_out = run_rift_dir(
        &cert_dir,
        &client_dir,
        &["--record", client_trace.to_str().unwrap()],
    );
    assert!(
        live_client_out.contains("HTTPS_CLIENT_OK"),
        "{live_client_out}"
    );

    server.finish();
    let live_server_out = srv_out.join().unwrap();
    assert_eq!(live_server_out, format!("{addr}\nstop\ndrained\n"));

    // Remove all certificates and keys from disk to prove replay is 100% offline.
    for file in [
        "ca.pem",
        "ca.key",
        "server.pem",
        "server.key",
        "other_ca.pem",
        "other.key",
    ] {
        std::fs::remove_file(cert_dir.join(file)).unwrap();
    }

    let replay_client_out = run_rift_dir(
        &cert_dir,
        &client_dir,
        &["--replay", client_trace.to_str().unwrap()],
    );
    assert_eq!(replay_client_out, live_client_out);

    let (mut replay_server, replay_addr, replay_srv_out) =
        launch(server_cmd().arg("--replay").arg(&server_trace));
    assert_eq!(replay_addr, addr);
    replay_server.finish();
    assert_eq!(replay_srv_out.join().unwrap(), live_server_out);
}

#[test]
fn middleware_cors_csrf_rate_limit_access_log_and_serve_static() {
    let static_parent = TestDir::with_files(
        "web-mw-static",
        &[
            ("secret.txt", "TOP_SECRET_OUTSIDE_ROOT"),
            ("public/index.html", "<h1>Hello</h1>"),
            ("public/style.css", "body{color:#111}"),
            ("public/assets/app.js", "console.log(1)"),
            ("public/assets/mod.mjs", "export const x = 1"),
            ("public/data.json", "{\"v\":1}"),
            ("public/logo.svg", "<svg/>"),
            ("public/pixel.png", "PNGDATA"),
            ("public/core.wasm", "WASM"),
            ("public/notes.txt", "plain text"),
            ("public/big.txt", "0123456789abcdef0123456789"),
        ],
    );
    let root_dir = static_parent.join("public").to_str().unwrap().to_owned();

    let suite_src = r#"module mw_suite
import web_http
import web_auth
import web_mw

function must_parse(raw: Bytes) -> Result<web_http.Request, Text> {
  return match web_http.parse_request(raw, 4096) {
    Ok(r) => Ok(r)
    Err(code) => Err("parse failed: " + text_of_int(code))
  }
}

function test_cors() -> Result<Unit, Text> {
  const cfg = web_mw.CorsConfig {
    allowed_origins: ["https://app.example"],
    allowed_methods: ["GET", "POST"],
    allowed_headers: ["Content-Type", "X-CSRF-Token"],
    expose_headers: ["X-Request-Id"],
    allow_credentials: true,
    max_age_secs: 300
  }

  // Allowed preflight.
  const pre_ok = must_parse(b"OPTIONS /api HTTP/1.1\r\nHost: api.example\r\nOrigin: https://app.example\r\nAccess-Control-Request-Method: POST\r\nAccess-Control-Request-Headers: Content-Type, X-CSRF-Token\r\n\r\n")?
  match web_mw.cors_preflight(pre_ok, cfg) {
    Some(r) => {
      if r.status != 204 { return Err("preflight ok status") }
      if map_get<Text, Text>(r.headers, "access-control-allow-origin") != Some("https://app.example") { return Err("preflight origin") }
      if map_get<Text, Text>(r.headers, "access-control-allow-credentials") != Some("true") { return Err("preflight creds") }
      if map_get<Text, Text>(r.headers, "access-control-max-age") != Some("300") { return Err("preflight max-age") }
      if !text_contains(map_get_or<Text, Text>(r.headers, "vary", ""), "Origin") { return Err("preflight vary") }
    }
    None => return Err("expected preflight response")
  }

  // Disallowed origin preflight (including prefix trick).
  const pre_bad = must_parse(b"OPTIONS /api HTTP/1.1\r\nHost: api.example\r\nOrigin: https://app.example.evil.com\r\nAccess-Control-Request-Method: POST\r\n\r\n")?
  match web_mw.cors_preflight(pre_bad, cfg) {
    Some(r) => {
      if r.status != 403 { return Err("preflight bad status") }
      if map_has<Text, Text>(r.headers, "access-control-allow-origin") { return Err("evil origin allowed") }
    }
    None => return Err("expected 403 preflight")
  }

  // Disallowed method preflight.
  const pre_method = must_parse(b"OPTIONS /api HTTP/1.1\r\nHost: api.example\r\nOrigin: https://app.example\r\nAccess-Control-Request-Method: DELETE\r\n\r\n")?
  match web_mw.cors_preflight(pre_method, cfg) {
    Some(r) => { if r.status != 403 { return Err("disallowed method should 403") } }
    None => return Err("expected 403 method preflight")
  }

  // Regular GET with allowed origin vs disallowed origin.
  const get_ok = must_parse(b"GET /api HTTP/1.1\r\nHost: api.example\r\nOrigin: https://app.example\r\n\r\n")?
  const resp_ok = web_mw.with_cors(get_ok, web_http.text_response(200, "hi"), cfg)
  if map_get<Text, Text>(resp_ok.headers, "access-control-allow-origin") != Some("https://app.example") { return Err("with_cors origin") }
  if map_get<Text, Text>(resp_ok.headers, "access-control-allow-credentials") != Some("true") { return Err("with_cors creds") }
  if map_get<Text, Text>(resp_ok.headers, "access-control-expose-headers") != Some("X-Request-Id") { return Err("with_cors expose") }
  if map_get<Text, Text>(resp_ok.headers, "vary") != Some("Origin") { return Err("with_cors vary") }

  const get_bad = must_parse(b"GET /api HTTP/1.1\r\nHost: api.example\r\nOrigin: https://evil.example\r\n\r\n")?
  const resp_bad = web_mw.with_cors(get_bad, web_http.text_response(200, "hi"), cfg)
  if map_has<Text, Text>(resp_bad.headers, "access-control-allow-origin") { return Err("with_cors leaked origin") }
  if map_has<Text, Text>(resp_bad.headers, "access-control-allow-credentials") { return Err("with_cors leaked creds") }
  if map_get<Text, Text>(resp_bad.headers, "vary") != Some("Origin") { return Err("with_cors bad vary") }

  return Ok(())
}

function test_csrf() -> Result<Unit, Text> {
  const secret = b"csrf-signing-key-32-bytes-minimum"
  const tok = web_mw.csrf_token(secret, "session-42")
  const good_req = must_parse(bytes_of_text("POST /transfer HTTP/1.1\r\nHost: h\r\nX-CSRF-Token: " + tok + "\r\n\r\n"))?
  if !web_mw.verify_csrf(secret, "session-42", good_req, "X-CSRF-Token") { return Err("valid csrf rejected") }
  if !web_mw.verify_csrf(secret, "session-42", good_req, "x-csrf-token") { return Err("case-insensitive csrf rejected") }
  if web_mw.verify_csrf(secret, "session-99", good_req, "X-CSRF-Token") { return Err("wrong session accepted") }
  if web_mw.verify_csrf(b"wrong-secret", "session-42", good_req, "X-CSRF-Token") { return Err("wrong secret accepted") }

  const tampered = "A" + text_slice(tok, 1, text_length(tok))
  const final_tampered = if tampered == tok { "B" + text_slice(tok, 1, text_length(tok)) } else { tampered }
  const bad_req = must_parse(bytes_of_text("POST /transfer HTTP/1.1\r\nHost: h\r\nX-CSRF-Token: " + final_tampered + "\r\n\r\n"))?
  if web_mw.verify_csrf(secret, "session-42", bad_req, "X-CSRF-Token") { return Err("tampered csrf accepted") }

  const missing_req = must_parse(b"POST /transfer HTTP/1.1\r\nHost: h\r\n\r\n")?
  if web_mw.verify_csrf(secret, "session-42", missing_req, "X-CSRF-Token") { return Err("missing csrf accepted") }
  return Ok(())
}

function test_rate_limiter() -> Result<Unit, Text> {
  // max 2 requests per 1000ms window, max 2 keys tracked.
  const rl = web_mw.new_rate_limiter(2, 1000, 2)
  if !web_mw.allow(rl, "k1", 100) { return Err("k1 #1") }
  if !web_mw.allow(rl, "k1", 200) { return Err("k1 #2") }
  if web_mw.allow(rl, "k1", 300) { return Err("k1 #3 should be limited") }
  // Window resets at 100 + 1000 = 1100.
  if !web_mw.allow(rl, "k1", 1100) { return Err("k1 reset failed") }
  if !web_mw.allow(rl, "k1", 1150) { return Err("k1 #2 after reset") }
  if web_mw.allow(rl, "k1", 1200) { return Err("k1 #3 after reset should be limited") }

  // Fill second key, then add third key -> oldest key ("k1" started at 1100) evicted.
  if !web_mw.allow(rl, "k2", 1250) { return Err("k2 #1") }
  if !web_mw.allow(rl, "k3", 1300) { return Err("k3 #1") }
  // Because k1 was evicted by key cap, k1 gets a fresh counter at t=1350.
  if !web_mw.allow(rl, "k1", 1350) { return Err("k1 should have been evicted") }

  web_mw.close_rate_limiter(rl)
  // Second close is safe and closed limiter denies requests.
  web_mw.close_rate_limiter(rl)
  if web_mw.allow(rl, "k1", 5000) { return Err("closed limiter allowed") }
  return Ok(())
}

function test_access_log() -> Result<Unit, Text> {
  const req = must_parse(b"POST /notes?tag=a%20b HTTP/1.1\r\nHost: h\r\nUser-Agent: Agent \"1\"\r\n\r\n")?
  const resp = web_http.text_response(201, "created")
  const line = web_mw.format_access_log(req, resp, 37, "req-001")
  if text_contains(line, "\n") || text_contains(line, "\r") { return Err("log line contains newline") }
  match json_parse(line)? {
    Json.Object(obj) => {
      if map_get<Text, Json>(obj, "request_id") != Some(Json.Text("req-001")) { return Err("log request_id") }
      if map_get<Text, Json>(obj, "method") != Some(Json.Text("POST")) { return Err("log method") }
      if map_get<Text, Json>(obj, "path") != Some(Json.Text("/notes")) { return Err("log path") }
      if map_get<Text, Json>(obj, "query") != Some(Json.Text("tag=a%20b")) { return Err("log query") }
      if map_get<Text, Json>(obj, "status") != Some(Json.Int(201)) { return Err("log status") }
      if map_get<Text, Json>(obj, "duration_ms") != Some(Json.Int(37)) { return Err("log duration") }
      if map_get<Text, Json>(obj, "response_bytes") != Some(Json.Int(7)) { return Err("log bytes") }
      if map_get<Text, Json>(obj, "user_agent") != Some(Json.Text("Agent \"1\"")) { return Err("log ua") }
    }
    _ => return Err("log is not json object")
  }
  return Ok(())
}

function test_serve_static(root: Text) -> Result<Unit, Text>
effects { fs }
{
  const files = [
    ["/", "text/html; charset=utf-8", "<h1>Hello</h1>"],
    ["/index.html", "text/html; charset=utf-8", "<h1>Hello</h1>"],
    ["/style.css", "text/css; charset=utf-8", "body{color:#111}"],
    ["/assets/app.js", "text/javascript; charset=utf-8", "console.log(1)"],
    ["/assets/mod.mjs", "text/javascript; charset=utf-8", "export const x = 1"],
    ["/data.json", "application/json; charset=utf-8", "{\"v\":1}"],
    ["/logo.svg", "image/svg+xml", "<svg/>"],
    ["/pixel.png", "image/png", "PNGDATA"],
    ["/core.wasm", "application/wasm", "WASM"],
    ["/notes.txt", "text/plain; charset=utf-8", "plain text"]
  ]
  for entry in files {
    const resp = web_mw.serve_static(root, entry[0], 20)
    if resp.status != 200 { return Err("static 200 failed for " + entry[0]) }
    if map_get<Text, Text>(resp.headers, "content-type") != Some(entry[1]) { return Err("content-type mismatch for " + entry[0]) }
    if map_get<Text, Text>(resp.headers, "x-content-type-options") != Some("nosniff") { return Err("missing nosniff for " + entry[0]) }
    if !map_has<Text, Text>(resp.headers, "cache-control") { return Err("missing cache-control for " + entry[0]) }
    if text_of_bytes_lossy(resp.body) != entry[2] { return Err("body mismatch for " + entry[0]) }
  }

  // File exceeding max_bytes returns 413.
  const big = web_mw.serve_static(root, "/big.txt", 10)
  if big.status != 413 { return Err("expected 413 for big.txt") }

  // Missing file returns 404.
  const missing = web_mw.serve_static(root, "/nope.txt", 1024)
  if missing.status != 404 { return Err("expected 404 for missing") }

  // Traversal and injection attacks must all be rejected (400) and never leak secret.txt.
  const attacks = [
    "/../secret.txt",
    "../secret.txt",
    "/assets/../../secret.txt",
    "/%2e%2e/secret.txt",
    "/%2E%2E/secret.txt",
    "/%252e%252e/secret.txt",
    "/assets\\..\\..\\secret.txt",
    "/notes.txt\0.html",
    "/notes.txt%00.html",
    "//etc/passwd",
    "/assets//app.js",
    "/./index.html"
  ]
  for bad in attacks {
    const r = web_mw.serve_static(root, bad, 1024)
    if r.status != 400 { return Err("attack not rejected with 400: " + bad + " got " + text_of_int(r.status)) }
    if text_contains(text_of_bytes_lossy(r.body), "TOP_SECRET") { return Err("secret leaked!") }
  }
  return Ok(())
}

function main() -> Result<Unit, Text>
effects { fs, io }
{
  test_cors()?
  test_csrf()?
  test_rate_limiter()?
  test_access_log()?
  test_serve_static("STATIC_ROOT")?
  print("MIDDLEWARE_OK")
  return Ok(())
}
"#
    .replace("STATIC_ROOT", &root_dir);

    let dir = TestDir::with_files(
        "web-mw-suite",
        &[
            ("mw_suite.rift", &suite_src),
            ("web_http.rift", WEB_HTTP),
            ("web_auth.rift", WEB_AUTH),
            ("web_mw.rift", WEB_MW),
        ],
    );
    let out = run_rift_dir(&dir, &dir, &[]);
    assert!(out.contains("MIDDLEWARE_OK"), "{out}");
}

#[test]
fn live_server_with_middleware_and_web_client() {
    let static_dir = TestDir::with_files("web-mw-live-static", &[("hello.txt", "served-by-mw")]);
    let root = static_dir.to_str().unwrap().to_owned();

    let server_src = r#"module live_mw_srv
import web_http
import web_mw

function main() -> Result<Unit, Text>
effects { net, clock, io, fs, ffi, random, env }
{
  const cfg = web_http.ServeConfig { host: "127.0.0.1", port: 0, read_timeout_ms: 5000, max_body_bytes: 65536, max_keep_alive: 1 }
  const cors = web_mw.default_cors(["https://trusted.example"])
  const limiter = web_mw.new_rate_limiter(2, 60000, 16)
  const secret = b"live-csrf-secret"
  const listener = net_listen("127.0.0.1:0")?
  print(net_listener_address(listener))
  const stop = channel<Unit>(1)
  const handle = fn(req: web_http.Request) -> web_http.Response effects { io, fs, clock } {
    if req.path == "/stop" {
      send<Unit>(stop, ())
      return web_http.no_content()
    }
    match web_mw.cors_preflight(req, cors) {
      Some(pre) => return pre
      None => {}
    }
    const resp = if req.path == "/limited" {
      if !web_mw.allow(limiter, "client-1", now_ms()) {
        web_http.text_response(429, "too many requests")
      } else {
        web_http.text_response(200, "allowed")
      }
    } else if req.path == "/csrf" {
      if web_mw.verify_csrf(secret, "s1", req, "X-CSRF-Token") {
        web_http.text_response(200, "csrf-ok")
      } else {
        web_http.forbidden("bad csrf")
      }
    } else if text_starts_with(req.path, "/static/") {
      const sub = text_slice(req.path, 7, text_length(req.path))
      web_mw.serve_static("STATIC_ROOT", sub, 1024)
    } else {
      web_http.not_found("missing")
    }
    const final_resp = web_mw.with_cors(req, resp, cors)
    const log_line = web_mw.format_access_log(req, final_resp, 1, "live-1")
    print(log_line)
    return final_resp
  }
  web_http.serve_on(listener, cfg, stop, handle)
  web_mw.close_rate_limiter(limiter)
  return Ok(())
}
"#
    .replace("STATIC_ROOT", &root);

    let srv_dir = TestDir::with_files(
        "web-mw-live-srv",
        &[
            ("live_mw_srv.rift", &server_src),
            ("web_http.rift", WEB_HTTP),
            ("web_auth.rift", WEB_AUTH),
            ("web_mw.rift", WEB_MW),
        ],
    );
    let (mut server, addr, srv_out) = launch(rift().arg("run").arg(&*srv_dir));

    let client_src = r#"module live_mw_cli
import web_client
import web_mw

function main() -> Result<Unit, Text>
effects { net, clock, fs, io }
{
  const cfg = web_client.default_config()
  const base = "http://SRV_ADDR"

  // 1. CORS preflight.
  var pre_h = map_empty<Text, Text>()
  pre_h = map_set<Text, Text>(pre_h, "Origin", "https://trusted.example")
  pre_h = map_set<Text, Text>(pre_h, "Access-Control-Request-Method", "POST")
  const pre = web_client.request(web_client.ClientRequest { method: "OPTIONS", url: base + "/csrf", headers: pre_h, body: b"" }, cfg)?
  if pre.status != 204 || web_client.header(pre, "access-control-allow-origin") != Some("https://trusted.example") {
    return Err("live preflight failed")
  }

  // 2. CSRF protected POST: valid vs invalid.
  const tok = web_mw.csrf_token(b"live-csrf-secret", "s1")
  var csrf_h = map_set<Text, Text>(map_empty<Text, Text>(), "X-CSRF-Token", tok)
  csrf_h = map_set<Text, Text>(csrf_h, "Origin", "https://trusted.example")
  const ok_csrf = web_client.request(web_client.ClientRequest { method: "POST", url: base + "/csrf", headers: csrf_h, body: b"x" }, cfg)?
  if ok_csrf.status != 200 || web_client.response_text(ok_csrf)? != "csrf-ok" { return Err("live csrf ok failed") }
  if web_client.header(ok_csrf, "access-control-allow-origin") != Some("https://trusted.example") { return Err("live cors header missing") }

  const bad_csrf = web_client.request(web_client.ClientRequest { method: "POST", url: base + "/csrf", headers: map_set<Text, Text>(map_empty<Text, Text>(), "X-CSRF-Token", "bad"), body: b"x" }, cfg)?
  if bad_csrf.status != 403 { return Err("live bad csrf should 403") }

  // 3. Rate limiter: 2 allowed, 3rd returns 429.
  const l1 = web_client.get(base + "/limited", cfg)?
  const l2 = web_client.get(base + "/limited", cfg)?
  const l3 = web_client.get(base + "/limited", cfg)?
  if l1.status != 200 || l2.status != 200 || l3.status != 429 { return Err("live rate limit failed") }

  // 4. Static file serving and traversal rejection over HTTP.
  const st_ok = web_client.get(base + "/static/hello.txt", cfg)?
  if st_ok.status != 200 || web_client.response_text(st_ok)? != "served-by-mw" { return Err("live static ok failed") }
  if web_client.header(st_ok, "x-content-type-options") != Some("nosniff") { return Err("live nosniff missing") }

  const st_bad = web_client.get(base + "/static/%2e%2e/hello.txt", cfg)?
  if st_bad.status != 400 { return Err("live static traversal not blocked") }

  const _ = web_client.get(base + "/stop", cfg)?
  print("LIVE_MW_OK")
  return Ok(())
}
"#
    .replace("SRV_ADDR", &addr);

    let cli_dir = TestDir::with_files(
        "web-mw-live-cli",
        &[
            ("live_mw_cli.rift", &client_src),
            ("web_client.rift", WEB_CLIENT),
            ("web_http.rift", WEB_HTTP),
            ("web_auth.rift", WEB_AUTH),
            ("web_mw.rift", WEB_MW),
        ],
    );
    let out = run_rift_dir(&cli_dir, &cli_dir, &[]);
    assert!(out.contains("LIVE_MW_OK"), "{out}");

    server.finish();
    let logs = srv_out.join().unwrap();
    // Every access log line after the address line must be valid JSON.
    let log_lines: Vec<&str> = logs.lines().skip(1).collect();
    assert!(!log_lines.is_empty(), "expected structured access logs");
    for line in &log_lines {
        assert!(
            line.starts_with('{')
                && line.ends_with('}')
                && line.contains("\"request_id\":\"live-1\""),
            "malformed access log line: {line}"
        );
    }
}

/// Accepts one connection, reads the head of the request, and returns both.
fn accept_request(listener: &TcpListener) -> (std::net::TcpStream, String) {
    let (stream, _) = common::bounded("a request", || listener.accept().unwrap());
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(TIMEOUT)).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut head).unwrap(), 0, "{head:?}");
    }
    (stream, head)
}

#[test]
fn a_streamed_body_reaches_the_program_before_the_response_ends() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let client = r#"module client
import web_client
import web_sse

type State = record {
  reader: web_sse.Reader
  events: I64
}

function show(state: State, part: Bytes) -> Result<State, Text>
effects { io }
{
  var events: List<web_sse.Event> = []
  const next = web_sse.feed(state.reader, part, inout events)?
  for e in events { print(e.name + " " + e.data) }
  return Ok(State { reader: next, events: state.events + list_length(events) })
}

function stream(path: Text, timeout_ms: I64, limit: I64) -> Result<web_client.Streamed<State>, Text>
effects { net, clock, fs, io }
{
  const cfg = web_client.ClientConfig { ..web_client.default_config(), timeout_ms: timeout_ms, max_body_bytes: limit }
  const headers = map_set<Text, Text>(map_empty<Text, Text>(), "x-api-key", "secret")
  const req = web_client.ClientRequest { method: "GET", url: "http://ADDRESS" + path, headers: headers, body: b"" }
  return web_client.request_stream(req, cfg, State { reader: web_sse.reader(1000), events: 0 }, show)
}

function outcome(result: Result<web_client.Streamed<State>, Text>) -> Text {
  return match result {
    Ok(s) => f"{s.response.status} {s.state.events} {text_of_bytes_lossy(s.response.body)}"
    Err(e) => "error " + e
  }
}

function main() -> Result<Unit, Text>
effects { net, clock, fs, io }
{
  print(outcome(stream("/moved", 20000, 1000)))
  print(outcome(stream("/busy", 20000, 1000)))
  print(outcome(stream("/silent", 100, 1000)))
  print(outcome(stream("/long", 20000, 10)))
  print(outcome(stream("/cut", 20000, 1000)))
  return Ok(())
}
"#
    .replace("ADDRESS", &address);
    let dir = TestDir::with_files("web-client-stream", &[("client.rift", &client)]);
    let mut process = Process(
        rift()
            .arg("run")
            .arg(&*dir)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut lines = BufReader::new(process.0.stdout.take().unwrap());
    let mut line = move || {
        let mut text = String::new();
        common::bounded("a line of the client", || {
            lines.read_line(&mut text).unwrap()
        });
        text.trim_end().to_owned()
    };

    let (mut moved, _) = accept_request(&listener);
    moved
        .write_all(
            b"HTTP/1.1 302 Found\r\nLocation: /events\r\nContent-Length: 9\r\n\r\ndata: no\n",
        )
        .unwrap();
    let (mut events, head) = accept_request(&listener);
    assert!(head.starts_with("GET /events "), "{head}");
    assert!(
        head.to_ascii_lowercase().contains("x-api-key: secret"),
        "{head}"
    );
    events
        .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n16\r\nevent: one\ndata: a\n\nda\r\n")
        .unwrap();
    // The rest is sent after the client printed the first event.
    assert_eq!(line(), "one a");
    events.write_all(b"6\r\nta: b\n\r\n1\r\n\n\r\n").unwrap();
    assert_eq!(line(), "message b");
    events.write_all(b"0\r\n\r\n").unwrap();
    assert_eq!(line(), "200 2");

    let (mut busy, _) = accept_request(&listener);
    busy.write_all(b"HTTP/1.1 529 Overloaded\r\nContent-Length: 13\r\n\r\ndata: later\n\n")
        .unwrap();
    assert_eq!(line(), "529 0 data: later");
    assert_eq!((line(), line()), (String::new(), String::new()));

    let (mut silent, _) = accept_request(&listener);
    silent
        .write_all(b"HTTP/1.1 200 OK\r\n\r\ndata: first\n\n")
        .unwrap();
    assert_eq!(line(), "message first");
    assert_eq!(line(), "error timed out");

    let (mut long, _) = accept_request(&listener);
    long.write_all(b"HTTP/1.1 200 OK\r\n\r\ndata: 0123456789\n\n")
        .unwrap();
    assert_eq!(line(), "error response body exceeds limit");

    let (mut cut, _) = accept_request(&listener);
    cut.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\ndata: x\n\n")
        .unwrap();
    drop(cut);
    assert_eq!(line(), "message x");
    assert_eq!(line(), "error unexpected end of response body");
    process.finish();
}

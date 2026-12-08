//! Live loopback integration tests for `web_client` retries/helpers, `web_webhook`
//! signing/verification/delivery, and `web_rpc` typed JSON RPC client.

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rift::host::LiveHost;
use rift::store::Workspace;
use rift::vm::{self, Limits, Native};

fn load_web_sources(extra_src: &str) -> Vec<(String, String)> {
    let pkg_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/rift-web");
    let mut sources = Vec::new();
    for name in ["web_client.rift", "web_webhook.rift", "web_rpc.rift"] {
        let text = std::fs::read_to_string(pkg_dir.join(name)).unwrap();
        sources.push((name.to_string(), text));
    }
    sources.push(("driver.rift".to_string(), extra_src.to_string()));
    sources
}

fn run_driver(src: &str) -> String {
    let sources = load_web_sources(src);
    let (ws, _) = Workspace::build(sources, 1);
    let errs: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| rift::diag::is_error(d.code))
        .collect();
    assert!(errs.is_empty(), "compile errors: {errs:#?}");
    let entry = vm::find_entry(&ws, Some("driver.main")).unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let limits = Limits {
        max_steps: None,
        native: Native::Typed,
        tasks: 2,
    };
    let res = common::bounded("rift_web_plumbing run", || {
        vm::run(&ws, entry, Vec::new(), &mut host, limits)
    });
    drop(host);
    assert!(res.is_ok(), "runtime error: {:?}", res.err());
    String::from_utf8(out).unwrap()
}

fn read_http_request(stream: &mut std::net::TcpStream) -> String {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let mut content_len: Option<usize> = None;
    let mut header_end: Option<usize> = None;
    loop {
        let n = stream.read(&mut tmp).unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if header_end.is_none()
            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos + 4);
            let head = String::from_utf8_lossy(&buf[..pos]);
            for line in head.lines() {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().ok();
                }
            }
        }
        if let Some(he) = header_end {
            let need = content_len.unwrap_or(0);
            if buf.len() >= he + need {
                break;
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

#[test]
fn web_client_retry_webhook_delivery_and_rpc_client_work_end_to_end() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let retry_hits = Arc::new(AtomicUsize::new(0));
    let retry_hits_srv = Arc::clone(&retry_hits);

    let server = std::thread::spawn(move || {
        // Expect 5 HTTP requests:
        // 1) GET /flaky -> 503 with Retry-After: 0
        // 2) GET /flaky -> 200 {"recovered":true}
        // 3) POST /hook -> 200 echoes signature header & body in JSON
        // 4) POST /api/fn/create_item -> 200 {"ok":true,"data":{"id":99}}
        // 5) POST /api/fn/forbidden -> 403 {"code":"FORBIDDEN","error":"denied"}
        for _ in 0..5 {
            let (mut stream, _) = common::bounded("accept mock web_plumbing client", || {
                listener.accept().unwrap()
            });
            let raw = common::bounded("read mock web_plumbing request", || {
                read_http_request(&mut stream)
            });
            let first_line = raw.lines().next().unwrap_or("");
            let body = raw.split_once("\r\n\r\n").map_or("", |(_, b)| b);
            let (status, extra_hdr, resp_body) = if first_line.starts_with("GET /flaky ") {
                let n = retry_hits_srv.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (
                        "503 Service Unavailable",
                        "Retry-After: 0\r\n",
                        "{\"busy\":true}".to_string(),
                    )
                } else {
                    ("200 OK", "", "{\"recovered\":true}".to_string())
                }
            } else if first_line.starts_with("POST /hook ") {
                let sig = raw
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case("x-webhook-signature")
                            .then(|| v.trim().to_string())
                    })
                    .unwrap_or_default();
                let evt = raw
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case("x-webhook-event")
                            .then(|| v.trim().to_string())
                    })
                    .unwrap_or_default();
                (
                    "200 OK",
                    "",
                    format!(
                        "{{\"sig\":\"{}\",\"event\":\"{}\",\"len\":{}}}",
                        sig,
                        evt,
                        body.len()
                    ),
                )
            } else if first_line.starts_with("POST /api/fn/create_item ") {
                assert!(
                    raw.contains("Authorization: Bearer tok_123")
                        || raw.contains("authorization: Bearer tok_123"),
                    "missing bearer header in RPC request:\n{raw}"
                );
                (
                    "200 OK",
                    "",
                    "{\"ok\":true,\"data\":{\"id\":99}}".to_string(),
                )
            } else {
                (
                    "403 Forbidden",
                    "",
                    "{\"code\":\"FORBIDDEN\",\"error\":\"denied\"}".to_string(),
                )
            };
            let wire = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
            let _ = stream.write_all(wire.as_bytes());
        }
    });

    let driver = format!(
        r#"module driver
import web_client
import web_webhook
import web_rpc

function main() -> Result<Unit, Text>
effects {{ net, clock, fs, io }}
{{
  const base = "http://127.0.0.1:{port}"
  const cfg = web_client.default_config()
  const retry = web_client.RetryConfig {{ max_retries: 3, base_delay_ms: 10, max_delay_ms: 50, retry_non_idempotent: false }}

  // 1. Retried GET recovers from 503 -> 200.
  const flaky_req = web_client.ClientRequest {{
    method: "GET",
    url: base + "/flaky",
    headers: map_empty<Text, Text>(),
    body: b""
  }}
  const r1 = web_client.request_with_retry(flaky_req, cfg, retry)?
  print("flaky:" + text_of_int(r1.status))

  // 2. Signed webhook delivery + receiver verification.
  const secret = b"whsec_live_123"
  const payload = Json.Object(map_set<Text, Json>(map_empty<Text, Json>(), "job", Json.Int(7)))
  const hook_resp = web_webhook.deliver_webhook(base + "/hook", secret, "job.done", payload, cfg, retry)?
  const hook_json = web_client.response_json(hook_resp)?
  const echoed_sig = match hook_json {{
    Json.Object(m) => match map_get<Text, Json>(m, "sig") {{
      Some(Json.Text(s)) => s
      _ => ""
    }}
    _ => ""
  }}
  const verified = web_webhook.verify_signature(secret, echoed_sig, bytes_of_text(json_text(payload)), now_ms() / 1000, 300)
  const hook_ok = match verified {{ Ok(_) => "ok" Err(e) => "err:" + e }}
  print("hook:" + hook_ok)

  // 3. Typed RPC client call + structured error decoding.
  const rpc = web_rpc.new_client(base, "tok_123")
  const created = match web_rpc.call_fn(rpc, "create_item", payload) {{
    Ok(Json.Object(m)) => match map_get<Text, Json>(m, "id") {{
      Some(Json.Int(id)) => text_of_int(id)
      _ => "bad"
    }}
    Ok(_) => "bad"
    Err(e) => "err:" + e.code
  }}
  print("rpc_ok:" + created)

  const denied = match web_rpc.call_fn(rpc, "forbidden", payload) {{
    Ok(_) => "unexpected_ok"
    Err(e) => text_of_int(e.status) + ":" + e.code + ":" + e.message
  }}
  print("rpc_err:" + denied)
  return Ok(())
}}
"#
    );

    let out = run_driver(&driver);
    common::bounded("join loopback server", || server.join().unwrap());
    assert_eq!(retry_hits.load(Ordering::SeqCst), 2);
    assert_eq!(
        out,
        "flaky:200\nhook:ok\nrpc_ok:99\nrpc_err:403:FORBIDDEN:denied\n"
    );
}

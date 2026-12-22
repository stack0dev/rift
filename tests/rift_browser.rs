mod common;

use common::TestDir;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;

const PACKAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-browser");

#[test]
fn rift_browser_checks_cleanly() {
    let output = common::bounded("rift check rift-browser", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["check", PACKAGE])
            .output()
            .unwrap()
    });
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{report}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(report.contains("0 error(s), 0 lint(s), 0 of "), "{report}");
    assert!(report.contains("example(s) failed"), "{report}");
    assert!(report.contains(", 0 fail"), "{report}");
}

#[test]
fn rift_browser_cli_snapshot_query_and_audit_on_local_html() {
    let dir = TestDir::new("rift-browser-cli");
    let broken_html = dir.join("broken.html");
    let clean_html = dir.join("clean.html");

    std::fs::write(
        &broken_html,
        r#"<!doctype html>
<html>
<head><title>Audit Fixture</title></head>
<body>
  <main>
    <a class="nav" href="/docs">Docs</a>
    <a class="nav" href="/pricing">Pricing</a>
    <form action="/submit">
      <label for="email">Email</label>
      <input id="email" type="email" value="ada@example.com">
      <button type="submit">Save</button>
    </form>
    <div id="dup">First</div>
    <div id="dup">Second</div>
    <img src="hero.png">
  </main>
</body>
</html>
"#,
    )
    .unwrap();

    std::fs::write(
        &clean_html,
        r#"<!doctype html>
<html>
<head><title>Clean Fixture</title></head>
<body>
  <main>
    <h1>Ready</h1>
    <img src="logo.png" alt="Rift logo">
    <a href="/next">Continue</a>
  </main>
</body>
</html>
"#,
    )
    .unwrap();

    let broken_str = broken_html.to_str().unwrap();
    let clean_str = clean_html.to_str().unwrap();

    // 1. snapshot --json
    let snap = common::bounded("rift-browser snapshot", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["run", PACKAGE, "--", "snapshot", broken_str, "--json"])
            .output()
            .unwrap()
    });
    assert!(
        snap.status.success(),
        "snapshot failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&snap.stdout),
        String::from_utf8_lossy(&snap.stderr)
    );
    let snap_out = String::from_utf8(snap.stdout).unwrap();
    assert!(
        snap_out.contains("\"title\":\"Audit Fixture\""),
        "{snap_out}"
    );
    assert!(snap_out.contains("\"@e1\""), "{snap_out}");
    assert!(snap_out.contains("\"name\":\"Save\""), "{snap_out}");

    // 2. query --json
    let query = common::bounded("rift-browser query", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                PACKAGE,
                "--",
                "query",
                broken_str,
                "main a.nav",
                "--json",
            ])
            .output()
            .unwrap()
    });
    assert!(
        query.status.success(),
        "query failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&query.stdout),
        String::from_utf8_lossy(&query.stderr)
    );
    let query_out = String::from_utf8(query.stdout).unwrap();
    assert!(query_out.contains("\"count\":2"), "{query_out}");
    assert!(query_out.contains("\"text\":\"Docs\""), "{query_out}");
    assert!(query_out.contains("\"text\":\"Pricing\""), "{query_out}");

    // 3. audit --json on broken page must exit 1 and flag duplicate_id + missing_alt
    let audit_bad = common::bounded("rift-browser audit broken", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["run", PACKAGE, "--", "audit", broken_str, "--json"])
            .output()
            .unwrap()
    });
    assert_eq!(
        audit_bad.status.code(),
        Some(1),
        "expected exit 1 on broken HTML: stdout={}\nstderr={}",
        String::from_utf8_lossy(&audit_bad.stdout),
        String::from_utf8_lossy(&audit_bad.stderr)
    );
    let audit_bad_out = String::from_utf8(audit_bad.stdout).unwrap();
    assert!(audit_bad_out.contains("\"errors\":2"), "{audit_bad_out}");
    assert!(
        audit_bad_out.contains("\"code\":\"duplicate_id\""),
        "{audit_bad_out}"
    );
    assert!(
        audit_bad_out.contains("\"code\":\"missing_alt\""),
        "{audit_bad_out}"
    );

    // 4. audit --json on clean page must exit 0 with 0 errors and 0 warnings
    let audit_ok = common::bounded("rift-browser audit clean", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["run", PACKAGE, "--", "audit", clean_str, "--json"])
            .output()
            .unwrap()
    });
    assert!(
        audit_ok.status.success(),
        "expected exit 0 on clean HTML: stdout={}\nstderr={}",
        String::from_utf8_lossy(&audit_ok.stdout),
        String::from_utf8_lossy(&audit_ok.stderr)
    );
    let audit_ok_out = String::from_utf8(audit_ok.stdout).unwrap();
    assert!(audit_ok_out.contains("\"errors\":0"), "{audit_ok_out}");
    assert!(audit_ok_out.contains("\"warnings\":0"), "{audit_ok_out}");
}

#[test]
fn rift_browser_layout_audit_eval_and_png_screenshot() {
    let dir = TestDir::new("rift-browser-m2");
    let page_html = dir.join("responsive.html");
    let png_path = dir.join("responsive_audit.png");

    std::fs::write(
        &page_html,
        r#"<!doctype html>
<html>
<head>
  <title>Before</title>
  <style>
    body { margin: 0; padding: 12px; background: #0f172a; color: #f8fafc; }
    .wide { width: 520px; padding: 8px; background: #1e293b; color: #f8fafc; }
    .clip { width: 120px; height: 18px; overflow: hidden; }
    .muted { color: #334155; background: #1e293b; }
    .b1 { position: absolute; left: 20px; top: 200px; width: 120px; height: 34px; }
    .b2 { position: absolute; left: 50px; top: 210px; width: 120px; height: 34px; }
  </style>
</head>
<body>
  <h1 id="heading">SSR</h1>
  <div class="wide">Wide banner overflows mobile viewport</div>
  <div class="clip">Long ticker text that clips inside 18px container</div>
  <p class="muted">Low contrast helper text</p>
  <button class="b1">Save</button>
  <button class="b2">Cancel</button>
  <script>
    document.title = "Hydrated";
    document.getElementById("heading").textContent = "Client Ready";
    console.log("hydrated ok");
  </script>
</body>
</html>
"#,
    )
    .unwrap();

    let page_str = page_html.to_str().unwrap();
    let png_str = png_path.to_str().unwrap();

    // 1. Mobile layout audit catches overflow, overlap, clipped_text, low_contrast, and small_tap_target
    let lay = common::bounded("rift-browser layout --mobile", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run", PACKAGE, "--", "layout", page_str, "--mobile", "--json",
            ])
            .output()
            .unwrap()
    });
    assert_eq!(
        lay.status.code(),
        Some(1),
        "expected exit 1 on layout errors: stdout={}\nstderr={}",
        String::from_utf8_lossy(&lay.stdout),
        String::from_utf8_lossy(&lay.stderr)
    );
    let lay_out = String::from_utf8(lay.stdout).unwrap();
    assert!(
        lay_out.contains("\"code\":\"horizontal_overflow\""),
        "{lay_out}"
    );
    assert!(
        lay_out.contains("\"code\":\"overlapping_interactive\""),
        "{lay_out}"
    );
    assert!(lay_out.contains("\"code\":\"clipped_text\""), "{lay_out}");
    assert!(lay_out.contains("\"code\":\"low_contrast\""), "{lay_out}");
    assert!(
        lay_out.contains("\"code\":\"small_tap_target\""),
        "{lay_out}"
    );

    // 2. eval hydrates inline script and evaluates expression (works in both quickjs-ng and rift-lite)
    let eval = common::bounded("rift-browser eval", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                PACKAGE,
                "--",
                "eval",
                page_str,
                "document.getElementById(\"heading\").textContent",
                "--json",
            ])
            .output()
            .unwrap()
    });
    assert!(
        eval.status.success(),
        "eval failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&eval.stdout),
        String::from_utf8_lossy(&eval.stderr)
    );
    let eval_out = String::from_utf8(eval.stdout).unwrap();
    assert!(
        eval_out.contains("\"eval_result\":\"Client Ready\""),
        "{eval_out}"
    );
    assert!(eval_out.contains("\"title\":\"Hydrated\""), "{eval_out}");

    // 3. screenshot renders a valid PNG
    let shot = common::bounded("rift-browser screenshot", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                PACKAGE,
                "--",
                "screenshot",
                page_str,
                png_str,
                "--viewport",
                "320x240",
                "--js",
                "--json",
            ])
            .output()
            .unwrap()
    });
    assert!(
        shot.status.success(),
        "screenshot failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&shot.stdout),
        String::from_utf8_lossy(&shot.stderr)
    );
    let bytes = std::fs::read(&png_path).expect("screenshot PNG should exist");
    assert!(
        bytes.len() > 200_000,
        "unexpectedly small PNG: {}",
        bytes.len()
    );
    assert_eq!(&bytes[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
}

#[test]
fn rift_browser_serve_stdio_json_rpc_session() {
    let dir = TestDir::new("rift-browser-serve");
    let page_html = dir.join("app.html");
    let png_path = dir.join("serve_shot.png");

    std::fs::write(
        &page_html,
        r#"<!doctype html>
<html>
<head><title>Serve App</title></head>
<body>
  <input id="user" type="text" value="guest">
  <button id="go">Go</button>
</body>
</html>
"#,
    )
    .unwrap();

    let cmds = format!(
        "{{\"cmd\":\"status\"}}\n{{\"cmd\":\"open\",\"url\":{:?},\"js\":false}}\n{{\"cmd\":\"fill\",\"ref\":\"@e1\",\"value\":\"ada\"}}\n{{\"cmd\":\"viewport\",\"width\":240,\"height\":180}}\n{{\"cmd\":\"screenshot\",\"path\":{:?},\"overlay\":false}}\n{{\"cmd\":\"quit\"}}\n",
        page_html.to_str().unwrap(),
        png_path.to_str().unwrap()
    );

    let output = common::bounded("rift-browser serve", || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["run", PACKAGE, "--", "serve"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(cmds.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    });
    assert!(
        output.status.success(),
        "serve failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let out = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 6, "expected 6 JSON replies, got:\n{out}");
    for l in &lines {
        assert!(l.contains("\"ok\":true"), "reply failed: {l}");
    }
    assert!(
        lines[2].contains("\"value\":\"ada\""),
        "fill failed: {}",
        lines[2]
    );
    assert!(
        lines[5].contains("\"bye\":true"),
        "quit failed: {}",
        lines[5]
    );

    let bytes = std::fs::read(&png_path).expect("serve screenshot should exist");
    assert_eq!(&bytes[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
}

#[test]
fn rift_browser_m3_external_resources_and_mcp_server() {
    let dir = TestDir::new("rift-browser-m3");
    let css_path = dir.join("app.css");
    let js_path = dir.join("app.js");
    let html_path = dir.join("index.html");

    std::fs::write(
        &css_path,
        "body { margin: 0; } .wide { width: 520px; height: 40px; background: #1e293b; color: #fff; }\n",
    )
    .unwrap();
    std::fs::write(
        &js_path,
        "document.getElementById(\"status\").textContent = \"External Script Loaded\";\n",
    )
    .unwrap();
    std::fs::write(
        &html_path,
        r#"<!doctype html>
<html>
<head>
  <title>M3 External App</title>
  <link rel="stylesheet" href="app.css">
</head>
<body>
  <h1 id="status">Loading...</h1>
  <div class="wide">External CSS overflow test</div>
  <button id="ok">Continue</button>
  <script src="app.js"></script>
</body>
</html>
"#,
    )
    .unwrap();

    let html_str = html_path.to_str().unwrap();

    // 1. External stylesheet is automatically loaded by `layout --mobile`
    let lay = common::bounded("rift-browser external css layout", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run", PACKAGE, "--", "layout", html_str, "--mobile", "--json",
            ])
            .output()
            .unwrap()
    });
    assert_eq!(lay.status.code(), Some(1));
    let lay_out = String::from_utf8(lay.stdout).unwrap();
    assert!(
        lay_out.contains("\"code\":\"horizontal_overflow\""),
        "external CSS should trigger horizontal_overflow: {lay_out}"
    );

    // 2. External <script src="app.js"> executes under `eval`
    let eval = common::bounded("rift-browser external js eval", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                PACKAGE,
                "--",
                "eval",
                html_str,
                "document.getElementById(\"status\").textContent",
                "--json",
            ])
            .output()
            .unwrap()
    });
    assert!(
        eval.status.success(),
        "eval failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&eval.stdout),
        String::from_utf8_lossy(&eval.stderr)
    );
    let eval_out = String::from_utf8(eval.stdout).unwrap();
    assert!(
        eval_out.contains("\"eval_result\":\"External Script Loaded\""),
        "{eval_out}"
    );

    // 3. Native JSON-RPC 2.0 MCP server handshake + tools/list + tools/call
    let rpc_input = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{{}}}}\n\
{{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}}\n\
{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}}\n\
{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{{\"name\":\"browser_open\",\"arguments\":{{\"url\":{:?},\"js\":true,\"viewport\":\"390x844\"}}}}}}\n\
{{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{{\"name\":\"browser_layout\",\"arguments\":{{}}}}}}\n",
        html_str
    );

    let mcp = common::bounded("rift-browser mcp", || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["run", PACKAGE, "--", "mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(rpc_input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    });
    assert!(
        mcp.status.success(),
        "mcp failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&mcp.stdout),
        String::from_utf8_lossy(&mcp.stderr)
    );
    let mcp_out = String::from_utf8(mcp.stdout).unwrap();
    let lines: Vec<&str> = mcp_out.lines().collect();
    assert_eq!(lines.len(), 4, "expected 4 JSON-RPC replies:\n{mcp_out}");
    assert!(lines[0].contains("\"protocolVersion\":\"2024-11-05\""));
    assert!(lines[1].contains("\"browser_open\"") && lines[1].contains("\"browser_screenshot\""));
    assert!(lines[2].contains("\"isError\":false") && lines[2].contains("M3 External App"));
    assert!(lines[3].contains("\"isError\":false") && lines[3].contains("horizontal_overflow"));
}

#[test]
fn rift_browser_m3_live_http_external_css_js_and_fetch_hydration() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);

    let srv = thread::spawn(move || {
        while !stop_srv.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (ct, body) = match path {
                        "/app.css" => (
                            "text/css",
                            "body { margin: 0; } .wide { width: 520px; height: 32px; }",
                        ),
                        "/app.js" => (
                            "application/javascript",
                            "document.getElementById(\"js-tag\").textContent = \"HTTP_JS_OK\";\n\
                             (async () => {\n\
                               const r = await fetch(\"/api/metrics\");\n\
                               const d = await r.json();\n\
                               document.getElementById(\"api-val\").textContent = d.region + \":\" + d.active;\n\
                             })();",
                        ),
                        "/api/metrics" => {
                            ("application/json", "{\"region\":\"us-west\",\"active\":42}")
                        }
                        _ => (
                            "text/html; charset=utf-8",
                            "<!doctype html><html><head><title>Live HTTP M3</title>\
                             <link rel=\"stylesheet\" href=\"/app.css\"></head>\
                             <body><div id=\"js-tag\">SSR</div><div id=\"api-val\">pending</div>\
                             <div class=\"wide\">Overflow</div>\
                             <script src=\"/app.js\"></script></body></html>",
                        ),
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let url = format!("http://{addr}/");
    let eval = common::bounded("rift-browser live http eval", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                PACKAGE,
                "--",
                "eval",
                &url,
                "document.getElementById(\"js-tag\").textContent",
                "--json",
            ])
            .output()
            .unwrap()
    });
    assert!(
        eval.status.success(),
        "live http eval failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&eval.stdout),
        String::from_utf8_lossy(&eval.stderr)
    );
    let eval_out = String::from_utf8(eval.stdout).unwrap();
    assert!(
        eval_out.contains("\"eval_result\":\"HTTP_JS_OK\""),
        "{eval_out}"
    );
    if eval_out.contains("\"engine\":\"quickjs-ng\"") {
        // Under QuickJS-NG, verify cooperative await fetch("/api/metrics") resolved and mutated the DOM!
        let api_check = common::bounded("rift-browser live http fetch()", || {
            Command::new(env!("CARGO_BIN_EXE_rift"))
                .args([
                    "run",
                    PACKAGE,
                    "--",
                    "eval",
                    &url,
                    "document.getElementById(\"api-val\").textContent",
                    "--json",
                ])
                .output()
                .unwrap()
        });
        let api_out = String::from_utf8(api_check.stdout).unwrap();
        assert!(
            api_out.contains("\"eval_result\":\"us-west:42\""),
            "expected cooperative fetch() to hydrate api-val: {api_out}"
        );
    }

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
}

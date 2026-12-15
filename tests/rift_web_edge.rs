mod common;

use common::TestDir;
use std::path::{Path, PathBuf};
use std::process::Command;

const WEB_PACKAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-web");

fn edge_modules() -> Vec<PathBuf> {
    let root = Path::new(WEB_PACKAGE);
    vec![
        root.join("web_http.rift"),
        root.join("web_html.rift"),
        root.join("web_auth.rift"),
        root.join("web_edge.rift"),
    ]
}

fn node_available() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[test]
fn rift_web_edge_package_checks() {
    let output = common::bounded("rift check rift-web", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["check", WEB_PACKAGE])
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
}

#[test]
fn wasm_text_ext_builtins_match_interpreter() {
    let dir = TestDir::new("wasm-text-ext");
    let src = dir.join("ext_test.rift");
    std::fs::write(
        &src,
        r#"module ext_test

function run_all() -> Text {
  var out: List<Text> = []

  // text_equal_ignore_ascii_case
  out = list_push<Text>(out, if text_equal_ignore_ascii_case("Content-Type", "content-type") { "eq1:1" } else { "eq1:0" })
  out = list_push<Text>(out, if text_equal_ignore_ascii_case("Content-Type", "content-len") { "eq2:1" } else { "eq2:0" })
  out = list_push<Text>(out, if text_equal_ignore_ascii_case("café", "CAFé") { "eq3:1" } else { "eq3:0" })

  // text_find (char index across ASCII + multi-byte UTF-8)
  const f1 = match text_find("hello world", "world") { Some(i) => text_of_int(i) None => "none" }
  const f2 = match text_find("héllo 🦀 world", "🦀") { Some(i) => text_of_int(i) None => "none" }
  const f3 = match text_find("héllo 🦀 world", "world") { Some(i) => text_of_int(i) None => "none" }
  const f4 = match text_find("abc", "") { Some(i) => text_of_int(i) None => "none" }
  const f5 = match text_find("abc", "xyz") { Some(i) => text_of_int(i) None => "none" }
  out = list_push<Text>(out, "find:" + f1 + "," + f2 + "," + f3 + "," + f4 + "," + f5)

  for part in ["aba", "é", "", "β", "éababa!"] {
    const last = match text_find_last("éababa", part) { Some(i) => text_of_int(i) None => "none" }
    out = list_push<Text>(out, "last:" + last)
  }
  const end = match text_find_last("", "") { Some(i) => text_of_int(i) None => "none" }
  out = list_push<Text>(out, "empty:" + end)

  // text_trim (ASCII + Unicode whitespace)
  const nbsp = text_of_codes([160])
  const ideo = text_of_codes([12288])
  out = list_push<Text>(out, "trim1:[" + text_trim("  \t\r\nhello world \n ") + "]")
  out = list_push<Text>(out, "trim2:[" + text_trim(nbsp + ideo + "🦀" + ideo + " ") + "]")
  out = list_push<Text>(out, "trim3:[" + text_trim("   \t ") + "]")

  // text_trim_set
  out = list_push<Text>(out, "tset1:[" + text_trim_set("///api/v1///", "/") + "]")
  out = list_push<Text>(out, "tset2:[" + text_trim_set("🦀éhelloé🦀", "🦀é") + "]")

  // text_replace
  out = list_push<Text>(out, "rep1:[" + text_replace("a<b&c>d", "&", "&amp;") + "]")
  out = list_push<Text>(out, "rep2:[" + text_replace("aaaa", "aa", "b") + "]")
  out = list_push<Text>(out, "rep3:[" + text_replace("🦀-🦀", "🦀", "ok") + "]")

  // text_codes + text_of_codes round-trip
  const codes = text_codes("Aé中🦀")
  var cs: List<Text> = []
  for cp in codes {
    cs = list_push<Text>(cs, text_of_int(cp))
  }
  out = list_push<Text>(out, "codes:" + text_join(cs, ",") + ":" + text_of_codes(codes))

  // text_of_bytes (valid + invalid UTF-8)
  const v1 = match text_of_bytes(bytes_of_text("ok-é-中-🦀")) { Some(s) => s None => "none" }
  const inv_overlong = bytes_of_list([192, 128])
  const inv_surrogate = bytes_of_list([237, 160, 128])
  const inv_oob = bytes_of_list([244, 144, 128, 128])
  const inv_trunc = bytes_of_list([226, 130])
  const v2 = match text_of_bytes(inv_overlong) { Some(s) => s None => "none" }
  const v3 = match text_of_bytes(inv_surrogate) { Some(s) => s None => "none" }
  const v4 = match text_of_bytes(inv_oob) { Some(s) => s None => "none" }
  const v5 = match text_of_bytes(inv_trunc) { Some(s) => s None => "none" }
  out = list_push<Text>(out, "tob:" + v1 + "|" + v2 + "|" + v3 + "|" + v4 + "|" + v5)

  // text_of_bytes_lossy (valid + maximal subpart replacement)
  const mixed = bytes_of_list([65, 226, 130, 66, 240, 159, 152, 67, 128, 68])
  out = list_push<Text>(out, "lossy:" + text_of_bytes_lossy(mixed))

  // percent_decode
  const pd1 = match percent_decode(bytes_of_text("alice%20smith%2F%E2%9C%93")) {
    Some(b) => match text_of_bytes(b) { Some(s) => s None => "badutf8" }
    None => "none"
  }
  const pd2 = match percent_decode(bytes_of_text("bad%2")) { Some(_) => "some" None => "none" }
  const pd3 = match percent_decode(bytes_of_text("bad%ZZ")) { Some(_) => "some" None => "none" }
  out = list_push<Text>(out, "pd:" + pd1 + "|" + pd2 + "|" + pd3)

  // base64_encode (lengths 0, 1, 2, 3, 4 and binary bytes hitting + and /)
  const b0 = base64_encode(bytes_empty())
  const b1 = base64_encode(bytes_of_text("f"))
  const b2 = base64_encode(bytes_of_text("fo"))
  const b3 = base64_encode(bytes_of_text("foo"))
  const b4 = base64_encode(bytes_of_list([0, 255, 251, 254]))
  out = list_push<Text>(out, "b64:" + b0 + "|" + b1 + "|" + b2 + "|" + b3 + "|" + b4)

  return text_join(out, "\n")
}

function main() -> Unit
effects { io }
{
  print(run_all())
}
"#,
    )
    .unwrap();

    // Run on Rift typed interpreter (`RIFT_NATIVE=tir`) for deterministic oracle output.
    let run_out = common::bounded("rift run ext_test", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .env("RIFT_NATIVE", "tir")
            .args(["run", src.to_str().unwrap()])
            .output()
            .unwrap()
    });
    assert!(
        run_out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );
    let expected = String::from_utf8(run_out.stdout).unwrap();
    let expected = expected.trim_end_matches(['\r', '\n']);

    // Compile to WASM + JS.
    let wasm_path = dir.join("ext_test.wasm");
    let build_out = common::bounded("rift build --wasm --js ext_test", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "build",
                "--wasm",
                "--js",
                "--entry",
                "ext_test.run_all",
                src.to_str().unwrap(),
                "-o",
                wasm_path.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        build_out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&build_out.stdout),
        String::from_utf8_lossy(&build_out.stderr)
    );
    assert!(wasm_path.exists());
    let mjs_path = dir.join("ext_test.mjs");
    assert!(mjs_path.exists());

    if !node_available() {
        return;
    }

    let runner = dir.join("run.mjs");
    std::fs::write(
        &runner,
        r#"
import { pathToFileURL } from "node:url";
const mjsUrl = pathToFileURL(process.argv[2]).href;
const wasmUrl = pathToFileURL(process.argv[3]);
const { instantiate } = await import(mjsUrl);
const mod = await instantiate(wasmUrl);
process.stdout.write(mod.run_all());
"#,
    )
    .unwrap();

    let node_out = common::bounded("node wasm text_ext parity", || {
        Command::new("node")
            .args([
                runner.to_str().unwrap(),
                mjs_path.to_str().unwrap(),
                wasm_path.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        node_out.status.success(),
        "node failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&node_out.stdout),
        String::from_utf8_lossy(&node_out.stderr)
    );
    let actual = String::from_utf8(node_out.stdout).unwrap();
    assert_eq!(actual, expected, "WASM output diverged from Rift runtime");
}

#[test]
fn rift_web_edge_wasm_fetch_adapter_end_to_end() {
    let dir = TestDir::new("rift-web-edge");
    let wasm_path = dir.join("rift_app.wasm");
    let mjs_path = dir.join("rift_app.mjs");
    let dts_path = dir.join("rift_app.d.ts");

    let mut args: Vec<String> = vec![
        "build".into(),
        "--wasm".into(),
        "--js".into(),
        "--entry".into(),
        "web_edge.demo_fetch".into(),
    ];
    for m in edge_modules() {
        args.push(m.to_str().unwrap().to_string());
    }
    args.push("-o".into());
    args.push(wasm_path.to_str().unwrap().to_string());

    let build = common::bounded("rift build --wasm --js web_edge", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(&args)
            .output()
            .unwrap()
    });
    assert!(
        build.status.success(),
        "wasm build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(wasm_path.exists());
    assert!(mjs_path.exists());
    assert!(dts_path.exists());

    let wasm_bytes = std::fs::read(&wasm_path).unwrap();
    assert!(
        wasm_bytes.len() < 150_000,
        "expected compact serverless WASM bundle (<150 KB), got {} bytes",
        wasm_bytes.len()
    );

    if !node_available() {
        return;
    }

    let adapter_path = Path::new(WEB_PACKAGE).join("edge").join("adapter.mjs");
    let runner = dir.join("edge_test.mjs");
    std::fs::write(
        &runner,
        r#"
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";

const mjsUrl = pathToFileURL(process.argv[2]).href;
const wasmUrl = pathToFileURL(process.argv[3]);
const adapterUrl = pathToFileURL(process.argv[4]).href;

const { instantiate } = await import(mjsUrl);
const { createFetchHandler } = await import(adapterUrl);

let fakeNow = 10_000;
const handler = createFetchHandler(() => instantiate(wasmUrl), {
  entry: "demo_fetch",
  now: () => fakeNow,
  maxBodyBytes: 1024,
});

// 1. GET / -> SSR HTML
{
  const res = await handler(new Request("https://demo.vercel.app/"));
  assert.equal(res.status, 200);
  assert.equal(res.headers.get("x-powered-by"), "rift-web");
  assert.match(res.headers.get("content-type") || "", /^text\/html/);
  const html = await res.text();
  assert.match(html, /Rift Web running in WebAssembly/);
}

// 2. HEAD / -> headers preserved, empty body
{
  const res = await handler(new Request("https://demo.vercel.app/", { method: "HEAD" }));
  assert.equal(res.status, 200);
  assert.equal(res.headers.get("x-powered-by"), "rift-web");
  assert.equal(await res.text(), "");
}

// 3. GET /api/health
{
  const res = await handler(new Request("https://demo.vercel.app/api/health"));
  assert.equal(res.status, 200);
  assert.deepEqual(await res.json(), { ok: true, runtime: "rift-web-wasm" });
}

// 4. GET /api/users/:id with percent-encoding and query string
{
  const res = await handler(new Request("https://demo.vercel.app/api/users/alice%20smith?role=admin&tag=v1#frag"));
  assert.equal(res.status, 200);
  assert.deepEqual(await res.json(), {
    id: "alice smith",
    query: { role: "admin", tag: "v1" },
  });
}

// 5. POST /api/echo (JSON & plain text)
{
  const res = await handler(new Request("https://demo.vercel.app/api/echo", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ hello: "edge", nums: [1, 2, 3] }),
  }));
  assert.equal(res.status, 200);
  assert.deepEqual(await res.json(), { echo: { hello: "edge", nums: [1, 2, 3] } });

  const txtRes = await handler(new Request("https://demo.vercel.app/api/echo", {
    method: "POST",
    body: "plain text payload",
  }));
  assert.equal(txtRes.status, 200);
  assert.equal(await txtRes.text(), "plain text payload");
}

// 6. POST /api/login -> HMAC-SHA256 Set-Cookie -> GET /api/me (valid, spoofed header, expired, tampered, missing)
{
  const loginRes = await handler(new Request("https://demo.vercel.app/api/login", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ user: "eric" }),
  }));
  assert.equal(loginRes.status, 200);
  const setCookie = loginRes.headers.get("set-cookie");
  assert.ok(setCookie && setCookie.startsWith("sid="), "expected sid Set-Cookie");
  assert.match(setCookie, /HttpOnly/);
  assert.match(setCookie, /SameSite=Lax/);
  assert.match(setCookie, /Secure/);
  const sidPair = setCookie.split(";")[0];

  // Valid cookie
  const meOk = await handler(new Request("https://demo.vercel.app/api/me", {
    headers: { cookie: sidPair },
  }));
  assert.equal(meOk.status, 200);
  assert.equal(meOk.headers.get("cache-control"), "no-store");
  assert.deepEqual(await meOk.json(), { user_id: "eric", tenant_id: "default", role: "member" });

  // Client-supplied x-rift-now-ms header cannot spoof clock
  const meSpoofFuture = await handler(new Request("https://demo.vercel.app/api/me", {
    headers: { cookie: sidPair, "x-rift-now-ms": "999999999999" },
  }));
  assert.equal(meSpoofFuture.status, 200);

  // Host clock advances past expiry; client-supplied x-rift-now-ms=0 cannot extend session
  fakeNow = 10_000 + 3_600_001;
  const meExpired = await handler(new Request("https://demo.vercel.app/api/me", {
    headers: { cookie: sidPair, "x-rift-now-ms": "0" },
  }));
  assert.equal(meExpired.status, 401);
  assert.equal(await meExpired.text(), "session expired");

  // Reset clock, test tampered cookie
  fakeNow = 10_000;
  const meTampered = await handler(new Request("https://demo.vercel.app/api/me", {
    headers: { cookie: sidPair + "x" },
  }));
  assert.equal(meTampered.status, 401);
  assert.equal(await meTampered.text(), "invalid signature");

  // Missing cookie
  const meMissing = await handler(new Request("https://demo.vercel.app/api/me"));
  assert.equal(meMissing.status, 401);
  assert.equal(await meMissing.text(), "missing session cookie");
}

// 7. 404 Not Found
{
  const res = await handler(new Request("https://demo.vercel.app/does-not-exist"));
  assert.equal(res.status, 404);
  assert.equal(await res.text(), "route not found: /does-not-exist");
}

// 8. 413 Payload Too Large (enforced before invoking WASM)
{
  const res = await handler(new Request("https://demo.vercel.app/api/echo", {
    method: "POST",
    body: "x".repeat(2048),
  }));
  assert.equal(res.status, 413);
  assert.deepEqual(await res.json(), { error: "payload too large" });
}

// 9. Repeated requests exercise WASM RC free-list without unbounded memory growth
{
  for (let i = 0; i < 50; i++) {
    const res = await handler(new Request(`https://demo.vercel.app/api/users/u${i}?n=${i}`));
    assert.equal(res.status, 200);
    const j = await res.json();
    assert.equal(j.id, `u${i}`);
    assert.equal(j.query.n, String(i));
  }
}

console.log("ALL_EDGE_CHECKS_PASSED");
"#,
    )
    .unwrap();

    let node_out = common::bounded("node edge adapter e2e", || {
        Command::new("node")
            .args([
                runner.to_str().unwrap(),
                mjs_path.to_str().unwrap(),
                wasm_path.to_str().unwrap(),
                adapter_path.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        node_out.status.success(),
        "node edge adapter test failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&node_out.stdout),
        String::from_utf8_lossy(&node_out.stderr)
    );
    let stdout = String::from_utf8(node_out.stdout).unwrap();
    assert!(stdout.contains("ALL_EDGE_CHECKS_PASSED"), "{stdout}");
}

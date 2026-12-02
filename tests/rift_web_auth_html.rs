mod common;

use common::TestDir;
use std::path::Path;
use std::process::Command;

const PACKAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-web");

fn cli(command: &str, paths: &[&Path]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg(command)
        .args(paths)
        .output()
        .unwrap();
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{report}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    report
}

fn check_examples(body: &str) {
    let dir = TestDir::with_files("web-auth-html", &[("suite.rift", body)]);
    let report = cli("check", &[Path::new(PACKAGE), &dir.join("suite.rift")]);
    assert!(report.contains("0 error(s), 0 lint(s), 0 of "), "{report}");
}

#[test]
fn package_checks_and_auth_proofs_pass() {
    let report = cli("check", &[Path::new(PACKAGE)]);
    assert!(report.contains("0 error(s), 0 lint(s), 0 of "), "{report}");
    assert!(report.contains("example(s) failed, 0 of "), "{report}");
    let stops = cli("stops", &[&Path::new(PACKAGE).join("web_auth.rift")]);
    assert!(
        stops.lines().any(|line| line.starts_with("stops: ")
            && line.ends_with("0 open, 0 fail")
            && !line.starts_with("stops: 0 sites")),
        "{stops}"
    );
}

#[test]
fn sha256_and_hmac_known_answers() {
    check_examples(
        r#"module vectors
import web_auth

function digest(input: Bytes) -> Text
example digest(b"") == "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
example digest(b"abc") == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
example digest(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq") == "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
{ return hex_of_bytes(web_auth.sha256(input)) }

function repeat_byte(byte: U8, n: I64) -> Bytes {
  var out = bytes_empty()
  while bytes_length(out) < n { out = bytes_push(out, byte) }
  return out
}

/// RFC 4231, cases 1, 2, and 6.
function mac(key: Bytes, msg: Bytes) -> Text
example mac(repeat_byte(11, 20), b"Hi There") == "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
example mac(b"Jefe", b"what do ya want for nothing?") == "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
example mac(repeat_byte(170, 131), b"Test Using Larger Than Block-Size Key - Hash Key First") == "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
{ return hex_of_bytes(web_auth.hmac_sha256(key, msg)) }
"#,
    );
}

#[test]
fn base64url_and_byte_comparisons() {
    check_examples(
        r#"module encoding
import web_auth

function round_trip() -> Bool
example round_trip()
{
  var data = bytes_empty()
  for i in list_range(0, 256) { data = bytes_push(data, u8_wrap(i)) }
  return web_auth.base64url_decode(web_auth.base64url_encode(data)) == Ok(data)
}

function cases() -> Bool
example cases()
{
  for s in ["A", "AB", "AAB", "a===", "+/", " A", "é"] {
    match web_auth.base64url_decode(s) { Ok(_) => return false Err(_) => {} }
  }
  return web_auth.base64url_encode(bytes_of_list([251, 255])) == "-_8" &&
    web_auth.base64url_decode("Zg") == Ok(b"f") &&
    web_auth.base64url_decode("") == Ok(b"") &&
    web_auth.ct_eq(b"equal", b"equal") &&
    !web_auth.ct_eq(b"abc", b"xbc") && !web_auth.ct_eq(b"abc", b"abx") &&
    !web_auth.ct_eq(b"a", b"a\0")
}
"#,
    );
}

#[test]
fn signed_sessions_and_guards() {
    check_examples(
        r#"module sessions
import web_auth

function rejected(secret: Bytes, token: Text, now: I64) -> Bool {
  return match web_auth.verify_session(secret, token, now) { Ok(_) => false Err(_) => true }
}

function signed(payload: Bytes) -> Text {
  return web_auth.base64url_encode(payload) + "." + web_auth.base64url_encode(web_auth.hmac_sha256(b"key", payload))
}

function session_cases() -> Bool
example session_cases()
{
  const session = web_auth.AuthSession { user_id: "a.é\"z", tenant_id: "one", role: "reader", expires_at_ms: 100 }
  const token = web_auth.sign_session(b"key", session)
  const fields = text_split(token, ".")
  const other = web_auth.sign_session(b"key", web_auth.AuthSession { user_id: "", tenant_id: "two", role: "admin", expires_at_ms: 300 })
  const other_fields = text_split(other, ".")
  for bad in ["", token + ".", fields[0], fields[0] + "." + other_fields[1], other_fields[0] + "." + fields[1], signed(b"{}"), signed(b"[]"), signed(b"[1,2,3,4]"), signed(bytes_of_list([255]))] {
    if !rejected(b"key", bad, 0) { return false }
  }
  const scope = web_auth.TenantScope { tenant_id: "one", actor_id: session.user_id, role: "reader" }
  return web_auth.verify_session(b"key", token, 99) == Ok(session) &&
    rejected(b"key", token, 100) && rejected(b"key", token, 101) && rejected(b"other", token, 99) &&
    web_auth.scope_for(session, "two") == Err("tenant mismatch") && web_auth.scope_for(session, "one") == Ok(scope) &&
    web_auth.require_role(scope, "reader") == Ok(scope) && web_auth.require_role(scope, "admin") == Err("role mismatch")
}

law tenant_ids_must_match(session: web_auth.AuthSession, requested: Text)
requires session.tenant_id != requested
{
  return match web_auth.scope_for(session, requested) { Err(_) => true Ok(_) => false }
}

function guards() -> Bool
example guards()
{
  return web_auth.bearer_token("bEaReR   abc.def") == Some("abc.def") &&
    web_auth.bearer_token("Bearer a b") == None && web_auth.bearer_token("Bearer ") == None &&
    web_auth.bearer_token("Basic abc") == None && web_auth.bearer_token("Bearer x\r\n") == None &&
    web_auth.bounded_limit(-1, 20) == 0 && web_auth.bounded_limit(10, -1) == 0 &&
    web_auth.debit_balance(9223372036854775807, 9223372036854775807) == Ok(0) &&
    web_auth.debit_balance(0, -9223372036854775808) == Err("invalid debit")
}
"#,
    );
}

#[test]
fn html_text_attributes_documents_and_void_elements() {
    check_examples(
        r#"module html_cases
import web_html

function html() -> Bool
example html()
{
  const attack = "<script>alert(\"x\")</script>&'"
  const escaped = "&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt;&amp;&#39;"
  const element = web_html.div([web_html.attr("title", attack)], [web_html.t(attack)])
  if web_html.render(element) != "<div title=\"" + escaped + "\">" + escaped + "</div>" { return false }
  for name in ["meta", "input", "br", "hr", "img", "link"] {
    if web_html.render(web_html.el(name, [], [web_html.t("unused")])) != "<" + name + ">" { return false }
  }
  const attrs = [web_html.attr("onclick", "bad()"), web_html.attr("href", "jAvA\tscript:bad()"), web_html.attr("data-x onclick", "bad()")]
  if web_html.render(web_html.a(attrs, [])) != "<a></a>" { return false }
  if web_html.render(web_html.el("script", [], [web_html.t(attack)])) != escaped { return false }
  if web_html.render(web_html.script_module("//other.test/x")) != "" { return false }
  const extra = [web_html.script_module("/app.js")]
  const body = [web_html.frag([web_html.t("&"), web_html.raw("<hr>")])]
  return web_html.doc(attack, extra, body) == "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>" + escaped + "</title><script type=\"module\" src=\"/app.js\"></script></head><body>&amp;<hr></body></html>"
}
"#,
    );
}

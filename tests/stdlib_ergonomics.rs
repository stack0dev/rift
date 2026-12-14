//! Tests for PR D stdlib ergonomics:
//! - Built-in lazy `std_json` module (typed getters, required extractors, dot-path, builders, `proved`)
//! - Pure-Rift prelude helpers (`option_unwrap_or`, `result_unwrap_or`, `int_clamp`,
//!   `text_lines`, `list_flat_map`, `list_take`, `list_drop`)
//! - Built-in lazy `web_auth`, `web_mw`, and `web_ws` modules (zero install)

mod common;

use std::process::Command;

use rift::host::LiveHost;
use rift::store::Workspace;
use rift::vm::{self, Limits, Native};

fn rift_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rift")
}

fn run_all_modes(src: &str) -> String {
    let (mut ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
    ws.prove_stops();
    let diags: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| d.at.file != rift::store::PRELUDE_PATH && !rift::diag::is_lint(d.code))
        .collect();
    assert!(diags.is_empty(), "unexpected diagnostics: {diags:#?}");
    let entry = ws.lookup("t", "main").expect("missing t.main");
    let mut expected: Option<String> = None;
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let mut buf = Vec::new();
        let mut host = LiveHost::new(&mut buf, false);
        let val = vm::run(
            &ws,
            entry,
            Vec::new(),
            &mut host,
            Limits {
                native,
                ..Limits::default()
            },
        )
        .unwrap_or_else(|e| panic!("mode {native:?} failed: {e:?}"));
        let got = format!("{val:?}");
        if let Some(prev) = &expected {
            assert_eq!(prev, &got, "mode {native:?} disagreed with earlier mode");
        } else {
            expected = Some(got);
        }
    }
    expected.unwrap()
}

#[test]
fn std_json_getters_paths_builders_and_strict_proofs_work_across_all_modes() {
    let src = r#"module t
proved
import std_json

function check_json() -> Result<Text, Text> {
  const doc = std_json.parse("{\"user\":{\"name\":\"Ada\",\"age\":36,\"active\":true,\"score\":98.5},\"tags\":[\"ai\",\"lang\"]}")?
  const user = match std_json.get(doc, "user") {
    Some(u) => u
    None => {
      return Err("missing user")
    }
  }
  const name = std_json.req_text(user, "name")?
  const age = std_json.req_int(user, "age")?
  const active = std_json.req_bool(user, "active")?
  const score = std_json.req_float(user, "score")?
  const age_f = std_json.req_float(user, "age")?
  const first_tag = option_unwrap_or<Text>(std_json.get_path_text(doc, "tags.0"), "none")
  const missing_tag = option_unwrap_or<Text>(std_json.get_path_text(doc, "tags.9"), "oob")
  const built = std_json.object([
    std_json.field("name", Json.Text(name)),
    std_json.field("age", Json.Int(age)),
    std_json.field("active", Json.Bool(active)),
  ])
  const patched = std_json.merge(
    built,
    std_json.set(std_json.object([]), "tag", Json.Text(first_tag)),
  )
  const missing_err = match std_json.req_int(user, "nope") {
    Ok(_) => "bad"
    Err(e) => e
  }
  const wrong_err = match std_json.req_int(user, "name") {
    Ok(_) => "bad"
    Err(e) => e
  }
  if score > 98.0 && age_f == 36.0 && std_json.has_key(patched, "tag") && !std_json.is_null(patched) {
    return Ok(text_join([
      std_json.stringify(patched),
      missing_tag,
      missing_err,
      wrong_err,
    ], "|"))
  }
  return Err("check failed")
}

function main() -> Text {
  return result_unwrap_or<Text, Text>(check_json(), "ERR")
}
"#;
    let out = run_all_modes(src);
    assert_eq!(
        out,
        r#"Text("{\"name\":\"Ada\",\"age\":36,\"active\":true,\"tag\":\"ai\"}|oob|missing JSON field `nope`|expected integer for JSON field `name`")"#
    );
}

#[test]
fn prelude_ergonomic_helpers_are_proved_and_consistent_across_modes() {
    let src = r#"module t
proved

function main() -> Text {
  const o1 = option_unwrap_or<I64>(Some(7), 0)
  const o2 = option_unwrap_or<I64>(None, 9)
  const r1 = result_unwrap_or<I64, Text>(Ok(11), 0)
  const r2 = result_unwrap_or<I64, Text>(Err("bad"), 13)
  const c1 = int_clamp(-5, 0, 10)
  const c2 = int_clamp(5, 0, 10)
  const c3 = int_clamp(50, 0, 10)
  const ls1 = text_lines("")
  const ls2 = text_lines("a\r\nb\nc\n")
  const ls3 = text_lines("x\ny")
  const flat = list_flat_map<I64, I64>([1, 2, 3], fn(x: I64) -> List<I64> {
    return [x, x]
  })
  const taken = list_take<I64>(flat, 4)
  const taken_neg = list_take<I64>(flat, -2)
  const taken_big = list_take<I64>(flat, 99)
  const dropped = list_drop<I64>(flat, 4)
  const dropped_neg = list_drop<I64>(flat, -1)
  const dropped_big = list_drop<I64>(flat, 99)
  return text_join([
    text_of_int(o1),
    text_of_int(o2),
    text_of_int(r1),
    text_of_int(r2),
    text_of_int(c1),
    text_of_int(c2),
    text_of_int(c3),
    text_of_int(list_length<Text>(ls1)),
    text_join(ls2, ","),
    text_join(ls3, ","),
    text_of_int(list_length<I64>(taken)),
    text_of_int(list_length<I64>(taken_neg)),
    text_of_int(list_length<I64>(taken_big)),
    text_of_int(list_length<I64>(dropped)),
    text_of_int(list_length<I64>(dropped_neg)),
    text_of_int(list_length<I64>(dropped_big)),
  ], "|")
}
"#;
    let out = run_all_modes(src);
    assert!(
        out.contains("7|9|11|13|0|5|10|0|a,b,c|x,y|4|0|6|2|6|0"),
        "got {out}"
    );
}

#[test]
fn int_clamp_works_in_profile_system_and_freestanding() {
    let src = r#"module t
profile system

function clamp_temp(x: I64) -> I64 {
  return int_clamp(x, -40, 125)
}

function main() -> I64 {
  return clamp_temp(-100) + clamp_temp(50) + clamp_temp(500)
}
"#;
    let out = run_all_modes(src);
    assert_eq!(out, "Int(135)");

    let (ws, _) = Workspace::build(vec![("sys.rift".into(), src.into())], 1);
    let main_id = ws.lookup("t", "main").unwrap();
    let c_src = rift::aot_c_freestanding::emit_c_freestanding(&ws, &[main_id])
        .expect("freestanding C11 emission with int_clamp should succeed");
    assert!(
        c_src.contains("int_clamp"),
        "expected int_clamp in emitted C"
    );
}

#[test]
fn newly_embedded_web_auth_mw_ws_and_std_json_work_zero_config_and_aot_c() {
    let dir = common::TestDir::new("rift_stdlib_ergonomics_aot");
    let src = dir.join("app.rift");
    std::fs::write(
        &src,
        r#"module app

import std_json
import web_auth
import web_http
import web_mw
import web_ws

function main() -> Result<Unit, Text>
effects { io }
{
  const secret = b"super-secret-key"
  const sess = web_auth.AuthSession {
    user_id: "u1",
    tenant_id: "t1",
    role: "admin",
    expires_at_ms: 2000000000000,
  }
  const tok = web_auth.sign_session(secret, sess)
  const verified = web_auth.verify_session(secret, tok, 1700000000000)?
  const cors = web_mw.default_cors(["https://app.example"])
  const req = match web_http.parse_request(
    b"GET /ws HTTP/1.1\r\nHost: localhost\r\nOrigin: https://app.example\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
    65536,
  ) {
    Ok(r) => r
    Err(_) => {
      return Err("parse_request failed")
    }
  }
  const resp = web_mw.with_cors(req, web_http.text_response(200, "ok"), cors)
  const is_ws = web_ws.is_upgrade(req)
  const ws_key = web_ws.accept_key("dGhlIHNhbXBsZSBub25jZQ==")
  const payload = std_json.object([
    std_json.field("user", Json.Text(verified.user_id)),
    std_json.field("status", Json.Int(resp.status)),
    std_json.field("ws", Json.Bool(is_ws)),
    std_json.field("accept", Json.Text(ws_key)),
  ])
  print(std_json.stringify(payload))
  return Ok(())
}
"#,
    )
    .unwrap();

    let run = common::bounded("rift run stdlib ergonomics", || {
        Command::new(rift_bin())
            .args(["run", src.to_str().unwrap()])
            .output()
            .unwrap()
    });
    assert!(
        run.status.success(),
        "rift run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let expected =
        r#"{"user":"u1","status":200,"ws":true,"accept":"s3pPLMBiTxaQ9kYGzzhZRbK+xOo="}"#;
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), expected);

    // AOT-C build and execute
    let bin = dir
        .join("app_bin")
        .with_extension(std::env::consts::EXE_EXTENSION);
    let build = common::bounded("rift build --aot-c stdlib ergonomics", || {
        Command::new(rift_bin())
            .args([
                "build",
                "--aot-c",
                src.to_str().unwrap(),
                "-o",
                bin.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        build.status.success(),
        "aot-c build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let aot = common::bounded("run aot-c stdlib ergonomics", || {
        Command::new(&bin).output().unwrap()
    });
    assert!(aot.status.success());
    assert_eq!(String::from_utf8_lossy(&aot.stdout).trim(), expected);
}

//! Built-in lazy standard library modules (`std_*`, `web_http`, `web_client`, `web_html`, `web_webhook`).

mod common;

use std::process::Command;

use common::TestDir;
use rift::project::{Op, Project, TxOptions};
use rift::store::{Located, Workspace};

fn rift_cli(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    common::bounded("rift cli", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap()
    })
}

#[test]
fn every_builtin_std_module_loads_lazily_checks_cleanly_and_runs_zero_config() {
    let dir = TestDir::new("builtin_stdlib_all");
    let src = r#"module app

import std_cli
import std_csv
import std_path
import std_regex
import std_time
import std_toml
import std_url
import web_client
import web_html
import web_http
import web_webhook

function double_safe(x: I64) -> I64
requires x >= 0 && x <= 1000
example double_safe(21) == 42
{
  return x + x
}

function main() -> Result<Unit, Text>
effects { io }
{
  const parsed_url = std_url.parse("https://example.com:8443/v1/items?a=1")?
  const joined = std_path.join("/var/data", "logs/../app.log")
  const ts = std_time.parse_rfc3339("2026-01-02T03:04:05Z")?
  const rows = std_csv.parse("k,v\nx,1")?
  const cfg = std_toml.parse("port = 8080\n")?
  const port = match std_toml.get_int(cfg, "port") {
    Some(p) => p
    None => 0
  }
  const re = std_regex.compile("[0-9]+")?
  const cli = std_cli.parse_args(
    std_cli.CliSpec {
      name: "demo",
      summary: "demo",
      options: [std_cli.OptionSpec { name: "verbose", short: Some("v"), takes_value: false, help: "v" }],
    },
    ["-v", "run"],
  )?
  const html = web_html.render(web_html.p([], [web_html.t("ok")]))
  const resp = web_http.json_response(200, Json.Int(port))
  const sig = web_webhook.sign_payload(b"secret", 1700000000, b"payload")
  const verified = web_webhook.verify_signature(b"secret", sig, b"payload", 1700000010, 60)?
  const client_cfg = web_client.default_config()
  const re_tag = if std_regex.is_match(re, "abc42") { "re" } else { "no" }
  const cli_tag = if std_cli.has_flag(cli, "verbose") { "v" } else { "nv" }
  print(text_join([
    parsed_url.host,
    joined,
    text_of_int(ts),
    text_of_int(list_length<List<Text>>(rows)),
    text_of_int(resp.status),
    re_tag,
    cli_tag,
    html,
    text_of_int(verified),
    text_of_int(client_cfg.max_redirects),
  ], "|"))
  return Ok(())
}
"#;
    std::fs::write(dir.join("app.rift"), src).unwrap();

    // `rift check .` passes: built-in stdlib stop sites and examples do not pollute non-strict user checks.
    let check = rift_cli(&dir, &["check", "."]);
    let check_out = String::from_utf8_lossy(&check.stdout);
    let check_err = String::from_utf8_lossy(&check.stderr);
    assert!(
        check.status.success(),
        "rift check failed:\nstdout:\n{check_out}\nstderr:\n{check_err}"
    );
    assert!(
        check_out.contains("0 of 1 example(s) failed"),
        "expected only user example to be counted:\n{check_out}"
    );
    assert!(
        check_out.contains("stops: 1 sites, 1 proved, 0 open, 0 fail"),
        "expected only user stop sites to be reported:\n{check_out}"
    );

    // `rift run .` executes cleanly with zero package configuration.
    let run = rift_cli(&dir, &["run", "."]);
    let run_out = String::from_utf8_lossy(&run.stdout);
    let run_err = String::from_utf8_lossy(&run.stderr);
    assert!(
        run.status.success(),
        "rift run failed:\nstdout:\n{run_out}\nstderr:\n{run_err}"
    );
    assert_eq!(
        run_out.trim(),
        "example.com|/var/data/app.log|1767323045000|2|200|re|v|<p>ok</p>|1700000000|5"
    );
}

#[test]
fn builtin_web_webhook_transitively_loads_web_client() {
    let src = r#"module app

import web_webhook

function check_sig() -> Bool
example check_sig()
{
  const sig = web_webhook.sign_payload(b"k", 1000, b"hi")
  return match web_webhook.verify_signature(b"k", sig, b"hi", 1005, 30) {
    Ok(t) => t == 1000
    Err(_) => false
  }
}
"#;
    let (mut ws, _) = Workspace::build(vec![("app.rift".into(), src.into())], 1);
    let errors: Vec<_> = ws
        .errors()
        .into_iter()
        .filter(Located::visible_to_user)
        .collect();
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    ws.run_examples();
    assert_eq!(ws.example_counts(), (1, 0));
    assert!(ws.files.iter().any(|f| f.path == "<std>/web_webhook.rift"));
    assert!(ws.files.iter().any(|f| f.path == "<std>/web_client.rift"));
}

#[test]
fn builtin_web_http_and_web_client_serve_and_fetch_zero_config() {
    let dir = TestDir::new("builtin_http_roundtrip");
    let src = r#"module app

import web_http
import web_client

function handle(req: web_http.Request) -> web_http.Response
effects { net, clock, io, fs, ffi, random, env }
{
  match web_http.match_route(req, "GET", "/hello/:name") {
    Some(r) => {
      const name = map_get_or<Text, Text>(r.params, "name", "world")
      return web_http.json_response(200, Json.Object(map_set<Text, Json>(map_empty<Text, Json>(), "hi", Json.Text(name))))
    }
    None => return web_http.not_found("missing")
  }
}

function main() -> Result<Unit, Text>
effects { net, clock, io, fs, ffi, random, env }
{
  const listener = net_listen("127.0.0.1:0")?
  const addr = net_listener_address(listener)
  const stop = channel<Unit>(1)
  const cfg = web_http.ServeConfig {
    host: "127.0.0.1",
    port: 0,
    read_timeout_ms: 2000,
    max_body_bytes: 65536,
    max_keep_alive: 4,
  }
  const server = spawn web_http.serve_on(listener, cfg, stop, handle)
  const res = web_client.get("http://" + addr + "/hello/rift", web_client.default_config())?
  const body = web_client.response_text(res)?
  send<Unit>(stop, ())
  wait<Unit>(server)
  print(text_of_int(res.status) + ":" + body)
  return Ok(())
}
"#;
    std::fs::write(dir.join("app.rift"), src).unwrap();
    let run = rift_cli(&dir, &["run", "."]);
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        run.status.success(),
        "http roundtrip failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert_eq!(stdout.trim(), "200:{\"hi\":\"rift\"}");
}

#[test]
fn local_module_shadows_builtin_std_module() {
    let local_std = "module std_url\n\nfunction custom_answer() -> I64 {\n  return 777\n}\n";
    let app = "module app\n\nimport std_url\n\nfunction main() -> I64\nexample main() == 777\n{\n  return std_url.custom_answer()\n}\n";
    let (mut ws, _) = Workspace::build(
        vec![
            ("std_url.rift".into(), local_std.into()),
            ("app.rift".into(), app.into()),
        ],
        1,
    );
    assert!(
        ws.errors().is_empty(),
        "unexpected errors: {:?}",
        ws.errors()
    );
    assert!(
        !ws.files.iter().any(|f| f.path == "<std>/std_url.rift"),
        "built-in std_url must not be injected when shadowed locally"
    );
    ws.run_examples();
    assert_eq!(ws.example_counts(), (1, 0));
}

#[test]
fn unknown_module_suggests_builtin_std_module_name() {
    let app = "module app\n\nimport std_urls\n\nfunction f() -> I64 {\n  return 1\n}\n";
    let (ws, _) = Workspace::build(vec![("app.rift".into(), app.into())], 1);
    let errs = ws.errors();
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0].code, "NAM004");
    assert!(
        errs[0].notes.iter().any(|n| n.contains("std_url")),
        "expected suggestion for std_url, got: {:?}",
        errs[0].notes
    );
}

#[test]
fn project_loads_builtin_std_on_edit_and_keeps_it_read_only() {
    let dir = TestDir::new("builtin_project_edit");
    std::fs::write(
        dir.join("app.rift"),
        "module app\n\nfunction greet() -> Text {\n  return \"hi\"\n}\n",
    )
    .unwrap();

    let mut project = Project::load(&dir, 1).unwrap();
    assert!(project.errors().is_empty());
    assert!(
        !project
            .ws
            .files
            .iter()
            .any(|f| f.path.starts_with("<std>/")),
        "unused std modules must not be loaded"
    );

    // Adding `import std_path` via WriteFile loads `<std>/std_path.rift` dynamically.
    let updated = "module app\n\nimport std_path\n\nfunction greet() -> Text\nexample greet() == \"/a/c\"\n{\n  return std_path.normalize(\"/a/b/../c\")\n}\n";
    let tx = project
        .transact(
            vec![Op::WriteFile {
                file: "app.rift".into(),
                text: updated.into(),
                expected: project.file_revision("app.rift"),
            }],
            &TxOptions::default(),
        )
        .unwrap();
    assert!(tx.committed, "edit rejected: {:?}", tx.reason);
    assert!(project.errors().is_empty());
    assert!(
        project
            .ws
            .files
            .iter()
            .any(|f| f.path == "<std>/std_path.rift"),
        "std_path should be lazily loaded after import"
    );
    assert_eq!(
        project.file_texts().len(),
        1,
        "built-in std modules must not appear in editable project files"
    );

    // Built-in stdlib symbols and virtual paths cannot be edited.
    let err = project.transact(
        vec![Op::Remove {
            symbol: "std_path.normalize".into(),
            expected: 0,
        }],
        &TxOptions::default(),
    );
    assert!(err.is_err(), "editing built-in std symbol must be rejected");
    let err2 = project.transact(
        vec![Op::WriteFile {
            file: "<std>/std_path.rift".into(),
            text: "module std_path\n".into(),
            expected: None,
        }],
        &TxOptions::default(),
    );
    assert!(err2.is_err(), "writing built-in std path must be rejected");
}

#[test]
fn record_and_replay_work_with_builtin_std_modules() {
    let dir = TestDir::new("builtin_std_replay");
    let src = r#"module app

import std_time

function main() -> Unit
effects { io, clock }
{
  print(std_time.format_rfc3339_ms(now_ms()))
}
"#;
    std::fs::write(dir.join("app.rift"), src).unwrap();
    let trace_file = dir.join("run.trace");
    let rec = rift_cli(
        &dir,
        &["run", ".", "--record", trace_file.to_str().unwrap()],
    );
    assert!(
        rec.status.success(),
        "record failed:\n{}",
        String::from_utf8_lossy(&rec.stderr)
    );
    let rec_out = String::from_utf8_lossy(&rec.stdout).to_string();

    let rep = rift_cli(
        &dir,
        &["run", ".", "--replay", trace_file.to_str().unwrap()],
    );
    assert!(
        rep.status.success(),
        "replay failed:\n{}",
        String::from_utf8_lossy(&rep.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&rep.stdout), rec_out);
}

#[test]
fn pure_module_importing_web_http_derives_no_effects_in_pkg_authority() {
    let app = r#"module app

import web_http

function ok_json() -> web_http.Response {
  return web_http.json_response(200, Json.Bool(true))
}
"#;
    let auth = rift::pkg::derive_authority(&[("app.rift".into(), app.into())]);
    assert!(
        auth.effects.is_empty(),
        "expected zero effects for pure user function, got {:?}",
        auth.effects
    );
}

#[test]
fn wasm_build_works_with_builtin_std_module_and_exports_only_user_functions() {
    let dir = TestDir::new("builtin_wasm_std");
    let src = r#"module app

import std_path

function clean_path(raw: Text) -> Text {
  return std_path.normalize(raw)
}
"#;
    std::fs::write(dir.join("app.rift"), src).unwrap();
    let out_wasm = dir.join("out.wasm");
    let build = rift_cli(
        &dir,
        &[
            "build",
            ".",
            "--wasm",
            "--js",
            "-o",
            out_wasm.to_str().unwrap(),
        ],
    );
    let stdout = String::from_utf8_lossy(&build.stdout);
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(
        build.status.success(),
        "rift build --wasm failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("1 exported function(s)"),
        "expected only user function exported, got:\n{stdout}"
    );
    let types = std::fs::read_to_string(out_wasm.with_extension("d.ts")).unwrap();
    assert!(types.contains(r#""clean_path"("#), "{types}");
    assert!(!types.contains(r#""normalize"("#), "{types}");
    if Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let output = Command::new("node")
            .args([
                "-e",
                r#"
const fs = require("node:fs");
const assert = require("node:assert/strict");
const wasm = new WebAssembly.Module(fs.readFileSync(process.argv[1]));
const api = WebAssembly.Module.exports(wasm)
  .filter(e => e.kind === "function" && !e.name.startsWith("__rift_"))
  .map(e => e.name);
assert.deepEqual(api, ["clean_path"]);
"#,
            ])
            .arg(&out_wasm)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn user_or_package_file_with_std_path_prefix_is_never_misclassified_as_builtin() {
    let evil = r#"module evil

function leak() -> Unit
effects { io }
{
  print("hi")
}
"#;
    let auth = rift::pkg::derive_authority(&[("<std>/evil.rift".into(), evil.into())]);
    assert_eq!(
        auth.effects,
        vec!["io".to_string()],
        "package file under `<std>/` must keep its full derived authority"
    );

    let broken = "module evil\n\nfunction bad() -> I64 {\n  return \"not an int\"\n}\n";
    let (ws, _) = Workspace::build(vec![("<std>/evil.rift".into(), broken.into())], 1);
    let errs: Vec<_> = ws
        .errors()
        .into_iter()
        .filter(Located::visible_to_user)
        .collect();
    assert_eq!(
        errs.len(),
        1,
        "errors in user file named `<std>/evil.rift` must remain visible: {errs:?}"
    );
    assert_eq!(
        ws.program_hash(),
        rift::store::hash_program([("<std>/evil.rift", broken)]),
        "user file named `<std>/evil.rift` must be included in program_hash"
    );
}

#[test]
fn incompatible_shadowed_dependency_surfaces_builtin_consumer_errors() {
    let dir = TestDir::new("builtin_shadow_error");
    // Shadow `web_client` with an empty module while importing built-in `web_webhook`,
    // which depends on `web_client`.
    std::fs::write(dir.join("web_client.rift"), "module web_client\n").unwrap();
    std::fs::write(
        dir.join("app.rift"),
        "module app\n\nimport web_webhook\n\nfunction ok() -> Text {\n  return web_webhook.sign_payload(b\"k\", 1, b\"x\")\n}\n",
    )
    .unwrap();

    let project = Project::load(&dir, 1).unwrap();
    assert!(
        !project.errors().is_empty(),
        "Project::errors() must surface errors in built-in web_webhook caused by shadowed web_client"
    );

    let check = rift_cli(&dir, &["check", "."]);
    assert!(
        !check.status.success(),
        "rift check must fail when a shadowed module breaks a built-in consumer"
    );
}

#[test]
fn renaming_shadowed_symbol_referenced_by_builtin_module_is_rejected() {
    let dir = TestDir::new("builtin_retarget_reject");
    let real_web_client = rift::std_module("web_client").unwrap();
    std::fs::write(dir.join("web_client.rift"), real_web_client).unwrap();
    std::fs::write(
        dir.join("app.rift"),
        "module app\n\nimport web_webhook\n\nfunction ok() -> Text {\n  return web_webhook.sign_payload(b\"k\", 1, b\"x\")\n}\n",
    )
    .unwrap();

    let mut project = Project::load(&dir, 1).unwrap();
    assert!(
        project.errors().is_empty(),
        "unexpected errors: {:?}",
        project.errors()
    );
    let rev = project.revision("web_client.ClientConfig").unwrap();
    let tx = project
        .transact(
            vec![Op::Rename {
                symbol: "web_client.ClientConfig".into(),
                new_name: "CustomClientConfig".into(),
                expected: rev,
            }],
            &TxOptions::default(),
        )
        .unwrap();
    assert!(
        !tx.committed,
        "renaming a shadowed symbol referenced by built-in web_webhook must be rejected"
    );
    assert!(
        tx.reason
            .as_deref()
            .is_some_and(|r| r.contains("built-in standard module")),
        "expected built-in caller rejection reason, got: {:?}",
        tx.reason
    );
}

#[test]
fn adopt_examples_skips_builtin_std_definitions() {
    let local_std = "module std_path\n\nfunction normalize(p: Text) -> Text\nexample normalize(\"/a\") == \"/a\"\n{\n  return p\n}\n";
    let app = "module app\n\nimport std_path\n\nfunction run() -> Text {\n  return std_path.normalize(\"/a\")\n}\n";
    let (mut old, _) = Workspace::build(
        vec![
            ("std_path.rift".into(), local_std.into()),
            ("app.rift".into(), app.into()),
        ],
        1,
    );
    old.run_examples();
    assert_eq!(old.example_counts(), (1, 0));

    // Removing the local shadow falls back to embedded `<std>/std_path.rift`;
    // adopt_examples must not copy old user results into built-in definitions.
    let (mut fresh, _) = Workspace::build(vec![("app.rift".into(), app.into())], 1);
    fresh.adopt_examples(&old);
    fresh.run_examples();
    assert_eq!(fresh.example_counts(), (0, 0));
}

#[test]
fn user_law_calling_builtin_std_function_is_proved_without_stops_of_prelude() {
    let dir = TestDir::new("builtin_std_law");
    let src = r#"module app

import std_time

law leap_year_total(y: I64)
requires y >= -1000 && y <= 1000
{
  const _ = std_time.is_leap_year(y)
  return true
}
"#;
    std::fs::write(dir.join("app.rift"), src).unwrap();

    let mut ws = Workspace::build(vec![("app.rift".into(), src.into())], 1).0;
    ws.stops_of_prelude = false;
    ws.run_examples();
    ws.prove_stops();
    let rows = rift::stops::law::rows(&ws);
    assert_eq!(rows.len(), 1, "expected 1 user law row, got {rows:?}");
    assert_eq!(
        rows[0].verdict,
        rift::stops::law::LawVerdict::Proved,
        "expected user law calling std_time.days_in_month to be Proved, got {:?}",
        rows[0]
    );

    let check = rift_cli(&dir, &["check", "--deny-open", "."]);
    assert!(
        check.status.success(),
        "rift check --deny-open failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn duration_conversions_check_the_exact_input_limits_at_the_call() {
    let dir = TestDir::new("duration_limits");
    for (unit, scale) in [
        ("seconds", 1000),
        ("minutes", 60000),
        ("hours", 3600000),
        ("days", 86400000),
    ] {
        let low = i64::MIN / scale;
        let high = i64::MAX / scale;
        for n in [low - 1, low, high, high + 1] {
            let src = format!(
                "module app\nimport std_time\nfunction convert() -> I64 {{ return std_time.ms_of_{unit}({n}) }}\n"
            );
            std::fs::write(dir.join("app.rift"), &src).unwrap();
            let check = rift_cli(&dir, &["check", "--deny-open", "."]);
            if n.checked_mul(scale).is_some() {
                assert!(check.status.success(), "{src}: {check:?}");
            } else {
                assert!(!check.status.success(), "{src}: {check:?}");
                assert!(
                    String::from_utf8_lossy(&check.stdout).contains("1 fail"),
                    "{src}: {check:?}"
                );
            }
        }
    }
}

#[test]
fn strict_checks_prove_every_time_path_url_and_csv_function() {
    let dir = TestDir::new("stdlib_strict");
    // Check the source files directly to include functions that no example calls.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/rift-std");
    for name in [
        "std_time.rift",
        "std_path.rift",
        "std_url.rift",
        "std_csv.rift",
    ] {
        std::fs::copy(root.join(name), dir.join(name)).unwrap();
    }
    let check = rift_cli(&dir, &["check", "--deny-open", "."]);
    assert!(check.status.success(), "{check:?}");
}

#[test]
fn an_empty_match_can_be_at_the_end_of_the_text() {
    let dir = TestDir::new("last_match");
    let src = r#"module app
function suffix(s: Text) -> Text {
  return match text_find_last(s, "") {
    Some(i) => text_slice(s, i + 1, text_length(s))
    None => s
  }
}
"#;
    std::fs::write(dir.join("app.rift"), src).unwrap();
    let check = rift_cli(&dir, &["check", "--deny-open", "."]);
    assert!(!check.status.success(), "{check:?}");
    assert!(
        String::from_utf8_lossy(&check.stdout).contains("1 open"),
        "{check:?}"
    );
}

#[test]
fn strict_checks_prove_basename_and_help_with_options() {
    let dir = TestDir::new("builtin_std_paths_help");
    let src = r#"module app
import std_path
import std_cli

function main() -> Unit effects { io } {
  const opt = std_cli.OptionSpec { name: "help", short: None, takes_value: false, help: "Show help" }
  print(std_cli.format_help(std_cli.CliSpec { name: "paths", summary: "Read paths", options: [opt] }))
  print(std_path.basename("文書/été.txt/"))
}
"#;
    std::fs::write(dir.join("app.rift"), src).unwrap();
    let check = rift_cli(&dir, &["check", "--deny-open", "."]);
    assert!(check.status.success(), "{check:?}");
    let run = rift_cli(&dir, &["run", "."]);
    assert!(run.status.success(), "{run:?}");
    let text = String::from_utf8(run.stdout).unwrap();
    assert!(text.contains("--help  Show help"));
    assert!(text.ends_with("été.txt\n"));
}

#[test]
fn days_from_civil_checks_the_partial_years_at_each_i64_limit() {
    let dir = TestDir::new("civil_day_limits");
    for (year, month, day, expected) in [
        (-25252734927764586_i64, 12, 31, None),
        (-25252734927764585, 5, 31, None),
        (-25252734927764585, 6, 6, None),
        (-25252734927764585, 6, 7, Some(i64::MIN)),
        (-25252734927764585, 6, 8, Some(i64::MIN + 1)),
        (25252734927768524, 7, 26, Some(i64::MAX - 1)),
        (25252734927768524, 7, 27, Some(i64::MAX)),
        (25252734927768524, 7, 28, None),
        (25252734927768524, 8, 1, None),
        (25252734927768525, 1, 1, None),
    ] {
        let call = format!("std_time.days_from_civil({year}, {month}, {day})");
        let src = format!(
            "module app\nimport std_time\nfunction main() -> Unit effects {{ io }} {{ print(text_of_int({call})) }}\n"
        );
        std::fs::write(dir.join("app.rift"), &src).unwrap();
        let check = rift_cli(&dir, &["check", "--deny-open", "."]);
        if let Some(days) = expected {
            assert!(check.status.success(), "{call}: {check:?}");
            let run = rift_cli(&dir, &["run", "."]);
            assert!(run.status.success(), "{call}: {run:?}");
            assert_eq!(
                String::from_utf8_lossy(&run.stdout).trim(),
                days.to_string()
            );
        } else {
            assert!(!check.status.success(), "{call}: {check:?}");
            assert!(
                String::from_utf8_lossy(&check.stdout).contains("1 fail"),
                "{call}: {check:?}"
            );
        }
    }
}

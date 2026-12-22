//! Tests for open-model fluency auto-repairs (`TYP003` generic type-arg inference,
//! `let`/`let mut` syntax repairs), `worker`/`ui` starter templates, `rift verify`,
//! and the `rift_verify` MCP tool.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use rift::json::{self, Json};
use rift::project::Project;
use rift::tools;

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("rift-verify-test-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn rift_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rift")
}

fn run_rift(what: &str, cmd: &mut Command) -> Output {
    common::bounded(what, || cmd.output().unwrap())
}

#[test]
fn generic_call_omitting_type_args_infers_natively_and_passes_verify() {
    let dir = TempDir::new("generic-infer");
    let src = "\
module app

function demo(xs: List<I64>, m: Map<Text, I64>) -> I64 {
  const ys = list_push(xs, 42)
  const n = list_length(ys)
  const found = map_get(m, \"k\")
  const fresh: Map<Text, I64> = map_empty()
  const mapped = list_map(ys, fn(x: I64) -> Text { return text_of_int(x) })
  const count = list_length(mapped)
  const v = match found { Some(x) => x None => 0 }
  return n + count + v + map_size(fresh)
}
";
    std::fs::write(dir.path().join("app.rift"), src).unwrap();

    // Generic calls omitting `<...>` now infer cleanly and pass `rift verify --json` directly.
    let out = run_rift(
        "verify inferred generic calls",
        Command::new(rift_bin())
            .args(["verify", "--json"])
            .arg(dir.path()),
    );
    assert!(
        out.status.success(),
        "verify failed on inferred generic calls: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Json = json::parse(&String::from_utf8(out.stdout).unwrap()).unwrap();
    assert_eq!(v.get("ok"), Some(&Json::Bool(true)));
}

#[test]
fn generic_inference_handles_shadowed_types_grouped_callees_and_ambiguous_calls() {
    let dir = TempDir::new("generic-edge");
    let src = "\
module app

type Token = record {
  id: I64
}

function identity<T>(x: T) -> T {
  return x
}

function demo<Token>(x: app.Token) -> app.Token {
  return identity(x)
}

function grouped() -> I64 {
  return (identity)(42)
}
";
    std::fs::write(dir.path().join("app.rift"), src).unwrap();
    let out = run_rift(
        "verify shadowed and grouped inferred generic calls",
        Command::new(rift_bin())
            .args(["verify", "--json"])
            .arg(dir.path()),
    );
    assert!(
        out.status.success(),
        "verify failed on shadowed/grouped generic calls: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let v: Json = json::parse(&String::from_utf8(out.stdout).unwrap()).unwrap();
    assert_eq!(v.get("ok"), Some(&Json::Bool(true)));

    // A genuinely ambiguous generic call with no arguments and no return context still reports TYP003.
    let ambig_src = "\
module app

function bad() -> Unit {
  const _ = map_empty()
}
";
    std::fs::write(dir.path().join("app.rift"), ambig_src).unwrap();
    let ambig = run_rift(
        "verify ambiguous generic call",
        Command::new(rift_bin())
            .args(["verify", "--json"])
            .arg(dir.path()),
    );
    assert!(!ambig.status.success());
    let stdout = String::from_utf8(ambig.stdout).unwrap();
    assert!(stdout.contains("TYP003"), "{stdout}");
}

#[test]
fn let_and_let_mut_syntax_errors_get_unambiguous_repairs() {
    let dir = TempDir::new("let-repair");
    let src = "\
module app

function sum_pair(a: I64, b: I64) -> I64 {
  let x = a
  let mut y: I64 = b
  y = y + x
  return y
}
";
    std::fs::write(dir.path().join("app.rift"), src).unwrap();

    let fix_out = run_rift(
        "rift fix let/let mut",
        Command::new(rift_bin())
            .args(["fix", "--json"])
            .arg(dir.path()),
    );
    assert!(
        fix_out.status.success(),
        "rift fix failed on let/let mut: stdout={} stderr={}",
        String::from_utf8_lossy(&fix_out.stdout),
        String::from_utf8_lossy(&fix_out.stderr)
    );
    let fixed = std::fs::read_to_string(dir.path().join("app.rift")).unwrap();
    assert!(fixed.contains("const x = a"), "{fixed}");
    assert!(fixed.contains("var y: I64 = b"), "{fixed}");

    let check = run_rift(
        "verify after let fix",
        Command::new(rift_bin())
            .args(["verify", "--json"])
            .arg(dir.path()),
    );
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stdout)
    );
}

#[test]
fn worker_and_ui_templates_scaffold_and_pass_strict_verify() {
    for tmpl in ["worker", "ui"] {
        let dir = TempDir::new(&format!("tmpl-{tmpl}"));
        let target = dir.path().join("proj");
        let new_out = run_rift(
            "rift new template",
            Command::new(rift_bin())
                .args(["new", "--template", tmpl, "--json"])
                .arg(&target),
        );
        assert!(
            new_out.status.success(),
            "rift new --template {tmpl} failed: {}",
            String::from_utf8_lossy(&new_out.stderr)
        );
        let verify_out = run_rift(
            "rift verify strict template",
            Command::new(rift_bin())
                .args(["verify", "--strict", "--json"])
                .arg(&target),
        );
        assert!(
            verify_out.status.success(),
            "rift verify --strict failed on template `{tmpl}`: {}",
            String::from_utf8_lossy(&verify_out.stdout)
        );
        let v: Json = json::parse(&String::from_utf8(verify_out.stdout).unwrap()).unwrap();
        assert_eq!(
            v.get("ok"),
            Some(&Json::Bool(true)),
            "template `{tmpl}`: {v}"
        );

        // Also run `main` to confirm runtime execution works cleanly.
        let run_out = run_rift(
            "rift run template",
            Command::new(rift_bin()).args(["run"]).arg(&target),
        );
        assert!(
            run_out.status.success(),
            "rift run failed on template `{tmpl}`: {}",
            String::from_utf8_lossy(&run_out.stderr)
        );
    }
}

#[test]
fn verify_checks_strict_stops_fmt_deps_readonly_multi_root_and_mcp_tool() {
    let dir = TempDir::new("verify-gates");
    let src = "module app\n\nfunction add_open(a: I64,b: I64) -> I64 {\n  return a + b\n}\n";
    std::fs::write(dir.path().join("app.rift"), src).unwrap();
    std::fs::write(
        dir.path().join("rift.json"),
        "{\"name\":\"demo\",\"version\":\"0.1.0\",\"dependencies\":{\"missing\":{\"path\":\"./nope\"}}}\n",
    )
    .unwrap();

    // CLI verify with --strict --check-fmt catches all three gates and stays read-only.
    let out = run_rift(
        "verify strict check-fmt",
        Command::new(rift_bin())
            .args(["verify", "--strict", "--check-fmt", "--json"])
            .arg(dir.path()),
    );
    assert!(!out.status.success());
    let v: Json = json::parse(&String::from_utf8(out.stdout).unwrap()).unwrap();
    assert_eq!(v.get("ok"), Some(&Json::Bool(false)));
    assert!(
        !dir.path().join("rift.lock").exists(),
        "verify must be read-only"
    );
    assert!(
        !dir.path().join(".rift").exists(),
        "verify must not create .rift"
    );

    let unformatted = v
        .get("fmt")
        .and_then(|f| f.get("unformatted"))
        .and_then(|u| match u {
            Json::Array(a) => Some(a.len()),
            _ => None,
        })
        .unwrap();
    assert_eq!(unformatted, 1);

    let dep_issues = v
        .get("deps")
        .and_then(|d| d.get("issues"))
        .and_then(|i| match i {
            Json::Array(a) => Some(a.len()),
            _ => None,
        })
        .unwrap();
    assert!(dep_issues >= 1, "expected missing lockfile issue: {v}");

    let policy_violations = match v.get("policy_violations") {
        Some(Json::Array(a)) => a.len(),
        other => panic!("expected policy_violations array, got {other:?}"),
    };
    assert!(
        policy_violations >= 1,
        "expected strict stop violation: {v}"
    );

    // Reject multi-root verify invocations so gates are never silently skipped.
    let other = TempDir::new("verify-other-root");
    std::fs::write(other.path().join("b.rift"), "module b\n").unwrap();
    let multi = run_rift(
        "verify multi root",
        Command::new(rift_bin())
            .args(["verify", "--json"])
            .arg(dir.path())
            .arg(other.path()),
    );
    assert!(!multi.status.success());
    assert!(
        String::from_utf8_lossy(&multi.stderr).contains("multiple project roots"),
        "expected multi-root error, got: {}",
        String::from_utf8_lossy(&multi.stderr)
    );

    // `behavior_failures` must treat `runnable: false` as a failure.
    let unrunnable = json::parse(r#"{"runnable":false,"errors":2}"#).unwrap();
    assert!(tools::behavior_failures(&unrunnable) >= 1);

    // Now test the `rift_verify` MCP tool on the same project.
    let mut project = Project::load(dir.path(), 1).unwrap();
    let args = json::parse(r#"{"strict":true,"check_fmt":true,"audit_deps":true}"#).unwrap();
    let res = tools::call(&mut project, "rift_verify", &args, "test").unwrap();
    assert_eq!(res.get("ok"), Some(&Json::Bool(false)));
    assert!(matches!(res.get("next_actions"), Some(Json::Array(a)) if a.len() >= 2));

    // Remove broken rift.json, format, and bound add_open -> rift_verify returns ok=true.
    std::fs::remove_file(dir.path().join("rift.json")).unwrap();
    let clean = "\
module app

function add_safe(a: I64, b: I64) -> I64
requires a >= 0 && a <= 1000 && b >= 0 && b <= 1000
example add_safe(2, 3) == 5
{
  return a + b
}
";
    std::fs::write(dir.path().join("app.rift"), clean).unwrap();
    let res2 = tools::call(&mut project, "rift_verify", &args, "test").unwrap();
    assert_eq!(res2.get("ok"), Some(&Json::Bool(true)), "{res2}");
}

#[test]
fn verify_behavior_flag_replays_recorded_traces_and_catches_regression() {
    let dir = TempDir::new("verify-behavior");
    let src = "\
module app

function main() -> Result<Unit, Text>
effects { io }
{
  print(\"v1\")
  return Ok(())
}
";
    std::fs::write(dir.path().join("app.rift"), src).unwrap();
    let traces_dir = dir.path().join(".rift").join("traces");
    std::fs::create_dir_all(&traces_dir).unwrap();
    let trace_file = traces_dir.join("1-0.trace");

    let rec = run_rift(
        "record trace",
        Command::new(rift_bin())
            .args(["run", "--record"])
            .arg(&trace_file)
            .arg(dir.path()),
    );
    assert!(
        rec.status.success(),
        "{}",
        String::from_utf8_lossy(&rec.stderr)
    );

    // Unchanged code: `rift verify --behavior --json` passes with same=1.
    let ok_out = run_rift(
        "verify behavior ok",
        Command::new(rift_bin())
            .args(["verify", "--behavior", "--json"])
            .arg(dir.path()),
    );
    assert!(
        ok_out.status.success(),
        "{}",
        String::from_utf8_lossy(&ok_out.stdout)
    );
    let ok_json: Json = json::parse(&String::from_utf8(ok_out.stdout).unwrap()).unwrap();
    assert_eq!(ok_json.get("ok"), Some(&Json::Bool(true)));
    assert_eq!(
        ok_json.get("behavior").and_then(|b| b.get("same")),
        Some(&Json::Num("1".into()))
    );

    // Mutate behavior (`v1` -> `v2`) and replay with `--include-stale`: must catch divergence.
    std::fs::write(dir.path().join("app.rift"), src.replace("v1", "v2")).unwrap();
    let diff_out = run_rift(
        "verify behavior diff",
        Command::new(rift_bin())
            .args(["verify", "--behavior", "--include-stale", "--json"])
            .arg(dir.path()),
    );
    assert!(!diff_out.status.success());
    let diff_json: Json = json::parse(&String::from_utf8(diff_out.stdout).unwrap()).unwrap();
    assert_eq!(diff_json.get("ok"), Some(&Json::Bool(false)));
    assert_eq!(
        diff_json.get("behavior").and_then(|b| b.get("different")),
        Some(&Json::Num("1".into()))
    );
}

#[test]
fn a_pure_zero_argument_function_in_return_position_gets_a_call_repair() {
    let source = "module example_app\nfunction answer() -> I64 { return 42 }\nfunction read() -> I64 { return answer }\n";
    let errors = common::diags(source);
    let error = errors.iter().find(|d| d.code == "TYP001").unwrap();
    assert_eq!(error.repairs[0].kind, "call_function");
    let dir = TempDir::new("missing-call");
    let file = dir.path().join("app.rift");
    std::fs::write(&file, source).unwrap();
    let out = run_rift(
        "fix missing call",
        Command::new(rift_bin()).arg("fix").arg(dir.path()),
    );
    assert!(out.status.success(), "{out:?}");
    assert!(
        std::fs::read_to_string(file)
            .unwrap()
            .contains("return answer()")
    );
    for name in ["now_ms", "text_length", "wrong"] {
        let source = format!(
            "module example_app\nfunction wrong() -> Bool {{ return false }}\nfunction read() -> I64 {{ return {name} }}"
        );
        let diagnostics = common::diags(&source);
        assert!(diagnostics.iter().any(|d| d.code == "TYP001"));
        assert!(
            diagnostics
                .iter()
                .all(|d| d.repairs.iter().all(|r| r.kind != "call_function"))
        );
    }
}

#[test]
fn expression_bodies_check_format_and_run_like_returns() {
    let dir = TempDir::new("expression-bodies");
    let src = r#"module tiny
function twice(n: I64) -> I64
requires n >= 0
ensures result == n + n
example twice(3) == 6
=> n * 2

function plus(xs: List<I64>, k: I64) -> List<I64> =>
  list_map(xs, fn(n: I64) -> I64 => twice(n) + k)

function main() -> Unit effects { io } => print(text_of_int(plus([2, 4], 1)[1]))
"#;
    let file = dir.path().join("tiny.rift");
    std::fs::write(&file, src).unwrap();
    for verb in ["check", "fmt", "check"] {
        let result = run_rift(verb, Command::new(rift_bin()).arg(verb).arg(dir.path()));
        assert!(result.status.success(), "{result:?}");
    }
    for mode in ["off", "tir", "typed"] {
        let result = run_rift(
            mode,
            Command::new(rift_bin())
                .args(["run", "--native", mode])
                .arg(dir.path()),
        );
        assert!(result.status.success(), "{result:?}");
        assert_eq!(String::from_utf8(result.stdout).unwrap().trim(), "9");
    }
    assert!(common::codes("module app\nfunction f() -> I64 => true").contains(&"TYP001"));
    assert!(!common::codes("module app\nfunction f() -> I64 =>").is_empty());
}

//! Tests for open-model fluency auto-repairs (`TYP003` generic type-arg inference,
//! `let`/`let mut` syntax repairs), `worker`/`ui` starter templates, `rift verify`,
//! and the `rift_verify` MCP tool.

use std::path::{Path, PathBuf};
use std::process::Command;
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

#[test]
fn generic_call_omitting_type_args_gets_inferred_repair_and_rift_fix_resolves_it() {
    let dir = TempDir::new("generic-repair");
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

    // Before fix: `rift verify --json` reports fixable repairs and ok=false.
    let out = Command::new(rift_bin())
        .args(["verify", "--json"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let v: Json = json::parse(&String::from_utf8(out.stdout).unwrap()).unwrap();
    assert_eq!(v.get("ok"), Some(&Json::Bool(false)));
    let fixable = match v.get("fixable_repairs") {
        Some(Json::Num(s)) => s.parse::<usize>().unwrap(),
        other => panic!("expected numeric fixable_repairs, got {other:?}"),
    };
    assert!(
        fixable >= 5,
        "expected >=5 inferred generic type-arg repairs, got {fixable}: {v}"
    );

    // `rift fix` applies all inferred generic type arguments cleanly.
    let fix_out = Command::new(rift_bin())
        .args(["fix", "--json"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(
        fix_out.status.success(),
        "rift fix failed: stdout={} stderr={}",
        String::from_utf8_lossy(&fix_out.stdout),
        String::from_utf8_lossy(&fix_out.stderr)
    );
    let fixed_src = std::fs::read_to_string(dir.path().join("app.rift")).unwrap();
    assert!(fixed_src.contains("list_push<I64>(xs, 42)"), "{fixed_src}");
    assert!(fixed_src.contains("list_length<I64>(ys)"), "{fixed_src}");
    assert!(
        fixed_src.contains("map_get<Text, I64>(m, \"k\")"),
        "{fixed_src}"
    );
    assert!(fixed_src.contains("map_empty<Text, I64>()"), "{fixed_src}");
    assert!(fixed_src.contains("list_map<I64, Text>(ys,"), "{fixed_src}");
    assert!(
        fixed_src.contains("list_length<Text>(mapped)"),
        "{fixed_src}"
    );
    assert!(
        fixed_src.contains("map_size<Text, I64>(fresh)"),
        "{fixed_src}"
    );

    // After fix: `rift verify --json` succeeds with 0 errors.
    let after = Command::new(rift_bin())
        .args(["verify", "--json"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(
        after.status.success(),
        "verify after fix failed: {}",
        String::from_utf8_lossy(&after.stdout)
    );
    let v2: Json = json::parse(&String::from_utf8(after.stdout).unwrap()).unwrap();
    assert_eq!(v2.get("ok"), Some(&Json::Bool(true)));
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

    let fix_out = Command::new(rift_bin())
        .args(["fix", "--json"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(
        fix_out.status.success(),
        "rift fix failed on let/let mut: stdout={} stderr={}",
        String::from_utf8_lossy(&fix_out.stdout),
        String::from_utf8_lossy(&fix_out.stderr)
    );
    let fixed = std::fs::read_to_string(dir.path().join("app.rift")).unwrap();
    assert!(fixed.contains("const x = a"), "{fixed}");
    assert!(fixed.contains("var y: I64 = b"), "{fixed}");

    let check = Command::new(rift_bin())
        .args(["verify", "--json"])
        .arg(dir.path())
        .output()
        .unwrap();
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
        let new_out = Command::new(rift_bin())
            .args(["new", "--template", tmpl, "--json"])
            .arg(&target)
            .output()
            .unwrap();
        assert!(
            new_out.status.success(),
            "rift new --template {tmpl} failed: {}",
            String::from_utf8_lossy(&new_out.stderr)
        );
        let verify_out = Command::new(rift_bin())
            .args(["verify", "--strict", "--json"])
            .arg(&target)
            .output()
            .unwrap();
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
        let run_out = Command::new(rift_bin())
            .args(["run"])
            .arg(&target)
            .output()
            .unwrap();
        assert!(
            run_out.status.success(),
            "rift run failed on template `{tmpl}`: {}",
            String::from_utf8_lossy(&run_out.stderr)
        );
    }
}

#[test]
fn verify_checks_strict_stops_fmt_deps_readonly_and_mcp_tool() {
    let dir = TempDir::new("verify-gates");
    // Unformatted file with an open stop site (`a + b` without bounds).
    let src = "module app\n\nfunction add_open(a: I64,b: I64) -> I64 {\n  return a + b\n}\n";
    std::fs::write(dir.path().join("app.rift"), src).unwrap();
    // Manifest declaring a dependency without rift.lock — audit_readonly must flag it
    // without creating rift.lock or .rift/store.
    std::fs::write(
        dir.path().join("rift.json"),
        "{\"name\":\"demo\",\"version\":\"0.1.0\",\"dependencies\":{\"missing\":{\"path\":\"./nope\"}}}\n",
    )
    .unwrap();

    // CLI verify with --strict --check-fmt catches all three gates and stays read-only.
    let out = Command::new(rift_bin())
        .args(["verify", "--strict", "--check-fmt", "--json"])
        .arg(dir.path())
        .output()
        .unwrap();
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

    let rec = Command::new(rift_bin())
        .args(["run", "--record"])
        .arg(&trace_file)
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(
        rec.status.success(),
        "{}",
        String::from_utf8_lossy(&rec.stderr)
    );

    // Unchanged code: `rift verify --behavior --json` passes with same=1.
    let ok_out = Command::new(rift_bin())
        .args(["verify", "--behavior", "--json"])
        .arg(dir.path())
        .output()
        .unwrap();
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
    let diff_out = Command::new(rift_bin())
        .args(["verify", "--behavior", "--include-stale", "--json"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!diff_out.status.success());
    let diff_json: Json = json::parse(&String::from_utf8(diff_out.stdout).unwrap()).unwrap();
    assert_eq!(diff_json.get("ok"), Some(&Json::Bool(false)));
    assert_eq!(
        diff_json.get("behavior").and_then(|b| b.get("different")),
        Some(&Json::Num("1".into()))
    );
}

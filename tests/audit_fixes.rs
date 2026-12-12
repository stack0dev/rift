//! Regression and cross-backend differential tests for the 6 Codex audit fixes:
//! 1. Strict stop verification (`proved`, `--deny-open`, `rift verify --strict`, MCP `rift_verify`)
//!    soundly checks transitively reachable embedded standard-library definitions.
//! 2. WebAssembly `f64_round` (halfway away from zero) and `I32_MIN % -1` (overflow trap)
//!    match Native JIT, TIR, Bytecode, and C AOT.
//! 3. C AOT `text_of_f64` preserves exact IEEE-754 round-trip precision.
//! 4. `rift check --policy` rejects paths spanning multiple project roots regardless of order.
//! 5. `rift_stops` pagination computes exact counts and locations in linear time.

mod common;

use std::path::PathBuf;
use std::process::{Command, Output};

use common::TestDir;
use rift::json::{self, Json};
use rift::project::{Op, Project, TxOptions};
use rift::tools;

fn rift_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_rift"))
}

fn has_c_compiler() -> bool {
    let candidates: Vec<String> = if let Ok(cc) = std::env::var("CC")
        && !cc.trim().is_empty()
    {
        vec![cc]
    } else if cfg!(windows) {
        vec!["clang".into(), "gcc".into(), "cc".into(), "cl".into()]
    } else {
        vec!["cc".into()]
    };
    candidates.into_iter().any(|cc| {
        let probe_arg = if cc.ends_with("cl") || cc.ends_with("cl.exe") {
            "/?"
        } else {
            "--version"
        };
        common::bounded("probe C compiler", || {
            Command::new(&cc)
                .arg(probe_arg)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        })
    })
}

fn run_rift(what: &str, args: &[&str], cwd: &std::path::Path) -> Output {
    common::bounded(what, || {
        Command::new(rift_bin())
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap()
    })
}

#[test]
fn strict_verification_rejects_unproved_reachable_stdlib_and_accepts_proved_stdlib() {
    // 1. Proved module calling unproved `std_time.ms_of_days` must FAIL check, --deny-open,
    //    `rift verify --strict`, and MCP `rift_verify { strict: true }`.
    let bad_dir = TestDir::new("audit_strict_stdlib_bad");
    let proved_src = r#"module proof
proved

import std_time

function main() -> Unit
effects { io }
{
  print(text_of_int(std_time.ms_of_days(200000000000)))
}
"#;
    std::fs::write(bad_dir.join("proof.rift"), proved_src).unwrap();

    let chk = run_rift("proved stdlib check", &["check", "."], &bad_dir);
    let chk_out = format!(
        "{}{}",
        String::from_utf8_lossy(&chk.stdout),
        String::from_utf8_lossy(&chk.stderr)
    );
    assert!(
        !chk.status.success(),
        "proved module calling overflowing std_time.ms_of_days must fail:\n{chk_out}"
    );
    assert!(
        chk_out.contains("STP001") && chk_out.contains("std_time"),
        "expected STP001 citing std_time:\n{chk_out}"
    );

    let ver = run_rift(
        "verify strict stdlib",
        &["verify", "--strict", "--json", "."],
        &bad_dir,
    );
    assert!(
        !ver.status.success(),
        "rift verify --strict must reject unproved reachable stdlib"
    );
    let ver_json: Json = json::parse(&String::from_utf8(ver.stdout).unwrap()).unwrap();
    assert_eq!(ver_json.get("ok"), Some(&Json::Bool(false)));

    // 2. Non-`proved` module calling `std_time.ms_of_days`:
    //    - plain `rift check .` passes with 0 errors and 0 reported open sites (no stdlib noise)
    //    - `rift check --deny-open .` fails with STP001
    //    - `rift verify --strict .` fails
    //    - MCP `rift_verify { strict: true }` fails and restores non-strict project state.
    let unproved_dir = TestDir::new("audit_strict_stdlib_unproved");
    let unproved_src = r#"module app

import std_time

function main() -> Unit
effects { io }
{
  print(text_of_int(std_time.ms_of_days(1)))
}
"#;
    std::fs::write(unproved_dir.join("app.rift"), unproved_src).unwrap();

    let plain = run_rift("plain stdlib check", &["check", "."], &unproved_dir);
    assert!(
        plain.status.success(),
        "plain rift check should pass:\n{}{}",
        String::from_utf8_lossy(&plain.stdout),
        String::from_utf8_lossy(&plain.stderr)
    );

    let deny = run_rift(
        "deny-open stdlib check",
        &["check", "--deny-open", "."],
        &unproved_dir,
    );
    assert!(
        !deny.status.success(),
        "rift check --deny-open must reject unproved reachable stdlib:\n{}{}",
        String::from_utf8_lossy(&deny.stdout),
        String::from_utf8_lossy(&deny.stderr)
    );

    let vstrict = run_rift(
        "verify strict unproved file",
        &["verify", "--strict", "."],
        &unproved_dir,
    );
    assert!(
        !vstrict.status.success(),
        "rift verify --strict must reject unproved reachable stdlib"
    );

    let mut proj = Project::load(&unproved_dir, 1).unwrap();
    let mcp_strict = tools::call(
        &mut proj,
        "rift_verify",
        &json::parse(r#"{"strict": true}"#).unwrap(),
        "test",
    )
    .unwrap();
    assert_eq!(
        mcp_strict.get("ok"),
        Some(&Json::Bool(false)),
        "MCP rift_verify strict must reject unproved reachable stdlib: {mcp_strict}"
    );
    assert!(
        !proj.ws.deny_open,
        "rift_verify must restore workspace deny_open flag"
    );

    // 3. Proved module calling ONLY a proved stdlib function (`std_time.is_leap_year`)
    //    must PASS `rift check`, `rift check --deny-open`, and `rift verify --strict`.
    let good_dir = TestDir::new("audit_strict_stdlib_good");
    let good_src = r#"module clean
proved

import std_time

function main() -> Unit
effects { io }
{
  print(if std_time.is_leap_year(2024) { "leap" } else { "common" })
}
"#;
    std::fs::write(good_dir.join("clean.rift"), good_src).unwrap();

    let good_chk = run_rift(
        "proved clean stdlib check",
        &["check", "--deny-open", "."],
        &good_dir,
    );
    assert!(
        good_chk.status.success(),
        "proved module calling proved std_time.is_leap_year must pass:\n{}{}",
        String::from_utf8_lossy(&good_chk.stdout),
        String::from_utf8_lossy(&good_chk.stderr)
    );

    let good_ver = run_rift(
        "proved clean stdlib verify",
        &["verify", "--strict", "."],
        &good_dir,
    );
    assert!(
        good_ver.status.success(),
        "rift verify --strict must pass for proved stdlib callee:\n{}{}",
        String::from_utf8_lossy(&good_ver.stdout),
        String::from_utf8_lossy(&good_ver.stderr)
    );
}

#[test]
fn differential_f64_round_precision_and_i32_rem_overflow_across_backends() {
    let dir = TestDir::new("audit_diff_backends");

    // Program 1: f64_round edge cases + F64 shortest round-trip formatting.
    let math_src = dir.join("math_diff.rift");
    std::fs::write(
        &math_src,
        r#"module math_diff

function round_str(x: F64) -> Text {
  return text_of_f64(f64_round(x))
}

function rt_ok(x: F64) -> Text {
  const s = text_of_f64(x)
  const back = match f64_of_text(s) {
    Some(v) => v == x
    None => false
  }
  return s + ":" + (if back { "T" } else { "F" })
}

function main() -> Unit
effects { io }
{
  print(round_str(2.5))
  print(round_str(-2.5))
  print(round_str(3.5))
  print(round_str(-3.5))
  print(round_str(0.49999999999999994))
  print(round_str(-0.49999999999999994))
  print(round_str(4503599627370495.5))
  print(rt_ok(1.0000000000000002))
  print(rt_ok(1234567890123456.0))
  print(rt_ok(0.1))
  print(rt_ok(1.0))
}
"#,
    )
    .unwrap();

    // Run on Native JIT (`typed`), TIR (`tir`), and Bytecode (`off`).
    let mut reference: Option<String> = None;
    for mode in ["typed", "tir", "off"] {
        let out = common::bounded("run backend", || {
            Command::new(rift_bin())
                .args(["run", math_src.to_str().unwrap()])
                .env("RIFT_NATIVE", mode)
                .output()
                .unwrap()
        });
        assert!(
            out.status.success(),
            "mode {mode} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        if let Some(ref exp) = reference {
            assert_eq!(&stdout, exp, "mode {mode} diverged from typed");
        } else {
            reference = Some(stdout);
        }
    }
    let expected = reference.unwrap();
    let lines: Vec<&str> = expected.lines().collect();
    assert_eq!(lines[0], "3.0", "f64_round(2.5) must be 3.0");
    assert_eq!(lines[1], "-3.0", "f64_round(-2.5) must be -3.0");
    assert_eq!(lines[2], "4.0", "f64_round(3.5) must be 4.0");
    assert_eq!(lines[3], "-4.0", "f64_round(-3.5) must be -4.0");
    assert_eq!(lines[4], "0.0", "f64_round(0.5 - ulp) must be 0.0");
    assert_eq!(lines[5], "-0.0", "f64_round(-(0.5 - ulp)) must be -0.0");
    assert_eq!(lines[6], "4503599627370496.0");
    assert_eq!(lines[7], "1.0000000000000002:T");
    assert_eq!(lines[8], "1234567890123456.0:T");
    assert_eq!(lines[9], "0.1:T");
    assert_eq!(lines[10], "1.0:T");

    // Compare against C AOT (`--aot-c`) when the selected C compiler is available.
    let c_avail = has_c_compiler();
    if c_avail {
        let c_bin = dir.join("math_diff_c");
        let build_c = common::bounded("build aot-c math", || {
            Command::new(rift_bin())
                .args([
                    "build",
                    "--aot-c",
                    math_src.to_str().unwrap(),
                    "-o",
                    c_bin.to_str().unwrap(),
                ])
                .output()
                .unwrap()
        });
        assert!(
            build_c.status.success(),
            "aot-c math build failed:\n{}",
            String::from_utf8_lossy(&build_c.stderr)
        );
        let run_c = common::bounded("run aot-c math", || Command::new(&c_bin).output().unwrap());
        assert!(
            run_c.status.success(),
            "aot-c binary failed: {}",
            String::from_utf8_lossy(&run_c.stderr)
        );
        let c_out = String::from_utf8(run_c.stdout).unwrap();
        assert_eq!(c_out, expected, "C AOT output diverged from native");
    }

    // Compare against WebAssembly (`--wasm`) when Node is available.
    let wasm_out = dir.join("math_diff.wasm");
    let build_w = common::bounded("build wasm math", || {
        Command::new(rift_bin())
            .args([
                "build",
                "--wasm",
                math_src.to_str().unwrap(),
                "-o",
                wasm_out.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        build_w.status.success(),
        "wasm build failed: {}",
        String::from_utf8_lossy(&build_w.stderr)
    );
    let has_node = common::bounded("probe node", || {
        Command::new("node")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    });
    if has_node {
        let js = format!(
            r#"
const fs = require('fs');
const {{ WASI }} = require('node:wasi');
(async () => {{
  const wasi = new WASI({{ version: 'preview1' }});
  const mod = await WebAssembly.instantiate(fs.readFileSync({:?}), wasi.getImportObject());
  wasi.start(mod.instance);
}})().catch(e => {{ console.error(e); process.exit(1); }});
"#,
            wasm_out.to_str().unwrap()
        );
        let run_w = common::bounded("run wasm math", || {
            Command::new("node").args(["-e", &js]).output().unwrap()
        });
        assert!(
            run_w.status.success(),
            "wasm execution failed: {}",
            String::from_utf8_lossy(&run_w.stderr)
        );
        let w_stdout = String::from_utf8(run_w.stdout).unwrap();
        let w_lines: Vec<&str> = w_stdout.lines().collect();
        // Verify all 6 f64_round outputs match native exactly (including signed -0.0).
        assert_eq!(w_lines[0], "3.0", "wasm f64_round(2.5) must be 3.0");
        assert_eq!(w_lines[1], "-3.0", "wasm f64_round(-2.5) must be -3.0");
        assert_eq!(w_lines[2], "4.0", "wasm f64_round(3.5) must be 4.0");
        assert_eq!(w_lines[3], "-4.0", "wasm f64_round(-3.5) must be -4.0");
        assert_eq!(w_lines[4], "0.0", "wasm f64_round(0.5 - ulp) must be 0.0");
        assert_eq!(
            w_lines[5], "-0.0",
            "wasm f64_round(-(0.5 - ulp)) must preserve -0.0"
        );
    }

    // Program 2: `I32_MIN % -1` must trap on ALL backends (typed, tir, off, aot-c, wasm),
    // while the nearby non-overflow `I32_MIN % -2` must succeed and return 0.
    let rem_src = dir.join("i32_rem_ovf.rift");
    std::fs::write(
        &rem_src,
        r#"module i32_rem_ovf

function rem_i32(a: I32, b: I32) -> I32 {
  return a % b
}

function main() -> Unit
effects { io }
{
  const lo = i32_wrap(-2147483648)
  const neg2 = i32_wrap(-2)
  print(text_of_int(int_of_i32(rem_i32(lo, neg2))))
  const neg1 = i32_wrap(-1)
  print(text_of_int(int_of_i32(rem_i32(lo, neg1))))
}
"#,
    )
    .unwrap();

    for mode in ["typed", "tir", "off"] {
        let out = common::bounded("run i32 rem ovf", || {
            Command::new(rift_bin())
                .args(["run", rem_src.to_str().unwrap()])
                .env("RIFT_NATIVE", mode)
                .output()
                .unwrap()
        });
        assert!(
            !out.status.success(),
            "mode {mode} must trap on I32_MIN % -1, got stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "0",
            "mode {mode} should compute I32_MIN % -2 == 0 before trapping on % -1"
        );
    }

    if c_avail {
        let rem_c = dir.join("rem_c");
        let build_rc = common::bounded("build aot-c rem", || {
            Command::new(rift_bin())
                .args([
                    "build",
                    "--aot-c",
                    rem_src.to_str().unwrap(),
                    "-o",
                    rem_c.to_str().unwrap(),
                ])
                .output()
                .unwrap()
        });
        assert!(
            build_rc.status.success(),
            "aot-c rem build failed:\n{}",
            String::from_utf8_lossy(&build_rc.stderr)
        );
        let run_rc = common::bounded("run aot-c rem", || Command::new(&rem_c).output().unwrap());
        assert!(!run_rc.status.success(), "C AOT must trap on I32_MIN % -1");
        assert_eq!(
            String::from_utf8_lossy(&run_rc.stdout).trim(),
            "0",
            "C AOT should compute I32_MIN % -2 == 0 before trapping on % -1"
        );
    }

    let rem_wasm = dir.join("rem.wasm");
    let build_rw = common::bounded("build wasm rem", || {
        Command::new(rift_bin())
            .args([
                "build",
                "--wasm",
                rem_src.to_str().unwrap(),
                "-o",
                rem_wasm.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        build_rw.status.success(),
        "wasm rem build failed:\n{}",
        String::from_utf8_lossy(&build_rw.stderr)
    );
    if has_node {
        // Validate & instantiate first so an invalid module fails loudly instead of mimicking a trap,
        // verify `I32_MIN % -2` prints `0`, and require `I32_MIN % -1` to raise `WebAssembly.RuntimeError`.
        let js = format!(
            r#"
const fs = require('fs');
const {{ WASI }} = require('node:wasi');
(async () => {{
  const bytes = fs.readFileSync({:?});
  if (!WebAssembly.validate(bytes)) {{
    console.error('invalid wasm module');
    process.exit(2);
  }}
  const wasi = new WASI({{ version: 'preview1' }});
  const mod = await WebAssembly.instantiate(bytes, wasi.getImportObject());
  try {{
    wasi.start(mod.instance);
    console.error('expected RuntimeError trap, but _start returned normally');
    process.exit(3);
  }} catch (e) {{
    if (!(e instanceof WebAssembly.RuntimeError)) {{
      console.error('expected WebAssembly.RuntimeError, got:', e);
      process.exit(4);
    }}
  }}
}})().catch(e => {{ console.error(e); process.exit(5); }});
"#,
            rem_wasm.to_str().unwrap()
        );
        let run_rw = common::bounded("run wasm rem", || {
            Command::new("node").args(["-e", &js]).output().unwrap()
        });
        assert!(
            run_rw.status.success(),
            "WASM I32_MIN % -1 check failed (exit {:?}): stdout={} stderr={}",
            run_rw.status.code(),
            String::from_utf8_lossy(&run_rw.stdout),
            String::from_utf8_lossy(&run_rw.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run_rw.stdout).trim(),
            "0",
            "WASM should compute I32_MIN % -2 == 0 before trapping on % -1"
        );
    }
}

#[test]
fn check_policy_rejects_multiple_project_roots_regardless_of_order() {
    let dir = TestDir::new("audit_policy_multi_root");
    let a = dir.join("a");
    let b = dir.join("b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(b.join(".rift")).unwrap();

    std::fs::write(
        a.join("a.rift"),
        "module a\nfunction fa(x: I64) -> I64 { return x + 1 }\n",
    )
    .unwrap();
    std::fs::write(
        b.join("b.rift"),
        "module b\nfunction fb(x: I64) -> I64 { return x + 1 }\n",
    )
    .unwrap();
    std::fs::write(b.join(".rift/policy.json"), r#"{"block_open_stops": true}"#).unwrap();

    // Single roots behave according to their own policy.
    assert!(
        run_rift("check policy a", &["check", "--policy", "a"], &dir)
            .status
            .success()
    );
    assert!(
        !run_rift("check policy b", &["check", "--policy", "b"], &dir)
            .status
            .success()
    );

    // Multi-root calls MUST fail in BOTH argument orders.
    for args in [
        &["check", "--policy", "a", "b"][..],
        &["check", "--policy", "b", "a"][..],
    ] {
        let out = run_rift("check policy multi", args, &dir);
        assert!(
            !out.status.success(),
            "expected failure for `{args:?}`, got stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("multiple project roots"),
            "expected multi-root error for `{args:?}`, got stderr:\n{err}"
        );
    }
}

#[test]
fn rift_stops_paginated_is_exact_and_linear_on_large_single_file() {
    fn make_single_file_project(n: usize) -> (TestDir, Project) {
        let dir = TestDir::new(&format!("audit_stops_linear_{n}"));
        let mut src = String::from("module big\n\n");
        for i in 0..n {
            src.push_str(&format!(
                "function f{i}(x: I64) -> I64 {{\n  return x + 1\n}}\n\n"
            ));
        }
        std::fs::write(dir.join("big.rift"), &src).unwrap();
        let proj = Project::load(&dir, 1).unwrap();
        (dir, proj)
    }

    // 1. Assert linear work (not wall-clock time) as file size scales 4x.
    common::assert_linear("stops report rows_with_work", 250, |n| {
        let (_dir, proj) = make_single_file_project(n as usize);
        let (full, work) =
            rift::stops::report::rows_with_work(&proj.ws, &rift::stops::report::Filter::default());
        assert_eq!(full.len(), n as usize);
        assert_eq!(full[0].at.line, 4);
        assert_eq!(
            full[n as usize - 1].at.line as usize,
            4 + (n as usize - 1) * 4
        );
        work.scanned_bytes
    });

    // 2. Assert paginated `limit: 1` computes only 1 site location and reports exact function + line 4.
    let (_dir, mut proj) = make_single_file_project(500);
    let (_page_json, total, page_work) = rift::stops::report::json_page_with_work(
        &proj.ws,
        &rift::stops::report::Filter::default(),
        1,
    );
    assert_eq!(total, 500);
    assert_eq!(
        page_work.located_sites, 1,
        "limit: 1 must locate only one site"
    );

    let res = tools::call(
        &mut proj,
        "rift_stops",
        &json::parse(r#"{"limit": 1}"#).unwrap(),
        "test",
    )
    .unwrap();
    let sites = match res.get("sites") {
        Some(Json::Array(a)) => a,
        other => panic!("expected sites array, got {other:?}"),
    };
    assert_eq!(sites.len(), 1);
    assert_eq!(sites[0].get("function"), Some(&Json::Str("big.f0".into())));
    assert_eq!(sites[0].get("line"), Some(&Json::Num("4".into())));
    assert_eq!(res.get("more"), Some(&Json::Num("499".into())));
    let counts = res.get("counts").expect("counts");
    assert_eq!(counts.get("sites"), Some(&Json::Num("500".into())));
    assert_eq!(counts.get("open"), Some(&Json::Num("500".into())));
}

#[test]
fn strict_verify_reindexes_user_stops_preserves_fix_ids_and_matches_transact_policy() {
    // 1. Non-proved file with an open arithmetic site before two repairable LNT002 lints:
    //    - `rift_verify { strict: true }` must return the user STP001 diagnostic (with location),
    //    - restoring non-strict mode must leave `rift_fix` IDs pointing to the exact intended lint!
    let dir = TestDir::new("audit_verify_fix_ids");
    let src = r#"module lint_order

function open_arith(x: I64) -> I64 {
  return x + 1
}

function first_lint(x: I64) -> I64 {
  var a = x
  return a
}

function second_lint(x: I64) -> I64 {
  var b = x
  return b
}
"#;
    std::fs::write(dir.join("lint_order.rift"), src).unwrap();

    let mut proj = Project::load(&dir, 1).unwrap();
    let ver = tools::call(
        &mut proj,
        "rift_verify",
        &json::parse(r#"{"strict": true}"#).unwrap(),
        "test",
    )
    .unwrap();
    assert_eq!(ver.get("ok"), Some(&Json::Bool(false)));
    let diags = match ver.get("diagnostics") {
        Some(Json::Array(a)) => a,
        other => panic!("expected diagnostics array, got {other:?}"),
    };
    // User open arithmetic site must surface as STP001 with its exact location.
    let stp = diags
        .iter()
        .find(|d| d.get("code") == Some(&Json::Str("STP001".into())))
        .expect("strict rift_verify must report STP001 on non-proved user function");
    assert_eq!(stp.get("line"), Some(&Json::Num("4".into())));
    assert!(
        stp.get("id").is_none(),
        "transient strict-only STP001 should not carry a stale rift_fix ID"
    );

    // Find the first LNT002 (on `first_lint`, line 8) and apply its returned ID via `rift_fix`.
    let first_lint = diags
        .iter()
        .find(|d| {
            d.get("code") == Some(&Json::Str("LNT002".into()))
                && d.get("line") == Some(&Json::Num("8".into()))
        })
        .expect("expected LNT002 on first_lint line 8");
    let first_id = match first_lint.get("id") {
        Some(Json::Str(s)) => s.clone(),
        other => panic!("expected diagnostic id on first_lint, got {other:?}"),
    };
    let fix_args = json::parse(&format!(r#"{{"diagnostic": "{first_id}"}}"#)).unwrap();
    let fix_res = tools::call(&mut proj, "rift_fix", &fix_args, "test").unwrap();
    assert_eq!(
        fix_res.get("committed"),
        Some(&Json::Bool(true)),
        "{fix_res:?}"
    );

    let updated = std::fs::read_to_string(dir.join("lint_order.rift")).unwrap();
    assert!(
        updated.contains("const a = x"),
        "rift_fix must repair first_lint (`var a` -> `const a`), got:\n{updated}"
    );
    assert!(
        updated.contains("var b = x"),
        "rift_fix must NOT have repaired second_lint instead of first_lint, got:\n{updated}"
    );

    // 2. `Project::transact` with `block_open_stops: true` must reject an edit introducing
    //    a call to an unproved embedded stdlib function (`std_time.ms_of_days`), matching `rift_verify`.
    let pol_dir = TestDir::new("audit_transact_policy_stdlib");
    std::fs::create_dir_all(pol_dir.join(".rift")).unwrap();
    std::fs::write(
        pol_dir.join(".rift/policy.json"),
        r#"{"block_open_stops": true}"#,
    )
    .unwrap();
    std::fs::write(
        pol_dir.join("app.rift"),
        "module app\n\nimport std_time\n\nfunction safe() -> I64 {\n  return 42\n}\n",
    )
    .unwrap();

    let mut pol_proj = Project::load(&pol_dir, 1).unwrap();
    let base_snap = pol_proj.snapshot;
    let safe_rev = pol_proj.revision("app.safe").unwrap();
    let tx = pol_proj
        .transact(
            vec![Op::Replace {
                symbol: "app.safe".into(),
                text: "function safe() -> I64 {\n  return std_time.ms_of_days(1)\n}".into(),
                expected: safe_rev,
            }],
            &TxOptions::default(),
        )
        .unwrap();
    assert!(
        tx.reason.is_some(),
        "Project::transact with block_open_stops must reject unproved reachable stdlib call"
    );
    assert_eq!(
        pol_proj.snapshot, base_snap,
        "rejected transaction must roll back without advancing snapshot"
    );
}

#[test]
fn fixed_decimal_formatting_handles_huge_floats_limits_decimals_and_normalizes_neg_zero() {
    let dir = TestDir::new("audit_fixed_f64");
    let src = dir.join("fixed.rift");
    std::fs::write(
        &src,
        r#"module fixed

function main() -> Unit
effects { io }
{
  print(text_of_f64_fixed(-0.4, 0))
  print(text_of_f64_fixed(-0.001, 2))
  print(text_of_f64_fixed(-0.0, 3))
  const huge = match f64_of_text("1e100") {
    Some(v) => v
    None => 0.0
  }
  print(text_of_f64_fixed(huge, 2))
  print(text_of_f64_fixed(12.346, 2))
}
"#,
    )
    .unwrap();

    let mut reference: Option<String> = None;
    for mode in ["typed", "tir", "off"] {
        let out = common::bounded("run fixed f64", || {
            Command::new(rift_bin())
                .args(["run", src.to_str().unwrap()])
                .env("RIFT_NATIVE", mode)
                .output()
                .unwrap()
        });
        assert!(
            out.status.success(),
            "mode {mode} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let s = String::from_utf8(out.stdout).unwrap();
        if let Some(ref exp) = reference {
            assert_eq!(&s, exp, "mode {mode} diverged");
        } else {
            reference = Some(s);
        }
    }
    let expected = reference.unwrap();
    let lines: Vec<&str> = expected.lines().collect();
    assert_eq!(lines[0], "0", "text_of_f64_fixed(-0.4, 0) must be 0");
    assert_eq!(
        lines[1], "0.00",
        "text_of_f64_fixed(-0.001, 2) must be 0.00"
    );
    assert_eq!(
        lines[2], "0.000",
        "text_of_f64_fixed(-0.0, 3) must be 0.000"
    );
    assert!(
        lines[3].len() == 104 && lines[3].starts_with('1') && lines[3].ends_with(".00"),
        "expected 104-char 1e100.00 output, got len={} val={}",
        lines[3].len(),
        lines[3]
    );
    assert_eq!(lines[4], "12.35");

    // C AOT must match native byte-for-byte without stack buffer over-read on 1e100,
    // and must reject decimals > 17 (e.g. 18).
    if has_c_compiler() {
        let c_bin = dir.join("fixed_c");
        let build_c = common::bounded("build aot-c fixed", || {
            Command::new(rift_bin())
                .args([
                    "build",
                    "--aot-c",
                    src.to_str().unwrap(),
                    "-o",
                    c_bin.to_str().unwrap(),
                ])
                .output()
                .unwrap()
        });
        assert!(
            build_c.status.success(),
            "aot-c fixed build failed:\n{}",
            String::from_utf8_lossy(&build_c.stderr)
        );
        let run_c = common::bounded("run aot-c fixed", || Command::new(&c_bin).output().unwrap());
        assert!(
            run_c.status.success(),
            "aot-c fixed run failed:\n{}",
            String::from_utf8_lossy(&run_c.stderr)
        );
        assert_eq!(
            String::from_utf8(run_c.stdout).unwrap(),
            expected,
            "C AOT text_of_f64_fixed diverged from native"
        );

        let bad_dec = dir.join("bad_dec.rift");
        std::fs::write(
            &bad_dec,
            "module bad_dec\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_f64_fixed(1.5, 18))\n}\n",
        )
        .unwrap();
        let bad_bin = dir.join("bad_dec_c");
        let build_bad = common::bounded("build aot-c bad dec", || {
            Command::new(rift_bin())
                .args([
                    "build",
                    "--aot-c",
                    bad_dec.to_str().unwrap(),
                    "-o",
                    bad_bin.to_str().unwrap(),
                ])
                .output()
                .unwrap()
        });
        assert!(build_bad.status.success());
        let run_bad = common::bounded("run aot-c bad dec", || {
            Command::new(&bad_bin).output().unwrap()
        });
        assert!(
            !run_bad.status.success(),
            "C AOT text_of_f64_fixed must trap on decimals > 17"
        );
    }

    // WASM negative-zero normalization on text_of_f64_fixed(-0.4, 0) and (-0.001, 2).
    let has_node = common::bounded("probe node", || {
        Command::new("node")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    });
    if has_node {
        let w_src = dir.join("fixed_wasm.rift");
        std::fs::write(
            &w_src,
            r#"module fixed_wasm

function main() -> Unit
effects { io }
{
  print(text_of_f64_fixed(-0.4, 0))
  print(text_of_f64_fixed(-0.001, 2))
  print(text_of_f64_fixed(-0.0, 3))
  print(text_of_f64_fixed(12.346, 2))
}
"#,
        )
        .unwrap();
        let w_out = dir.join("fixed.wasm");
        let build_w = common::bounded("build wasm fixed", || {
            Command::new(rift_bin())
                .args([
                    "build",
                    "--wasm",
                    w_src.to_str().unwrap(),
                    "-o",
                    w_out.to_str().unwrap(),
                ])
                .output()
                .unwrap()
        });
        assert!(
            build_w.status.success(),
            "wasm fixed build failed:\n{}",
            String::from_utf8_lossy(&build_w.stderr)
        );
        let js = format!(
            r#"
const fs = require('fs');
const {{ WASI }} = require('node:wasi');
(async () => {{
  const wasi = new WASI({{ version: 'preview1' }});
  const mod = await WebAssembly.instantiate(fs.readFileSync({:?}), wasi.getImportObject());
  wasi.start(mod.instance);
}})().catch(e => {{ console.error(e); process.exit(1); }});
"#,
            w_out.to_str().unwrap()
        );
        let run_w = common::bounded("run wasm fixed", || {
            Command::new("node").args(["-e", &js]).output().unwrap()
        });
        assert!(
            run_w.status.success(),
            "wasm fixed run failed:\n{}",
            String::from_utf8_lossy(&run_w.stderr)
        );
        assert_eq!(
            String::from_utf8(run_w.stdout).unwrap(),
            "0\n0.00\n0.000\n12.35\n"
        );
    }
}

#[test]
fn freestanding_rejects_f64_remainder_instead_of_emitting_division() {
    let dir = TestDir::new("audit_freestanding_f64_rem");
    let src = dir.join("rem.rift");
    let out_c = dir.join("rem.c");
    std::fs::write(
        &src,
        "module rem\nprofile system\n\nfunction f(x: F64, y: F64) -> F64 {\n  return x % y\n}\n",
    )
    .unwrap();
    let out = run_rift(
        "freestanding f64 rem",
        &[
            "build",
            "--freestanding",
            "--emit-c",
            out_c.to_str().unwrap(),
            src.to_str().unwrap(),
        ],
        &dir,
    );
    assert!(
        !out.status.success(),
        "freestanding C must reject F64 % F64 instead of emitting division"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("floating-point remainder"),
        "expected floating-point remainder error, got:\n{stderr}"
    );
}

#[test]
fn build_deny_open_nested_policy_undecided_laws_and_array_not_analysed() {
    // 1. `rift build --deny-open` must reject unproved reachable embedded stdlib sites.
    let std_dir = TestDir::new("audit_build_deny_open_std");
    std::fs::write(
        std_dir.join("app.rift"),
        "module app\n\nimport std_time\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_int(std_time.ms_of_days(1)))\n}\n",
    )
    .unwrap();
    let out_bin = std_dir.join("app_out");
    let b = run_rift(
        "build deny-open stdlib",
        &["build", "--deny-open", "-o", out_bin.to_str().unwrap(), "."],
        &std_dir,
    );
    assert!(
        !b.status.success(),
        "rift build --deny-open must reject unproved reachable stdlib sites"
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&b.stdout),
        String::from_utf8_lossy(&b.stderr)
    );
    assert!(
        combined.contains("std_time") && combined.contains("open stop site"),
        "expected std_time open stop rejection, got:\n{combined}"
    );

    // 2. `rift check --policy src/math.rift` must find enclosing `.rift/policy.json`,
    //    while stopping at an inner `.rift/` project boundary.
    let nested = TestDir::new("audit_nested_policy");
    std::fs::create_dir_all(nested.join(".rift")).unwrap();
    std::fs::create_dir_all(nested.join("src")).unwrap();
    std::fs::write(
        nested.join(".rift/policy.json"),
        r#"{"block_open_stops": true}"#,
    )
    .unwrap();
    std::fs::write(
        nested.join("src/math.rift"),
        "module math\n\nfunction inc(x: I64) -> I64 {\n  return x + 1\n}\n",
    )
    .unwrap();
    let nested_chk = run_rift(
        "check policy nested file",
        &["check", "--policy", "src/math.rift"],
        &nested,
    );
    assert!(
        !nested_chk.status.success(),
        "rift check --policy src/math.rift must enforce enclosing .rift/policy.json"
    );

    // Inner project with its own `.rift/` (no policy.json) must NOT inherit outer policy.
    std::fs::create_dir_all(nested.join("inner/.rift")).unwrap();
    std::fs::write(
        nested.join("inner/app.rift"),
        "module inner_app\n\nfunction inc(x: I64) -> I64 {\n  return x + 1\n}\n",
    )
    .unwrap();
    let inner_chk = run_rift(
        "check policy inner boundary",
        &["check", "--policy", "inner/app.rift"],
        &nested,
    );
    assert!(
        inner_chk.status.success(),
        "inner project with its own .rift/ must not inherit outer policy:\n{}{}",
        String::from_utf8_lossy(&inner_chk.stdout),
        String::from_utf8_lossy(&inner_chk.stderr)
    );

    // 2b. Populated global `~/.rift/store` cache must NOT become a project root, and
    //     independent package roots (`rift.json`) must be recognized as separate boundaries.
    let fake_home = TestDir::new("audit_global_cache_boundary");
    std::fs::create_dir_all(fake_home.join(".rift/store/abc123")).unwrap();
    let pkg_a = fake_home.join("work/pkg_a");
    let pkg_b = fake_home.join("work/pkg_b");
    std::fs::create_dir_all(&pkg_a).unwrap();
    std::fs::create_dir_all(&pkg_b).unwrap();
    std::fs::write(
        pkg_a.join("rift.json"),
        r#"{"name":"pkg-a","version":"0.1.0"}"#,
    )
    .unwrap();
    std::fs::write(
        pkg_b.join("rift.json"),
        r#"{"name":"pkg-b","version":"0.1.0"}"#,
    )
    .unwrap();
    std::fs::write(
        pkg_a.join("a.rift"),
        "module a\n\nfunction fa() -> I64 {\n  return 1\n}\n",
    )
    .unwrap();
    std::fs::write(
        pkg_b.join("b.rift"),
        "module b\n\nfunction fb() -> I64 {\n  return 2\n}\n",
    )
    .unwrap();
    let ver_pkg = common::bounded("verify pkg with global cache", || {
        Command::new(rift_bin())
            .args(["verify", "--json", pkg_a.to_str().unwrap()])
            .env("HOME", &*fake_home)
            .env_remove("RIFT_STORE_DIR")
            .current_dir(&*fake_home)
            .output()
            .unwrap()
    });
    assert!(
        ver_pkg.status.success(),
        "verify pkg_a failed:\n{}{}",
        String::from_utf8_lossy(&ver_pkg.stdout),
        String::from_utf8_lossy(&ver_pkg.stderr)
    );
    let ver_pkg_json: Json = json::parse(&String::from_utf8(ver_pkg.stdout).unwrap()).unwrap();
    let canon_pkg_a = pkg_a.canonicalize().unwrap();
    let reported_root = match ver_pkg_json.get("root") {
        Some(Json::Str(s)) => PathBuf::from(s).canonicalize().unwrap(),
        other => panic!("expected root string, got {other:?}"),
    };
    assert_eq!(
        reported_root, canon_pkg_a,
        "global ~/.rift/store must not hijack package root"
    );
    let multi_pkg = common::bounded("check policy two pkgs with global cache", || {
        Command::new(rift_bin())
            .args([
                "check",
                "--policy",
                pkg_a.to_str().unwrap(),
                pkg_b.to_str().unwrap(),
            ])
            .env("HOME", &*fake_home)
            .env_remove("RIFT_STORE_DIR")
            .current_dir(&*fake_home)
            .output()
            .unwrap()
    });
    assert!(
        !multi_pkg.status.success(),
        "two independent rift.json package roots must fail multi-root check"
    );
    assert!(
        String::from_utf8_lossy(&multi_pkg.stderr).contains("multiple project roots"),
        "expected multiple project roots error, got:\n{}",
        String::from_utf8_lossy(&multi_pkg.stderr)
    );

    // Same check with NO manifests and a custom RIFT_STORE_DIR override: cache-only
    // `$HOME/.rift` must still be excluded so two plain directories are never collapsed
    // into `$HOME`.
    let plain_a = fake_home.join("work/plain_a");
    let plain_b = fake_home.join("work/plain_b");
    let alt_store = fake_home.join("alt_store");
    std::fs::create_dir_all(&plain_a).unwrap();
    std::fs::create_dir_all(&plain_b).unwrap();
    std::fs::create_dir_all(&alt_store).unwrap();
    std::fs::write(
        plain_a.join("a.rift"),
        "module pa\n\nfunction fa() -> I64 {\n  return 1\n}\n",
    )
    .unwrap();
    std::fs::write(
        plain_b.join("b.rift"),
        "module pb\n\nfunction fb() -> I64 {\n  return 2\n}\n",
    )
    .unwrap();
    let multi_plain = common::bounded("check policy plain dirs with custom RIFT_STORE_DIR", || {
        Command::new(rift_bin())
            .args([
                "check",
                "--policy",
                plain_a.to_str().unwrap(),
                plain_b.to_str().unwrap(),
            ])
            .env("HOME", &*fake_home)
            .env("RIFT_STORE_DIR", &alt_store)
            .current_dir(&*fake_home)
            .output()
            .unwrap()
    });
    assert!(
        !multi_plain.status.success(),
        "two manifest-less dirs under $HOME/.rift with custom RIFT_STORE_DIR must fail multi-root check"
    );
    assert!(
        String::from_utf8_lossy(&multi_plain.stderr).contains("multiple project roots"),
        "expected multiple project roots error with custom RIFT_STORE_DIR, got:\n{}",
        String::from_utf8_lossy(&multi_plain.stderr)
    );

    // 3. `block_unproved_laws` in `Project::transact` must fail closed when a type error
    //    OR a syntax error makes a declared law undecided (even when `reject_new_errors` is false).
    let law_dir = TestDir::new("audit_undecided_law_gate");
    std::fs::create_dir_all(law_dir.join(".rift")).unwrap();
    std::fs::write(
        law_dir.join(".rift/policy.json"),
        r#"{"block_unproved_laws": true}"#,
    )
    .unwrap();
    std::fs::write(
        law_dir.join("m.rift"),
        "module m\n\nfunction helper(x: I64) -> I64 {\n  return x\n}\n\nlaw id_law(x: I64) {\n  return helper(x) == x\n}\n",
    )
    .unwrap();
    let mut law_proj = Project::load(&law_dir, 1).unwrap();
    let snap0 = law_proj.snapshot;
    let rev = law_proj.revision("m.helper").unwrap();
    let tx = law_proj
        .transact(
            vec![Op::Replace {
                symbol: "m.helper".into(),
                text: "function helper(x: I64) -> I64 {\n  return \"bad\"\n}".into(),
                expected: rev,
            }],
            &TxOptions {
                reject_new_errors: false,
                ..TxOptions::default()
            },
        )
        .unwrap();
    assert!(
        tx.reason
            .as_deref()
            .is_some_and(|r| r.contains("could not be proved")),
        "block_unproved_laws must reject undecided laws when errors prevent proof, got: {:?}",
        tx.reason
    );
    assert_eq!(law_proj.snapshot, snap0);

    // 3b. Syntax-invalid law (`e.parsed == None`, header retains `Shape::Law`) must also fail closed.
    let law_rev = law_proj.revision("m.id_law").unwrap();
    let tx_syn = law_proj
        .transact(
            vec![Op::Replace {
                symbol: "m.id_law".into(),
                text: "law id_law(x: I64) {\n  return x ==\n}".into(),
                expected: law_rev,
            }],
            &TxOptions {
                reject_new_errors: false,
                ..TxOptions::default()
            },
        )
        .unwrap();
    assert!(
        tx_syn
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("could not be proved")),
        "block_unproved_laws must reject syntax-invalid laws, got: {:?}",
        tx_syn.reason
    );
    assert_eq!(law_proj.snapshot, snap0);

    // 4. `NOT_ANALYSED` discloses `array_*` bounds/shape checks.
    let chk_out = run_rift("check not analysed", &["check", "inner/app.rift"], &nested);
    let out_text = String::from_utf8_lossy(&chk_out.stdout);
    assert!(
        out_text.contains("array_*"),
        "not_analysed line must disclose array_* checks:\n{out_text}"
    );
}

#[test]
fn crash_safe_store_recovers_from_torn_utf8_primary_snapshot_and_repeated_compaction() {
    let dir = TestDir::new("audit_crash_store_torn_utf8");
    let store_src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("bench/tasks/build-crash-safe-store/solution/rift");

    // Write valid snapshot.json.tmp alongside torn invalid-UTF-8 snapshot.json + newer WAL entry.
    std::fs::write(
        dir.join("snapshot.json"),
        b"{\"schema_version\":2,\"seq\":1,\xff\xfe",
    )
    .unwrap();
    std::fs::write(
        dir.join("snapshot.json.tmp"),
        "{\"records\":[{\"archived\":false,\"id\":\"d1\",\"tags\":[\"ok\"],\"title\":\"From Tmp\",\"v\":2}],\"schema_version\":2,\"seq\":1}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("wal.log"),
        "{\"seq\":2,\"op\":\"put\",\"id\":\"d2\",\"title\":\"From Wal\",\"tags\":[\"w\"]}\n",
    )
    .unwrap();

    let list1 = common::bounded("crash store list torn utf8", || {
        Command::new(rift_bin())
            .args([
                "run",
                store_src.to_str().unwrap(),
                "--",
                "--dir",
                dir.to_str().unwrap(),
                "list",
            ])
            .output()
            .unwrap()
    });
    assert!(
        list1.status.success(),
        "list failed on torn UTF-8 primary snapshot: stdout={} stderr={}",
        String::from_utf8_lossy(&list1.stdout),
        String::from_utf8_lossy(&list1.stderr)
    );
    let s1 = String::from_utf8_lossy(&list1.stdout);
    assert!(
        s1.contains("d1|From Tmp|ok") && s1.contains("d2|From Wal|w"),
        "{s1}"
    );

    // Compacting after torn primary snapshot must repair primary snapshot cleanly and persist across restarts.
    let cmp = common::bounded("crash store compact after torn", || {
        Command::new(rift_bin())
            .args([
                "run",
                store_src.to_str().unwrap(),
                "--",
                "--dir",
                dir.to_str().unwrap(),
                "compact",
            ])
            .output()
            .unwrap()
    });
    assert!(
        cmp.status.success(),
        "compact failed: stdout={} stderr={}",
        String::from_utf8_lossy(&cmp.stdout),
        String::from_utf8_lossy(&cmp.stderr)
    );
    assert!(
        !dir.join("snapshot.json.tmp").exists(),
        "compact should clean up snapshot.json.tmp"
    );

    let list2 = common::bounded("crash store list after compact", || {
        Command::new(rift_bin())
            .args([
                "run",
                store_src.to_str().unwrap(),
                "--",
                "--dir",
                dir.to_str().unwrap(),
                "list",
            ])
            .output()
            .unwrap()
    });
    assert!(list2.status.success());
    let s2 = String::from_utf8_lossy(&list2.stdout);
    assert!(
        s2.contains("d1|From Tmp|ok") && s2.contains("d2|From Wal|w"),
        "{s2}"
    );

    // Also test Astra's adversarial case: torn UTF-8 primary snapshot + valid tmp snapshot,
    // then `snapshot.json.tmp` becomes unreadable BEFORE `write_snapshot` runs. Because
    // `State.recovered_tmp_raw` holds the validated copy in memory, `write_snapshot` repairs
    // `snapshot.json` without rereading `snapshot.json.tmp` and preserves all data.
    let dir2 = TestDir::new("audit_crash_store_no_reread_tmp");
    std::fs::write(
        dir2.join("snapshot.json"),
        b"{\"schema_version\":2,\"seq\":1,\xff\xfe",
    )
    .unwrap();
    std::fs::write(
        dir2.join("snapshot.json.tmp"),
        "{\"records\":[{\"archived\":false,\"id\":\"d1\",\"tags\":[\"ok\"],\"title\":\"From Tmp\",\"v\":2}],\"schema_version\":2,\"seq\":1}\n",
    )
    .unwrap();
    let harness_src = dir2.join("harness.rift");
    std::fs::write(
        &harness_src,
        format!(
            r#"module harness

import store

function main() -> Result<Unit, Text>
effects {{ fs, io }}
{{
  const d = {:?}
  const st = store.load_state(d)?
  // Destroy snapshot.json.tmp after load_state so any reread inside write_snapshot would fail.
  file_write(d + "/snapshot.json.tmp", "CORRUPT_AFTER_LOAD")?
  const _ = store.write_snapshot(d, st)?
  const lines = store.run_cmd(d, ["list"])?
  for line in lines {{
    print(line)
  }}
  return Ok(())
}}
"#,
            dir2.to_str().unwrap()
        ),
    )
    .unwrap();
    let store_only = store_src.join("store.rift");
    let run_h = common::bounded("crash store no reread tmp", || {
        Command::new(rift_bin())
            .args([
                "run",
                "--entry",
                "harness.main",
                store_only.to_str().unwrap(),
                harness_src.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        run_h.status.success(),
        "no-reread repair harness failed: stdout={} stderr={}",
        String::from_utf8_lossy(&run_h.stdout),
        String::from_utf8_lossy(&run_h.stderr)
    );
    let hs = String::from_utf8_lossy(&run_h.stdout);
    assert!(hs.contains("d1|From Tmp|ok"), "{hs}");
}

mod common;

use std::path::Path;
use std::process::{Command, Output};

use common::TestDir;

const GOOD: &str = "module app\n\nfunction main() -> Unit\neffects { io }\n{\n  print(\"hi\")\n}\n";
const BAD_LAYOUT: &str =
    "module app\n\nfunction main() -> Unit\neffects { io }\n{\n      print(\"hi\")\n}\n";
const ARGS_PROGRAM: &str = "module app\n\nfunction main() -> Unit\neffects { io, env }\n{\n  print(text_join(program_args(), \",\"))\n}\n";

fn project(name: &str, source: &str) -> TestDir {
    TestDir::with_files(&format!("cli_flags_{name}"), &[("app.rift", source)])
}

/// Runs `rift ARGS... DIR`.
fn rift(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(args)
        .arg(dir)
        .output()
        .unwrap()
}

#[test]
fn an_unknown_flag_is_an_error() {
    let dir = project("unknown_flag", GOOD);
    let out = rift(&dir, &["check", "--jsn"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--jsn"));
    assert!(out.stdout.is_empty());
}

#[test]
fn fmt_with_an_unknown_flag_changes_nothing() {
    let dir = project("fmt_unknown", BAD_LAYOUT);
    let out = rift(&dir, &["fmt", "--chek"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        std::fs::read_to_string(dir.join("app.rift")).unwrap(),
        BAD_LAYOUT
    );
}

#[test]
fn help_after_a_command_prints_usage_and_changes_nothing() {
    let dir = project("fmt_help", BAD_LAYOUT);
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["fmt", "--help"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("Usage: rift"));
    assert_eq!(
        std::fs::read_to_string(dir.join("app.rift")).unwrap(),
        BAD_LAYOUT
    );
}

#[test]
fn known_flags_still_work() {
    let dir = project("known_flags", GOOD);
    let out = rift(&dir, &["check", "--json"]);
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("{\"version\":1,"));
    let out = rift(&dir, &["fmt", "--check"]);
    assert_eq!(out.status.code(), Some(0));
    let out = rift(&dir, &["run"]);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "hi\n");
}

#[test]
fn flags_after_a_bare_dash_dash_go_to_the_program() {
    let dir = project("bare_dash_dash", ARGS_PROGRAM);
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("run")
        .arg(&dir)
        .args(["--", "--jsn", "x"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "--jsn,x\n");
}

#[test]
fn a_flag_that_needs_a_value_says_so() {
    let dir = project("needs_value", GOOD);
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("run")
        .arg(&dir)
        .arg("--entry")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--entry needs a value"));
}

#[test]
fn rift_skill_prints_and_installs_version_matched_skill() {
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("skill")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.starts_with("---\nname: rift\n"));
    assert!(stdout.contains(&format!("rift {}", rift::VERSION)));

    let dir = TestDir::new("cli_skill_install");
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["skill", "--install"])
        .arg(&*dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let installed = std::fs::read_to_string(dir.join(".agents/skills/rift/SKILL.md")).unwrap();
    assert_eq!(installed, stdout);

    let brief = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["guide", "--brief"])
        .output()
        .unwrap();
    assert_eq!(brief.status.code(), Some(0));
    let brief_text = String::from_utf8(brief.stdout).unwrap();
    assert!(brief_text.starts_with("# Rift Brief Agent Guide"));
    assert!(
        brief_text.len() < 15_000,
        "brief guide too large: {}",
        brief_text.len()
    );
}

#[test]
fn rift_fix_applies_unambiguous_repairs_and_supports_dry_run_and_json() {
    // Missing `effects { io }` emits EFF001 with one unambiguous repair.
    let broken = "module app\n\nfunction main() -> Unit {\n  print(\"hi\")\n}\n";
    let dir = project("fix_eff", broken);

    // Dry run reports the repair without editing the file.
    let out = rift(&dir, &["fix", "--dry-run", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    let dry = String::from_utf8(out.stdout).unwrap();
    assert!(dry.contains("\"dry_run\":true"), "{dry}");
    assert!(dry.contains("\"applied\":1"), "{dry}");
    assert!(dry.contains("\"code\":\"EFF001\""), "{dry}");
    assert_eq!(
        std::fs::read_to_string(dir.join("app.rift")).unwrap(),
        broken
    );

    // Applying `rift fix --json` fixes the file cleanly so `rift check` passes.
    let out = rift(&dir, &["fix", "--json"]);
    assert_eq!(out.status.code(), Some(0));
    let res = String::from_utf8(out.stdout).unwrap();
    assert!(res.contains("\"applied\":1"), "{res}");
    assert!(res.contains("\"remaining_errors\":0"), "{res}");

    let check = rift(&dir, &["check"]);
    assert_eq!(check.status.code(), Some(0));
}

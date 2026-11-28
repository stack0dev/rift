//! Tests for Phase 5c content-addressed packages (`rift pkg`):
//! - Pure SHA-256 vectors
//! - `rift pkg init`, `add`, `sync`, `audit`, `upgrade`, `gc`
//! - Fail-closed tamper detection on `.rift/store/<sha256>/`
//! - Signature-derived authority diffs blocking escalation unless `--allow-new-authority`
//! - Automatic loading of locked packages by `rift check`, `rift run`, and `rift build --aot-c`

mod common;

use std::path::PathBuf;
use std::process::Command;

fn rift_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_rift"))
}

#[test]
fn sha256_matches_fips_test_vectors() {
    assert_eq!(
        rift::pkg::sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        rift::pkg::sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn pkg_lifecycle_audit_tamper_detection_authority_diff_and_gc() {
    let dir = common::TestDir::new("pkg-lifecycle");
    let lib_dir = dir.join("mathlib");
    let app_dir = dir.join("app");
    std::fs::create_dir_all(&lib_dir).unwrap();
    std::fs::create_dir_all(&app_dir).unwrap();

    // v1 of mathlib: completely pure (zero effects).
    std::fs::write(
        lib_dir.join("mathlib.rift"),
        r#"module mathlib

function double(n: I64) -> I64
{
  return n * 2
}
"#,
    )
    .unwrap();

    // App imports `mathlib` from locked package.
    std::fs::write(
        app_dir.join("main.rift"),
        r#"module main
import mathlib

function main() -> Unit
effects { io }
{
  print(text_of_int(mathlib.double(21)))
}
"#,
    )
    .unwrap();

    // 1. init + add
    let init = Command::new(rift_bin())
        .args([
            "pkg",
            "init",
            app_dir.to_str().unwrap(),
            "--name",
            "demo_app",
        ])
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );

    let add = Command::new(rift_bin())
        .args([
            "pkg",
            "add",
            "mathlib",
            "../mathlib",
            app_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );
    let add_out = String::from_utf8(add.stdout).unwrap();
    assert!(add_out.contains("authority: pure"), "{add_out}");

    // 2. `rift check`, `rift run`, and `rift build --aot-c` automatically load locked packages.
    let run = Command::new(rift_bin())
        .args(["run", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8(run.stdout).unwrap(), "42\n");

    let aot_bin = dir.join("demo_aot");
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--aot-c",
            app_dir.to_str().unwrap(),
            "-o",
            aot_bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let aot_run = Command::new(&aot_bin).output().unwrap();
    assert!(aot_run.status.success());
    assert_eq!(String::from_utf8(aot_run.stdout).unwrap(), "42\n");

    // 3. `rift pkg audit --json` reports pure authority.
    let audit1 = Command::new(rift_bin())
        .args(["pkg", "audit", app_dir.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(audit1.status.success());
    let audit1_str = String::from_utf8(audit1.stdout).unwrap();
    assert!(audit1_str.contains("\"effects\":[]"), "{audit1_str}");

    // 4. Tamper with `.rift/store/<sha256>/mathlib.rift`: `rift run` MUST fail closed!
    let lock_v1 = rift::pkg::read_lockfile(&app_dir).unwrap();
    let hex_v1 = lock_v1.packages[0].hash.strip_prefix("sha256:").unwrap();
    let stored_file = app_dir
        .join(".rift")
        .join("store")
        .join(hex_v1)
        .join("mathlib.rift");
    let orig_stored = std::fs::read_to_string(&stored_file).unwrap();
    std::fs::write(&stored_file, orig_stored.replace("n * 2", "n * 9")).unwrap();
    let tampered = Command::new(rift_bin())
        .args(["run", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!tampered.status.success());
    let tamper_err = String::from_utf8_lossy(&tampered.stderr);
    assert!(
        tamper_err.contains("content-hash verification failed"),
        "{tamper_err}"
    );
    // Restore untampered store file.
    std::fs::write(&stored_file, orig_stored).unwrap();

    // 5. Pure upgrade (no new effects): commits automatically.
    std::fs::write(
        lib_dir.join("mathlib.rift"),
        r#"module mathlib

function double(n: I64) -> I64
{
  return n + n
}
"#,
    )
    .unwrap();
    let up_pure = Command::new(rift_bin())
        .args(["pkg", "upgrade", "mathlib", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        up_pure.status.success(),
        "{}",
        String::from_utf8_lossy(&up_pure.stderr)
    );
    let lock_v2 = rift::pkg::read_lockfile(&app_dir).unwrap();
    assert_ne!(lock_v1.packages[0].hash, lock_v2.packages[0].hash);

    // 6. Store GC removes the old v1 store directory and keeps v2.
    let gc = Command::new(rift_bin())
        .args(["pkg", "gc", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(gc.status.success());
    assert!(String::from_utf8(gc.stdout).unwrap().contains("removed 1"));
    assert!(!app_dir.join(".rift").join("store").join(hex_v1).exists());

    // 7. Authority-escalating upgrade (adds `ffi` + `extern "C"`): BLOCKED by default!
    std::fs::write(
        lib_dir.join("mathlib.rift"),
        r#"module mathlib

extern "C" "libm" function sin(x: F64) -> F64
effects { ffi }

function double(n: I64) -> I64
{
  return n + n
}
"#,
    )
    .unwrap();
    let up_blocked = Command::new(rift_bin())
        .args([
            "pkg",
            "upgrade",
            "mathlib",
            app_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!up_blocked.status.success());
    let blocked_json = String::from_utf8(up_blocked.stdout).unwrap();
    assert!(
        blocked_json.contains("\"committed\":false"),
        "{blocked_json}"
    );
    assert!(
        blocked_json.contains("\"added_effects\":[\"ffi\"]"),
        "{blocked_json}"
    );
    assert!(
        blocked_json.contains("\"added_extern_c\":[\"libm:sin\"]"),
        "{blocked_json}"
    );
    // Lockfile must remain unchanged at v2!
    assert_eq!(
        rift::pkg::read_lockfile(&app_dir).unwrap().packages[0].hash,
        lock_v2.packages[0].hash
    );

    // 8. Re-running with `--allow-new-authority` accepts the escalation and records it.
    let up_allow = Command::new(rift_bin())
        .args([
            "pkg",
            "upgrade",
            "mathlib",
            app_dir.to_str().unwrap(),
            "--allow-new-authority",
        ])
        .output()
        .unwrap();
    assert!(
        up_allow.status.success(),
        "{}",
        String::from_utf8_lossy(&up_allow.stderr)
    );
    let lock_v3 = rift::pkg::read_lockfile(&app_dir).unwrap();
    assert_eq!(lock_v3.packages[0].effects, vec!["ffi".to_string()]);
    assert_eq!(lock_v3.packages[0].extern_c, vec!["libm:sin".to_string()]);
}

#[test]
fn project_and_mcp_tools_load_locked_packages_read_only_and_reload_on_upgrade() {
    let dir = common::TestDir::new("pkg-mcp");
    let lib_dir = dir.join("calc");
    let app_dir = dir.join("app");
    std::fs::create_dir_all(&lib_dir).unwrap();
    std::fs::create_dir_all(&app_dir).unwrap();

    std::fs::write(
        lib_dir.join("calc.rift"),
        r#"module calc

function triple(n: I64) -> I64
{
  return n * 3
}
"#,
    )
    .unwrap();
    std::fs::write(
        app_dir.join("main.rift"),
        r#"module main
import calc

function answer() -> I64
example answer() == 21
{
  return calc.triple(7)
}
"#,
    )
    .unwrap();

    assert!(
        Command::new(rift_bin())
            .args(["pkg", "init", app_dir.to_str().unwrap()])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new(rift_bin())
            .args(["pkg", "add", "calc", "../calc", app_dir.to_str().unwrap()])
            .status()
            .unwrap()
            .success()
    );

    // 1. Project::load resolves imports from `.rift/store/<sha256>/` and passes examples.
    let mut proj = rift::project::Project::load(&app_dir, 1).unwrap();
    assert!(
        proj.errors().is_empty(),
        "unexpected errors: {:?}",
        proj.errors()
    );

    // 2. `rift_status` includes `packages` with name, hash, and pure authority.
    let status = rift::tools::call(
        &mut proj,
        "rift_status",
        &rift::json::Json::Object(vec![]),
        "test",
    )
    .unwrap()
    .to_string();
    assert!(status.contains("\"packages\":[{"), "{status}");
    assert!(status.contains("\"name\":\"calc\""), "{status}");
    assert!(status.contains("\"effects\":[]"), "{status}");

    // 3. `rift_edit` refuses to modify a locked package symbol or write into `.rift/store/`.
    let bad_edit = rift::json::parse(
        r#"{"changes":[{"op":"replace","symbol":"calc.triple","expected_revision":0,"text":"function triple(n: I64) -> I64 { return n * 4 }"}]}"#,
    )
    .unwrap();
    let edit_err = rift::tools::call(&mut proj, "rift_edit", &bad_edit, "test").unwrap_err();
    assert!(
        edit_err.contains("locked package"),
        "expected read-only rejection, got: {edit_err}"
    );
    let bad_write = rift::json::parse(
        r#"{"changes":[{"op":"write_file","file":".rift/store/evil/calc.rift","text":"module calc\n"}]}"#,
    )
    .unwrap();
    let write_err = rift::tools::call(&mut proj, "rift_edit", &bad_write, "test").unwrap_err();
    assert!(
        write_err.contains("locked package"),
        "expected write_file rejection, got: {write_err}"
    );

    // 4. Upgrading the package on disk causes `Project::sync` to reload automatically.
    std::fs::write(
        lib_dir.join("calc.rift"),
        r#"module calc

function triple(n: I64) -> I64
{
  return n + n + n + 1
}
"#,
    )
    .unwrap();
    assert!(
        Command::new(rift_bin())
            .args(["pkg", "upgrade", "calc", app_dir.to_str().unwrap()])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        proj.sync().unwrap(),
        "sync should detect rift.lock change and rebuild"
    );
    // Now `example answer() == 21` should fail (returns 22).
    let status2 = rift::tools::call(
        &mut proj,
        "rift_status",
        &rift::json::Json::Object(vec![]),
        "test",
    )
    .unwrap()
    .to_string();
    assert!(status2.contains("\"failed\":1"), "{status2}");
}

fn git_in(dir: &std::path::Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Rift Test")
        .env("GIT_AUTHOR_EMAIL", "test@rift.local")
        .env("GIT_COMMITTER_NAME", "Rift Test")
        .env("GIT_COMMITTER_EMAIL", "test@rift.local")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn git_package_pins_commit_and_hash_rehydrates_pinned_rev_on_sync_and_gates_authority_on_upgrade() {
    let dir = common::TestDir::new("pkg-git");
    let repo_dir = dir.join("gitlib");
    let app_dir = dir.join("app");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::create_dir_all(&app_dir).unwrap();

    // Initialize local git repo with v1 (pure) + a non-rift script file that must never enter store.
    git_in(&repo_dir, &["init", "-b", "main"]);
    std::fs::write(
        repo_dir.join("gitlib.rift"),
        r#"module gitlib

function bump(n: I64) -> I64
{
  return n + 10
}
"#,
    )
    .unwrap();
    std::fs::write(repo_dir.join("install.sh"), "#!/bin/sh\nexit 99\n").unwrap();
    git_in(&repo_dir, &["add", "."]);
    git_in(&repo_dir, &["commit", "-m", "v1"]);

    std::fs::write(
        app_dir.join("main.rift"),
        r#"module main
import gitlib

function main() -> Unit
effects { io }
{
  print(text_of_int(gitlib.bump(5)))
}
"#,
    )
    .unwrap();

    let git_url = format!(
        "git+file://{}",
        repo_dir.to_str().unwrap().replace('\\', "/")
    );
    let add = Command::new(rift_bin())
        .args([
            "pkg",
            "add",
            "gitlib",
            &git_url,
            app_dir.to_str().unwrap(),
            "--rev",
            "main",
        ])
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "pkg add git failed: {}",
        String::from_utf8_lossy(&add.stderr)
    );
    let lock_v1 = rift::pkg::read_lockfile(&app_dir).unwrap();
    let rev_v1 = lock_v1.packages[0].rev.clone().expect("git rev pinned");
    assert_eq!(rev_v1.len(), 40);
    // Only `.rift` files enter `.rift/store/` (never `install.sh`).
    let hex_v1 = lock_v1.packages[0].hash.strip_prefix("sha256:").unwrap();
    assert!(
        !app_dir
            .join(".rift/store")
            .join(hex_v1)
            .join("install.sh")
            .exists()
    );

    let run1 = Command::new(rift_bin())
        .args(["run", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(run1.status.success());
    assert_eq!(String::from_utf8(run1.stdout).unwrap(), "15\n");

    // Advance upstream `main` to v2 (still pure), wipe `.rift/store/`, and run `rift pkg sync`.
    // Sync MUST fetch pinned `rev_v1` (NOT v2!) and verify SHA-256 matches `lock_v1`.
    std::fs::write(
        repo_dir.join("gitlib.rift"),
        r#"module gitlib

function bump(n: I64) -> I64
{
  return n + 100
}
"#,
    )
    .unwrap();
    git_in(&repo_dir, &["add", "gitlib.rift"]);
    git_in(&repo_dir, &["commit", "-m", "v2"]);

    std::fs::remove_dir_all(app_dir.join(".rift/store")).unwrap();
    let sync = Command::new(rift_bin())
        .args(["pkg", "sync", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        sync.status.success(),
        "pkg sync git failed: {}",
        String::from_utf8_lossy(&sync.stderr)
    );
    let run_pinned = Command::new(rift_bin())
        .args(["run", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(run_pinned.stdout).unwrap(), "15\n");

    // `rift pkg upgrade gitlib` advances to v2 cleanly (pure -> pure).
    let up2 = Command::new(rift_bin())
        .args(["pkg", "upgrade", "gitlib", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        up2.status.success(),
        "pkg upgrade v2 failed: {}",
        String::from_utf8_lossy(&up2.stderr)
    );
    let run2 = Command::new(rift_bin())
        .args(["run", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(run2.stdout).unwrap(), "105\n");

    // Commit v3 adding `extern "C"`: upgrade MUST be blocked until `--allow-new-authority`.
    std::fs::write(
        repo_dir.join("gitlib.rift"),
        r#"module gitlib

extern "C" "libm" function cos(x: F64) -> F64
effects { ffi }

function bump(n: I64) -> I64
{
  return n + 200
}
"#,
    )
    .unwrap();
    git_in(&repo_dir, &["add", "gitlib.rift"]);
    git_in(&repo_dir, &["commit", "-m", "v3-ffi"]);

    let up3_blocked = Command::new(rift_bin())
        .args(["pkg", "upgrade", "gitlib", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!up3_blocked.status.success());

    let up3_allow = Command::new(rift_bin())
        .args([
            "pkg",
            "upgrade",
            "gitlib",
            app_dir.to_str().unwrap(),
            "--allow-new-authority",
        ])
        .output()
        .unwrap();
    assert!(up3_allow.status.success());
    let lock_v3 = rift::pkg::read_lockfile(&app_dir).unwrap();
    assert_eq!(lock_v3.packages[0].effects, vec!["ffi".to_string()]);
    assert_eq!(lock_v3.packages[0].extern_c, vec!["libm:cos".to_string()]);
}

#[test]
fn pkg_list_remove_update_and_dry_run_lifecycle() {
    let dir = common::TestDir::new("pkg-list-rm");
    let lib_dir = dir.join("util");
    let app_dir = dir.join("app");
    std::fs::create_dir_all(&lib_dir).unwrap();
    std::fs::create_dir_all(&app_dir).unwrap();

    std::fs::write(
        lib_dir.join("util.rift"),
        r#"module util

function inc(x: I64) -> I64 {
  return x + 1
}
"#,
    )
    .unwrap();
    std::fs::write(
        app_dir.join("main.rift"),
        r#"module main
import util

function main() -> Unit
effects { io }
{
  print(text_of_int(util.inc(9)))
}
"#,
    )
    .unwrap();

    assert!(
        Command::new(rift_bin())
            .args(["pkg", "add", "util", "../util", app_dir.to_str().unwrap()])
            .status()
            .unwrap()
            .success()
    );

    // 1. `rift pkg list` (text + --json) shows locked package, store presence, and pure authority.
    let list_txt = Command::new(rift_bin())
        .args(["pkg", "list", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(list_txt.status.success());
    let txt = String::from_utf8(list_txt.stdout).unwrap();
    assert!(txt.contains("util: ../util"), "{txt}");
    assert!(txt.contains("[pure]"), "{txt}");

    let list_json = Command::new(rift_bin())
        .args(["pkg", "list", app_dir.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(list_json.status.success());
    let js = String::from_utf8(list_json.stdout).unwrap();
    assert!(js.contains("\"name\":\"util\""), "{js}");
    assert!(js.contains("\"stored\":true"), "{js}");

    let lock_v1 = rift::pkg::read_lockfile(&app_dir).unwrap();
    let hex_v1 = lock_v1.packages[0]
        .hash
        .strip_prefix("sha256:")
        .unwrap()
        .to_string();

    // 2. Edit dependency and preview with `rift pkg update --dry-run --json`: MUST NOT modify lockfile!
    std::fs::write(
        lib_dir.join("util.rift"),
        r#"module util

function inc(x: I64) -> I64 {
  return x + 10
}
"#,
    )
    .unwrap();
    let dry = Command::new(rift_bin())
        .args([
            "pkg",
            "update",
            "util",
            app_dir.to_str().unwrap(),
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let dry_out = String::from_utf8(dry.stdout).unwrap();
    assert!(dry_out.contains("\"dry_run\":true"), "{dry_out}");
    assert!(dry_out.contains("\"committed\":false"), "{dry_out}");
    assert!(dry_out.contains("\"changed\":true"), "{dry_out}");
    assert_eq!(
        rift::pkg::read_lockfile(&app_dir).unwrap().packages[0].hash,
        lock_v1.packages[0].hash
    );

    // 3. Apply via `rift pkg update` (alias of `upgrade`).
    let upd = Command::new(rift_bin())
        .args(["pkg", "update", "util", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        upd.status.success(),
        "{}",
        String::from_utf8_lossy(&upd.stderr)
    );
    let lock_v2 = rift::pkg::read_lockfile(&app_dir).unwrap();
    assert_ne!(lock_v2.packages[0].hash, lock_v1.packages[0].hash);
    let hex_v2 = lock_v2.packages[0]
        .hash
        .strip_prefix("sha256:")
        .unwrap()
        .to_string();

    // 4. `rift pkg remove util --gc` removes from rift.json & rift.lock and prunes both store entries.
    let rm = Command::new(rift_bin())
        .args(["pkg", "remove", "util", app_dir.to_str().unwrap(), "--gc"])
        .output()
        .unwrap();
    assert!(
        rm.status.success(),
        "{}",
        String::from_utf8_lossy(&rm.stderr)
    );
    let rm_out = String::from_utf8(rm.stdout).unwrap();
    assert!(rm_out.contains("removed `util`"), "{rm_out}");
    assert!(rm_out.contains("pruned 2"), "{rm_out}");
    assert!(
        rift::pkg::read_manifest(&app_dir)
            .unwrap()
            .dependencies
            .is_empty()
    );
    assert!(
        rift::pkg::read_lockfile(&app_dir)
            .unwrap()
            .packages
            .is_empty()
    );
    assert!(!app_dir.join(".rift").join("store").join(&hex_v1).exists());
    assert!(!app_dir.join(".rift").join("store").join(&hex_v2).exists());

    // 5. Removing again fails cleanly, and `rift pkg list` reports empty.
    let rm_again = Command::new(rift_bin())
        .args(["pkg", "remove", "util", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!rm_again.status.success());
    let list_empty = Command::new(rift_bin())
        .args(["pkg", "list", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(list_empty.status.success());
    assert_eq!(
        String::from_utf8(list_empty.stdout).unwrap().trim(),
        "no packages"
    );
}

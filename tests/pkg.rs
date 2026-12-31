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
        rift::crypto::sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        rift::crypto::sha256_hex(b"abc"),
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
    assert_eq!(
        String::from_utf8(aot_run.stdout)
            .unwrap()
            .replace("\r\n", "\n"),
        "42\n"
    );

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

#[test]
fn pkg_ed25519_keygen_sign_verify_and_key_pinned_add() {
    let root = common::TestDir::new("pkg-ed25519");
    let keys_a = root.join("keys_a");
    let keys_b = root.join("keys_b");
    let pkg_dir = root.join("signed_lib");
    let app_dir = root.join("app");
    std::fs::create_dir_all(&pkg_dir).unwrap();
    std::fs::create_dir_all(&app_dir).unwrap();
    std::fs::write(
        pkg_dir.join("lib.rift"),
        "module signed_lib\n\nfunction answer() -> I64 {\n  return 42\n}\n",
    )
    .unwrap();

    // 1. Generate two independent Ed25519 keypairs.
    let kg_a = Command::new(rift_bin())
        .args(["pkg", "keygen", keys_a.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        kg_a.status.success(),
        "{}",
        String::from_utf8_lossy(&kg_a.stderr)
    );
    let kg_b = Command::new(rift_bin())
        .args(["pkg", "keygen", keys_b.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(kg_b.status.success());

    let key_a = keys_a.join("rift-signing.key");
    let pub_a = keys_a.join("rift-signing.pub");
    let pub_b = keys_b.join("rift-signing.pub");

    // 2. Adding with `--key` before signing must fail closed.
    let add_unsigned = Command::new(rift_bin())
        .args([
            "pkg",
            "add",
            "signed_lib",
            pkg_dir.to_str().unwrap(),
            app_dir.to_str().unwrap(),
            "--key",
            pub_a.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!add_unsigned.status.success());
    assert!(
        String::from_utf8_lossy(&add_unsigned.stderr).contains("missing `rift.sig`"),
        "{}",
        String::from_utf8_lossy(&add_unsigned.stderr)
    );

    // 3. Sign package with key A and verify with pub A (succeeds) and pub B (fails).
    let sign = Command::new(rift_bin())
        .args([
            "pkg",
            "sign",
            pkg_dir.to_str().unwrap(),
            "--key",
            key_a.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        sign.status.success(),
        "{}",
        String::from_utf8_lossy(&sign.stderr)
    );
    assert!(pkg_dir.join("rift.sig").is_file());

    let ver_ok = Command::new(rift_bin())
        .args([
            "pkg",
            "verify",
            pkg_dir.to_str().unwrap(),
            "--key",
            pub_a.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        ver_ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ver_ok.stderr)
    );

    let ver_wrong = Command::new(rift_bin())
        .args([
            "pkg",
            "verify",
            pkg_dir.to_str().unwrap(),
            "--key",
            pub_b.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!ver_wrong.status.success());

    // 4. Add signed package with pinned `--key pub_a` succeeds and records signature in lockfile.
    let add_ok = Command::new(rift_bin())
        .args([
            "pkg",
            "add",
            "signed_lib",
            pkg_dir.to_str().unwrap(),
            app_dir.to_str().unwrap(),
            "--key",
            pub_a.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        add_ok.status.success(),
        "{}",
        String::from_utf8_lossy(&add_ok.stderr)
    );
    assert!(String::from_utf8_lossy(&add_ok.stdout).contains("signed"));

    let lock = rift::pkg::read_lockfile(&app_dir).unwrap();
    assert!(lock.packages[0].public_key.is_some());
    assert!(lock.packages[0].signature.is_some());

    // 5. Tampering with source after signing fails both `verify` and `upgrade`.
    std::fs::write(
        pkg_dir.join("lib.rift"),
        "module signed_lib\n\nfunction answer() -> I64 {\n  return 99\n}\n",
    )
    .unwrap();
    let ver_tampered = Command::new(rift_bin())
        .args(["pkg", "verify", pkg_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!ver_tampered.status.success());

    let up_tampered = Command::new(rift_bin())
        .args(["pkg", "upgrade", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!up_tampered.status.success());
    assert!(
        String::from_utf8_lossy(&up_tampered.stderr).contains("signature hash mismatch"),
        "{}",
        String::from_utf8_lossy(&up_tampered.stderr)
    );
}

#[test]
fn pkg_transitive_diamond_dedup_orphan_pruning_and_global_cache() {
    let root = common::TestDir::new("pkg-transitive-cache");
    let cache_dir = root.join("global_store");
    let leaf_dir = root.join("leaf");
    let mid_a_dir = root.join("mid_a");
    let mid_b_dir = root.join("mid_b");
    let app_dir = root.join("app");
    for d in [&leaf_dir, &mid_a_dir, &mid_b_dir, &app_dir] {
        std::fs::create_dir_all(d).unwrap();
    }

    std::fs::write(
        leaf_dir.join("leaf.rift"),
        "module leaf\n\nfunction base_val() -> I64 {\n  return 10\n}\n",
    )
    .unwrap();
    std::fs::write(
        mid_a_dir.join("rift.json"),
        "{\n  \"name\": \"mid_a\",\n  \"version\": \"0.1.0\",\n  \"dependencies\": {\n    \"leaf\": { \"path\": \"../leaf\" }\n  }\n}\n",
    )
    .unwrap();
    std::fs::write(
        mid_a_dir.join("a.rift"),
        "module mid_a\nimport leaf\n\nfunction from_a() -> I64 {\n  return leaf.base_val() + 5\n}\n",
    )
    .unwrap();
    std::fs::write(
        mid_b_dir.join("rift.json"),
        "{\n  \"name\": \"mid_b\",\n  \"version\": \"0.1.0\",\n  \"dependencies\": {\n    \"leaf\": { \"path\": \"../leaf\" }\n  }\n}\n",
    )
    .unwrap();
    std::fs::write(
        mid_b_dir.join("b.rift"),
        "module mid_b\nimport leaf\n\nfunction from_b() -> I64 {\n  return leaf.base_val() * 3\n}\n",
    )
    .unwrap();
    std::fs::write(
        app_dir.join("main.rift"),
        "module app\nimport mid_a\nimport mid_b\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_int(mid_a.from_a() + mid_b.from_b()))\n}\n",
    )
    .unwrap();

    // 1. Add both mid_a and mid_b with shared RIFT_STORE_DIR: `leaf` is resolved transitively and deduplicated.
    for (name, dir) in [("mid_a", &mid_a_dir), ("mid_b", &mid_b_dir)] {
        let out = Command::new(rift_bin())
            .env("RIFT_STORE_DIR", &cache_dir)
            .args([
                "pkg",
                "add",
                name,
                dir.to_str().unwrap(),
                app_dir.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let lock = rift::pkg::read_lockfile(&app_dir).unwrap();
    assert_eq!(lock.packages.len(), 3, "{:?}", lock.packages);
    let leaf_pkg = lock.packages.iter().find(|p| p.name == "leaf").unwrap();
    assert!(!leaf_pkg.direct, "leaf should be marked transitive");
    assert!(
        lock.packages
            .iter()
            .find(|p| p.name == "mid_a")
            .unwrap()
            .direct
    );

    // 2. Run the app: 15 + 30 = 45.
    let run = Command::new(rift_bin())
        .args(["run", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "45");

    // 3. Delete BOTH local `.rift/store/` AND all original source directories, then sync offline from global cache!
    std::fs::remove_dir_all(app_dir.join(".rift").join("store")).unwrap();
    std::fs::remove_dir_all(&leaf_dir).unwrap();
    std::fs::remove_dir_all(&mid_a_dir).unwrap();
    std::fs::remove_dir_all(&mid_b_dir).unwrap();

    let sync_offline = Command::new(rift_bin())
        .env("RIFT_STORE_DIR", &cache_dir)
        .args(["pkg", "sync", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        sync_offline.status.success(),
        "offline global cache sync failed: {}",
        String::from_utf8_lossy(&sync_offline.stderr)
    );
    let run_after_sync = Command::new(rift_bin())
        .args(["run", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(run_after_sync.status.success());
    assert_eq!(String::from_utf8_lossy(&run_after_sync.stdout).trim(), "45");

    // 4. Corrupt an extra entry in global cache and verify `rift pkg gc --global` removes only the corrupt one.
    let bogus = cache_dir.join("0000000000000000000000000000000000000000000000000000000000000000");
    std::fs::create_dir_all(&bogus).unwrap();
    std::fs::write(bogus.join("bad.rift"), "module bad\n").unwrap();
    let gc_glob = Command::new(rift_bin())
        .env("RIFT_STORE_DIR", &cache_dir)
        .args(["pkg", "gc", "--global"])
        .output()
        .unwrap();
    assert!(
        gc_glob.status.success(),
        "{}",
        String::from_utf8_lossy(&gc_glob.stderr)
    );
    assert!(!bogus.exists());
    let gc_out = String::from_utf8_lossy(&gc_glob.stdout);
    assert!(gc_out.contains("kept 3"), "{gc_out}");
    assert!(gc_out.contains("removed 1"), "{gc_out}");

    // 5. Removing mid_a and mid_b prunes orphaned transitive `leaf` too (when sources exist for re-resolution).
    std::fs::create_dir_all(&leaf_dir).unwrap();
    std::fs::write(
        leaf_dir.join("leaf.rift"),
        "module leaf\n\nfunction base_val() -> I64 {\n  return 10\n}\n",
    )
    .unwrap();
    std::fs::create_dir_all(&mid_b_dir).unwrap();
    std::fs::write(mid_b_dir.join("rift.json"), "{\n  \"name\": \"mid_b\",\n  \"version\": \"0.1.0\",\n  \"dependencies\": {\n    \"leaf\": { \"path\": \"../leaf\" }\n  }\n}\n").unwrap();
    std::fs::write(mid_b_dir.join("b.rift"), "module mid_b\nimport leaf\n\nfunction from_b() -> I64 {\n  return leaf.base_val() * 3\n}\n").unwrap();

    let rm_a = Command::new(rift_bin())
        .args(["pkg", "remove", "mid_a", app_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(rm_a.status.success());
    let lock_after_a = rift::pkg::read_lockfile(&app_dir).unwrap();
    assert_eq!(
        lock_after_a.packages.len(),
        2,
        "leaf must stay while mid_b needs it"
    );

    let rm_b = Command::new(rift_bin())
        .args(["pkg", "remove", "mid_b", app_dir.to_str().unwrap(), "--gc"])
        .output()
        .unwrap();
    assert!(rm_b.status.success());
    let lock_after_b = rift::pkg::read_lockfile(&app_dir).unwrap();
    assert!(
        lock_after_b.packages.is_empty(),
        "orphaned transitive leaf must be pruned"
    );
}

/// `path` as it is written inside a JSON string: Windows paths have backslashes.
fn json_path(path: &std::path::Path) -> String {
    path.display().to_string().replace('\\', "\\\\")
}

fn pkg_in(dir: &std::path::Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(rift_bin())
        .arg("pkg")
        .args(args)
        .current_dir(dir)
        .env("RIFT_STORE_DIR", dir.join("global-store"))
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_git_revision_url_or_transport_in_a_manifest_or_lockfile_runs_no_command() {
    let dir = common::TestDir::new("pkg-git-options");
    let marker = dir.join("MARKER");
    let run = format!("touch {}", json_path(&marker));
    let option = format!("--upload-pack={run};");
    let git = |url: &str, rev: &str| format!(r#"{{ "git": "{url}", "rev": "{rev}" }}"#);
    let cases = [
        (git("file:///nonexistent", &option), "Git revision"),
        (git(&option, "main"), "Git URL"),
        (git(&format!("ext::sh -c {run}"), "main"), "not allowed"),
        (r#"{ "url": "--config=x.rift" }"#.into(), "package URL"),
    ];
    for (i, (source, error)) in cases.iter().enumerate() {
        let manifest = format!(r#"{{ "name": "p", "dependencies": {{ "deep": {source} }} }}"#);

        // As a dependency of the project itself.
        let app = dir.join(format!("app{i}"));
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("rift.json"), &manifest).unwrap();
        let (ok, stderr) = pkg_in(&app, &["sync"]);
        assert!(!ok && stderr.contains(error), "{source}: {stderr}");

        // As a dependency of a library that the project adds.
        let lib = dir.join(format!("lib{i}"));
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("rift.json"), &manifest).unwrap();
        std::fs::write(lib.join("lib.rift"), "module lib\n").unwrap();
        let user = dir.join(format!("user{i}"));
        std::fs::create_dir_all(&user).unwrap();
        let (ok, stderr) = pkg_in(&user, &["add", "lib", lib.to_str().unwrap()]);
        assert!(!ok && stderr.contains(error), "{source}: {stderr}");
    }

    // A lockfile has its own revision, which `sync` prefers to the one in the source.
    let app = dir.join("locked");
    std::fs::create_dir_all(&app).unwrap();
    let hash = "0".repeat(64);
    std::fs::write(
        app.join("rift.lock"),
        format!(
            r#"{{ "version": 1, "packages": [{{ "name": "deep", "source": "git+file:///nonexistent",
            "rev": "{option}", "hash": "sha256:{hash}", "files": 1, "direct": true,
            "effects": [], "extern_c": [] }}] }}"#
        ),
    )
    .unwrap();
    let (ok, stderr) = pkg_in(&app, &["sync"]);
    assert!(!ok && stderr.contains("Git revision"), "{stderr}");
    assert!(!marker.exists(), "a package value ran a command");
}

#[test]
fn a_package_from_a_remote_source_cannot_use_a_local_one() {
    use std::io::{Read, Write};
    let dir = common::TestDir::new("pkg-remote-local");
    let secret = dir.join("secret");
    std::fs::create_dir_all(&secret).unwrap();
    std::fs::write(secret.join("secret.rift"), "module secret\n").unwrap();
    let path = json_path(&secret);
    for (i, source) in [
        format!(r#"{{ "path": "{path}" }}"#),
        format!(r#"{{ "git": "file://{path}" }}"#),
        format!(r#"{{ "url": "file://{path}/secret.rift" }}"#),
    ]
    .iter()
    .enumerate()
    {
        let lib = dir.join(format!("lib{i}"));
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("lib.rift"), "module lib\n").unwrap();
        std::fs::write(
            lib.join("rift.json"),
            format!(r#"{{ "name": "lib", "dependencies": {{ "secret": {source} }} }}"#),
        )
        .unwrap();
        let archive = dir.join(format!("lib{i}.tar.gz"));
        let packed = Command::new("tar")
            // Relative names: some versions of tar read `D:` in a path as a host.
            .current_dir(&lib)
            .arg("-czf")
            .arg(format!("../lib{i}.tar.gz"))
            .args(["lib.rift", "rift.json"])
            .status()
            .unwrap();
        assert!(packed.success());
        let body = std::fs::read(&archive).unwrap();

        // Nothing joins this thread, so a client that never connects cannot hold the test.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") && conn.read(&mut byte).unwrap() == 1 {
                request.push(byte[0]);
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            conn.write_all(head.as_bytes()).unwrap();
            conn.write_all(&body).unwrap();
        });

        let app = dir.join(format!("app{i}"));
        std::fs::create_dir_all(&app).unwrap();
        let url = format!("http://127.0.0.1:{port}/lib.tar.gz");
        let (ok, stderr) = pkg_in(&app, &["add", "lib", &url]);
        assert!(!ok && stderr.contains("is remote"), "{source}: {stderr}");
        assert!(!app.join("rift.lock").exists());
    }
}

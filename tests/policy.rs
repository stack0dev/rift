//! Commit gates and locked laws (`.rift/policy.json` and `rift_edit` flags).

mod common;

use common::TestDir;
use rift::json::{self, Json};
use rift::project::{Op, Policy, Project, TxOptions};
use rift::tools;

fn write_policy(dir: &TestDir, text: &str) {
    let rift = dir.join(".rift");
    std::fs::create_dir_all(&rift).unwrap();
    std::fs::write(rift.join("policy.json"), text).unwrap();
}

const PROVED_APP: &str = r#"module bank

function withdraw(balance: I64, amount: I64) -> I64
requires balance >= 0
requires amount >= 0
requires balance >= amount
ensures result >= 0
{
  return balance - amount
}

law withdraw_non_negative(balance: I64, amount: I64)
requires balance >= 0
requires amount >= 0
requires balance >= amount
{
  return withdraw(balance, amount) >= 0
}
"#;

#[test]
fn lock_laws_blocks_replace_remove_rename_and_write_file_but_allows_function_edits_and_new_laws() {
    let dir = TestDir::with_files("policy-lock-laws", &[("bank.rift", PROVED_APP)]);
    write_policy(&dir, r#"{"lock_laws": true}"#);
    let mut p = Project::load(&dir, 2).unwrap();
    assert_eq!(
        p.policy().unwrap(),
        Policy {
            lock_laws: true,
            ..Policy::default()
        }
    );

    let law_rev = p.revision("bank.withdraw_non_negative").unwrap();
    let fn_rev = p.revision("bank.withdraw").unwrap();
    let file_rev = p.file_revision("bank.rift").unwrap();

    // 1. Direct replace on a locked law is rejected and rolled back.
    let r = p
        .transact(
            vec![Op::Replace {
                symbol: "bank.withdraw_non_negative".into(),
                text: "law withdraw_non_negative(balance: I64, amount: I64) {\n  return true\n}\n"
                    .into(),
                expected: law_rev,
            }],
            &TxOptions::default(),
        )
        .unwrap();
    assert!(!r.committed);
    assert!(
        r.reason.as_deref().unwrap_or("").contains("is locked"),
        "{:?}",
        r.reason
    );

    // 2. Remove on a locked law is rejected.
    let r = p
        .transact(
            vec![Op::Remove {
                symbol: "bank.withdraw_non_negative".into(),
                expected: law_rev,
            }],
            &TxOptions::default(),
        )
        .unwrap();
    assert!(!r.committed);
    assert!(
        r.reason.as_deref().unwrap_or("").contains("is locked"),
        "{:?}",
        r.reason
    );

    // 3. Rename on a locked law is rejected.
    let r = p
        .transact(
            vec![Op::Rename {
                symbol: "bank.withdraw_non_negative".into(),
                new_name: "weak_law".into(),
                expected: law_rev,
            }],
            &TxOptions::default(),
        )
        .unwrap();
    assert!(!r.committed);
    assert!(
        r.reason.as_deref().unwrap_or("").contains("is locked"),
        "{:?}",
        r.reason
    );

    // 4. Renaming a function referenced by a locked law is rejected because it alters the law.
    let r = p
        .transact(
            vec![Op::Rename {
                symbol: "bank.withdraw".into(),
                new_name: "take_out".into(),
                expected: fn_rev,
            }],
            &TxOptions::default(),
        )
        .unwrap();
    assert!(!r.committed);
    assert!(
        r.reason.as_deref().unwrap_or("").contains("is locked"),
        "{:?}",
        r.reason
    );

    // 5. Sneaking a law deletion or tweak inside `write_file` is rejected.
    let tampered = PROVED_APP.replace("withdraw(balance, amount) >= 0", "true");
    let r = p
        .transact(
            vec![Op::WriteFile {
                file: "bank.rift".into(),
                text: tampered,
                expected: Some(file_rev),
            }],
            &TxOptions::default(),
        )
        .unwrap();
    assert!(!r.committed);
    assert!(
        r.reason.as_deref().unwrap_or("").contains("is locked"),
        "{:?}",
        r.reason
    );

    // 6. Editing a non-law function and adding a brand-new law are both allowed.
    let r = p
        .transact(
            vec![
                Op::Replace {
                    symbol: "bank.withdraw".into(),
                    text: "function withdraw(balance: I64, amount: I64) -> I64\nrequires balance >= 0\nrequires amount >= 0\nrequires balance >= amount\n{\n  const left = balance - amount\n  return left\n}\n".into(),
                    expected: fn_rev,
                },
                Op::Add {
                    file: Some("bank.rift".into()),
                    module: None,
                    after: None,
                    text: "law withdraw_at_most_balance(balance: I64, amount: I64)\nrequires balance >= 0\nrequires amount >= 0\nrequires balance >= amount\n{\n  return withdraw(balance, amount) <= balance\n}\n".into(),
                },
            ],
            &TxOptions::default(),
        )
        .unwrap();
    assert!(r.committed, "{:?}", r.reason);

    // 7. Agents cannot overwrite `.rift/policy.json` via `write_file`.
    let r = p
        .transact(
            vec![Op::WriteFile {
                file: ".rift/policy.json".into(),
                text: r#"{"lock_laws": false}"#.into(),
                expected: None,
            }],
            &TxOptions::default(),
        )
        .unwrap();
    assert!(!r.committed);
}

#[test]
fn block_failed_laws_unproved_laws_and_open_stops_enforce_gates_and_report_status() {
    let dir = TestDir::with_files("policy-gates", &[("bank.rift", PROVED_APP)]);
    write_policy(
        &dir,
        r#"{"lock_laws": true, "block_failed_laws": true, "block_unproved_laws": true, "block_open_stops": true}"#,
    );
    let mut p = Project::load(&dir, 2).unwrap();

    // `rift_status` reports the active policy.
    let status = tools::call(&mut p, "rift_status", &Json::Object(vec![]), "test").unwrap();
    let pol = status.get("policy").expect("policy in rift_status");
    assert_eq!(pol.get("lock_laws"), Some(&Json::Bool(true)));
    assert_eq!(pol.get("block_failed_laws"), Some(&Json::Bool(true)));
    assert_eq!(pol.get("block_unproved_laws"), Some(&Json::Bool(true)));
    assert_eq!(pol.get("block_open_stops"), Some(&Json::Bool(true)));

    let fn_rev = p.revision("bank.withdraw").unwrap();

    // 1. Breaking the law fails `block_failed_laws` and rolls back cleanly.
    let r = p
        .transact(
            vec![Op::Replace {
                symbol: "bank.withdraw".into(),
                text: "function withdraw(balance: I64, amount: I64) -> I64\nrequires balance >= 0\nrequires amount >= 0\nrequires balance >= amount\n{\n  return -1\n}\n".into(),
                expected: fn_rev,
            }],
            &TxOptions::default(),
        )
        .unwrap();
    assert!(!r.committed);
    assert!(
        r.reason.as_deref().unwrap_or("").contains("law(s) failed"),
        "{:?}",
        r.reason
    );
    assert!(!r.failed_laws.is_empty());

    // 2. Adding a function with an open stop fails `block_open_stops` and rolls back.
    let r = p
        .transact(
            vec![Op::Add {
                file: Some("bank.rift".into()),
                module: None,
                after: None,
                text: "function unchecked_dec(x: U32) -> U32 {\n  return x - 1\n}\n".into(),
            }],
            &TxOptions::default(),
        )
        .unwrap();
    assert!(!r.committed);
    assert!(
        r.reason
            .as_deref()
            .unwrap_or("")
            .contains("stop site(s) are not proved"),
        "{:?}",
        r.reason
    );

    // 3. Adding a proved function commits cleanly under all four gates.
    let r = p
        .transact(
            vec![Op::Add {
                file: Some("bank.rift".into()),
                module: None,
                after: None,
                text: "function safe_dec(x: U32) -> U32\nrequires x >= 1\n{\n  return x - 1\n}\n"
                    .into(),
            }],
            &TxOptions::default(),
        )
        .unwrap();
    assert!(r.committed, "{:?}", r.reason);

    // 4. Adding a law that is only `tried` (not statically `proved`) fails `block_unproved_laws`.
    let r = p
        .transact(
            vec![Op::Add {
                file: Some("bank.rift".into()),
                module: None,
                after: None,
                text: "law trim_idempotent(t: Text) {\n  return text_trim(text_trim(t)) == text_trim(t)\n}\n".into(),
            }],
            &TxOptions::default(),
        )
        .unwrap();
    assert!(!r.committed);
    assert!(
        r.reason
            .as_deref()
            .unwrap_or("")
            .contains("law(s) are not proved"),
        "{:?}",
        r.reason
    );
}

#[test]
fn per_transaction_flags_and_invalid_policy_fail_closed() {
    let dir = TestDir::with_files("policy-flags", &[("bank.rift", PROVED_APP)]);
    let mut p = Project::load(&dir, 2).unwrap();

    // Without `.rift/policy.json`, per-transaction `reject_open_stops` on `rift_edit` works.
    let args = json::parse(
        r#"{
            "changes": [
                {"op": "add", "file": "bank.rift", "text": "function bad(x: U32) -> U32 {\n  return x - 1\n}\n"}
            ],
            "reject_open_stops": true
        }"#,
    )
    .unwrap();
    let res = tools::call(&mut p, "rift_edit", &args, "agent").unwrap();
    assert_eq!(res.get("committed"), Some(&Json::Bool(false)));
    let reason = match res.get("reason") {
        Some(Json::Str(s)) => s.as_str(),
        other => panic!("expected reason string, got {other:?}"),
    };
    assert!(reason.contains("stop site(s) are not proved"), "{reason}");

    // An invalid `.rift/policy.json` (typo in key name) fails closed instead of silently ignoring.
    write_policy(&dir, r#"{"lock_law": true}"#);
    let err = p.policy().unwrap_err();
    assert!(err.contains("unknown key `lock_law`"), "{err}");
    let fn_rev = p.revision("bank.withdraw").unwrap();
    let tx_err = p
        .transact(
            vec![Op::Replace {
                symbol: "bank.withdraw".into(),
                text: "function withdraw(balance: I64, amount: I64) -> I64\nrequires balance >= 0\nrequires amount >= 0\nrequires balance >= amount\n{\n  return balance - amount\n}\n".into(),
                expected: fn_rev,
            }],
            &TxOptions::default(),
        )
        .unwrap_err();
    assert!(tx_err.contains("unknown key `lock_law`"), "{tx_err}");
}

#[test]
fn cli_policy_init_show_and_check_policy_enforce_gates() {
    use std::process::Command;
    let bin = env!("CARGO_BIN_EXE_rift");
    let dir = TestDir::with_files("policy-cli", &[("bank.rift", PROVED_APP)]);

    // 1. `policy show --json` before init reports present=false and all gates false.
    let out = Command::new(bin)
        .args(["policy", "show", "--json", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let shown = json::parse(&String::from_utf8_lossy(&out.stdout)).unwrap();
    assert_eq!(shown.get("present"), Some(&Json::Bool(false)));
    assert_eq!(shown.get("lock_laws"), Some(&Json::Bool(false)));

    // 2. `policy init` writes starter gates (`lock_laws` + `block_failed_laws`).
    let out = Command::new(bin)
        .args(["policy", "init", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (pol, present) = Policy::load(&dir).unwrap();
    assert!(present);
    assert!(pol.lock_laws && pol.block_failed_laws);
    assert!(!pol.block_unproved_laws && !pol.block_open_stops);

    // Second init without --force refuses to overwrite.
    let out = Command::new(bin)
        .args(["policy", "init", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!out.status.success());

    // 3. `policy init --strict --force` enables all four gates.
    let out = Command::new(bin)
        .args([
            "policy",
            "init",
            "--strict",
            "--force",
            dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new(bin)
        .args(["policy", "show", "--json", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success());
    let shown = json::parse(&String::from_utf8_lossy(&out.stdout)).unwrap();
    assert_eq!(shown.get("present"), Some(&Json::Bool(true)));
    assert_eq!(shown.get("block_open_stops"), Some(&Json::Bool(true)));
    assert_eq!(shown.get("block_unproved_laws"), Some(&Json::Bool(true)));

    // 4. `rift check --policy` passes on PROVED_APP under strict policy.
    let out = Command::new(bin)
        .args(["check", "--policy", "--json", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let checked = json::parse(&String::from_utf8_lossy(&out.stdout)).unwrap();
    assert_eq!(checked.get("ok"), Some(&Json::Bool(true)));
    assert_eq!(checked.get("policy_violations"), Some(&Json::Array(vec![])));

    // 5. Adding an unproved law and an open stop fails `rift check --policy`.
    let with_gaps = format!(
        "{PROVED_APP}\nfunction open_sub(x: U32) -> U32 {{\n  return x - 1\n}}\n\nlaw trim_idem(t: Text) {{\n  return text_trim(text_trim(t)) == text_trim(t)\n}}\n"
    );
    std::fs::write(dir.join("bank.rift"), with_gaps).unwrap();
    let out = Command::new(bin)
        .args(["check", "--policy", "--json", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let checked = json::parse(&String::from_utf8_lossy(&out.stdout)).unwrap();
    assert_eq!(checked.get("ok"), Some(&Json::Bool(false)));
    let Json::Array(violations) = checked.get("policy_violations").unwrap() else {
        panic!("expected policy_violations array");
    };
    assert_eq!(violations.len(), 2, "{violations:?}");

    // 6. Malformed `.rift/policy.json` fails closed with exit status 2.
    write_policy(&dir, r#"{"unknown_gate": true}"#);
    let out = Command::new(bin)
        .args(["check", "--policy", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("unknown key `unknown_gate`"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Runs `rift` with `args` and returns its exit status and output.
fn rift(args: &[&str]) -> (Option<i32>, String) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(args)
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    (
        out.status.code(),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

/// `PROVED_APP` with a `main` that runs `body`.
fn app_that(effects: &str, body: &str) -> String {
    format!(
        "{PROVED_APP}\nfunction main() -> Result<Unit, Text>\neffects {{ {effects} }}\n{{\n{body}\n  return Ok(())\n}}\n"
    )
}

/// Calls `rift_run` with `args` and returns the reply or the error as text.
fn rift_run(dir: &TestDir, args: &str) -> String {
    let mut p = Project::load(dir, 1).unwrap();
    // Relative paths of the program start in the project, as in the process of a real run.
    match rift::tools::call(&mut p, "rift_run", &json::parse(args).unwrap(), "test") {
        Ok(reply) => reply.to_string(),
        Err(e) => e,
    }
}

#[test]
fn a_program_that_rift_run_runs_cannot_change_the_policy_or_a_law() {
    for (name, call) in [
        ("remove", "file_remove(\"@/.rift/policy.json\")?"),
        ("rewrite", "file_write(\"@/.rift/policy.json\", \"\")?"),
        ("law", "file_write(\"@/bank.rift\", \"module bank\")?"),
        ("record", "file_remove(\"@/.rift/laws.json\")?"),
    ] {
        let dir = TestDir::new(&format!("policy-run-{name}"));
        let root = dir.display().to_string().replace('\\', "\\\\");
        let source = app_that("fs", &format!("  {}", call.replace('@', &root)));
        std::fs::write(dir.join("bank.rift"), &source).unwrap();
        let (status, text) = rift(&["policy", "init", dir.to_str().unwrap()]);
        assert_eq!(status, Some(0), "{text}");
        let policy = std::fs::read_to_string(dir.join(".rift/policy.json")).unwrap();
        let protected = "cannot change the project's";
        for (args, refusal) in [
            ("{}", protected),
            (r#"{"sandbox":null}"#, protected),
            // On Windows `fs_root` is a `\\?\` path, and the program's path is outside it.
            (r#"{"sandbox":{"fs_root":"."}}"#, "sandbox denied"),
        ] {
            let reply = rift_run(&dir, args);
            assert!(reply.contains(refusal), "{reply}");
        }
        assert_eq!(
            std::fs::read_to_string(dir.join(".rift/policy.json")).unwrap(),
            policy
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("bank.rift")).unwrap(),
            source
        );
        assert!(dir.join(".rift/laws.json").exists());
    }
}

#[cfg(unix)]
#[test]
fn only_the_policy_lets_rift_run_start_processes_and_call_c() {
    let dir = TestDir::with_files(
        "policy-run-effects",
        &[(
            "bank.rift",
            &app_that(
                "process, ffi",
                "  c_free(c_alloc(8))\n  const _ = process_run(\"true\", [])?",
            ),
        )],
    );
    assert!(rift_run(&dir, "{}").contains("denied `ffi` effect"));
    // The call cannot allow what the policy does not.
    let asks = r#"{"sandbox":{"allow_effects":["process","ffi"]}}"#;
    assert!(rift_run(&dir, asks).contains("only the project's owner"));

    write_policy(&dir, r#"{"allow_run_ffi": true}"#);
    assert!(rift_run(&dir, "{}").contains("denied `process` effect"));
    write_policy(
        &dir,
        r#"{"allow_run_ffi": true, "allow_run_process": true}"#,
    );
    assert!(rift_run(&dir, "{}").contains(r#""ok":true"#));
    // A limit that the call asks for does not hold for them, so it has to say so.
    let limit = r#"{"sandbox":{"deny_listen":true}}"#;
    assert!(rift_run(&dir, limit).contains("`deny_listen` does not hold"));
    let both = r#"{"sandbox":{"deny_listen":true,"allow_effects":["process","ffi"]}}"#;
    assert!(rift_run(&dir, both).contains(r#""ok":true"#));

    write_policy(&dir, "{");
    assert!(rift_run(&dir, "{}").contains("invalid .rift/policy.json"));
}

#[test]
fn check_policy_fails_without_a_policy_and_every_gate_notices_a_removed_one() {
    let dir = TestDir::with_files("policy-missing", &[("bank.rift", PROVED_APP)]);
    let root = dir.to_str().unwrap();
    let (status, text) = rift(&["check", "--policy", root]);
    assert_eq!(status, Some(2), "{text}");
    assert!(text.contains("has no .rift/policy.json"), "{text}");
    assert_eq!(rift(&["verify", root]).0, Some(0));

    assert_eq!(rift(&["policy", "init", root]).0, Some(0));
    assert_eq!(rift(&["check", "--policy", root]).0, Some(0));
    assert_eq!(rift(&["verify", root]).0, Some(0));
    std::fs::remove_file(dir.join(".rift/policy.json")).unwrap();
    for args in [&["check", "--policy", root][..], &["verify", root][..]] {
        let (status, text) = rift(args);
        assert_ne!(status, Some(0), "{text}");
    }
    let mut p = Project::load(&dir, 1).unwrap();
    let expected = p.revision("bank.withdraw").unwrap();
    let remove = Op::Remove {
        symbol: "bank.withdraw".into(),
        expected,
    };
    let e = p.transact(vec![remove], &TxOptions::default()).unwrap_err();
    assert!(e.contains("policy.json` is missing"), "{e}");
}

#[test]
fn a_locked_law_changed_on_disk_stops_edits_and_checks_until_the_owner_records_it() {
    let dir = TestDir::with_files(
        "policy-law-record",
        &[
            ("bank.rift", PROVED_APP),
            ("sub/other.rift", "module other\n"),
        ],
    );
    let root = dir.to_str().unwrap();
    let other = dir.join("sub").display().to_string();
    assert_eq!(rift(&["policy", "init", root]).0, Some(0));
    // The layout of a law is not part of the record.
    let spaced = PROVED_APP.replace(
        "return withdraw(balance, amount)",
        "return  withdraw(balance,amount)",
    );
    assert_ne!(spaced, PROVED_APP);
    std::fs::write(dir.join("bank.rift"), &spaced).unwrap();
    assert_eq!(rift(&["check", "--policy", root]).0, Some(0));

    let edit = |p: &mut Project| {
        let expected = p.revision("bank.withdraw").unwrap();
        p.transact(
            vec![Op::Replace {
                symbol: "bank.withdraw".into(),
                text: "function withdraw(balance: I64, amount: I64) -> I64\nrequires balance >= 0\nrequires amount >= 0\nrequires balance >= amount\n{\n  const left = balance - amount\n  return left\n}\n".into(),
                expected,
            }],
            &TxOptions::default(),
        )
        .unwrap()
    };
    for (what, text) in [
        (
            "was changed",
            PROVED_APP.replace("return withdraw(balance, amount) >= 0", "return true"),
        ),
        (
            "is missing",
            PROVED_APP.replace("law withdraw_non_negative", "law weaker"),
        ),
    ] {
        std::fs::write(dir.join("bank.rift"), text).unwrap();
        // A part of the project is checked against the record of all of it.
        for args in [
            &["check", "--policy", root][..],
            &["check", "--policy", &other][..],
            &["verify", root][..],
        ] {
            let (status, text) = rift(args);
            assert_eq!(status, Some(1), "{args:?}: {text}");
        }
        let (_, text) = rift(&["check", "--policy", "--json", root]);
        assert!(text.contains(what), "{text}");
        let mut p = Project::load(&dir, 1).unwrap();
        let r = edit(&mut p);
        assert!(!r.committed);
        assert!(r.reason.as_deref().unwrap().contains(what), "{r:?}");
        let verdict = rift::tools::call(&mut p, "rift_verify", &json::parse("{}").unwrap(), "test")
            .unwrap()
            .to_string();
        assert!(verdict.contains(what), "{verdict}");
    }
    let (status, text) = rift(&["policy", "lock", root]);
    assert_eq!(status, Some(0), "{text}");
    assert_eq!(rift(&["check", "--policy", root]).0, Some(0));
    assert!(edit(&mut Project::load(&dir, 1).unwrap()).committed);

    // The record is part of `lock_laws`.
    std::fs::remove_file(dir.join(".rift/laws.json")).unwrap();
    let (status, text) = rift(&["check", "--policy", "--json", root]);
    assert_eq!(status, Some(1), "{text}");
    assert!(text.contains("rift policy lock"), "{text}");
}

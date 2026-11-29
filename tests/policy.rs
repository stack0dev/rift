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

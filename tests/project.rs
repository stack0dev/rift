//! Projects on disk: transactions, conflicts, rollback, rename, file sync, the journal,
//! the agent tools, and two MCP sessions sharing one daemon.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use common::{TestDir, normalized};
use rift::json::{self, Json};
use rift::project::{Op, Project, TxOptions};
use rift::store::Workspace;

/// A fresh project directory with these files.
fn project_dir(files: &[(&str, &str)]) -> TestDir {
    TestDir::with_files("rift-project-test", files)
}

const SHOP: &str = "module shop\nimport util\n\ntype Kind = union {\n  Empty\n  Count(I64)\n}\n\nfunction size(k: Kind) -> I64\n{\n  match k {\n    Kind.Empty => {\n      return 0\n    }\n    Kind.Count(n) => {\n      return util.double(n)\n    }\n  }\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_int(size(Kind.Count(21))))\n}\n";
const UTIL: &str = "module util\n\nfunction double(n: I64) -> I64\n{\n  return n * 2\n}\n";

fn load(dir: &Path) -> Project {
    Project::load(dir, 2).unwrap()
}

fn opts() -> TxOptions {
    TxOptions {
        author: "test".into(),
        ..TxOptions::default()
    }
}

/// The in-memory state must equal a fresh check of what is on disk.
fn assert_matches_disk(p: &Project) {
    let mut inputs = Vec::new();
    for f in &p.ws.files {
        if f.path != rift::store::PRELUDE_PATH && p.root.join(&f.path).exists() {
            inputs.push((
                f.path.clone(),
                fs::read_to_string(p.root.join(&f.path)).unwrap(),
            ));
        }
    }
    let fresh = Workspace::build(inputs, 1).0;
    assert_eq!(normalized(&p.ws), normalized(&fresh));
    for (i, f) in p.ws.files.iter().enumerate() {
        if f.path == rift::store::PRELUDE_PATH {
            continue;
        }
        let disk = fs::read_to_string(p.root.join(&f.path)).unwrap();
        assert_eq!(disk, p.ws.file_text(i as u32), "{}", f.path);
    }
}

fn replace(p: &Project, symbol: &str, from: &str, to: &str) -> Op {
    let id = p.resolve(symbol).unwrap();
    Op::Replace {
        symbol: symbol.into(),
        text: p.ws.def_text(id).replace(from, to),
        expected: p.revision(symbol).unwrap(),
    }
}

#[test]
fn a_committed_edit_writes_the_file_bumps_the_revision_and_is_journaled() {
    let dir = project_dir(&[("shop.rift", SHOP), ("util.rift", UTIL)]);
    let mut p = load(&dir);
    assert_eq!(p.revision("util.double"), Some(0));
    let op = replace(&p, "util.double", "n * 2", "n + n");
    let r = p.transact(vec![op], &opts()).unwrap();
    assert!(r.committed, "{:?}", r.reason);
    assert_eq!(r.snapshot, 1);
    assert_eq!(r.revisions, vec![("util.double".to_string(), Some(1))]);
    assert!(
        fs::read_to_string(dir.join("util.rift"))
            .unwrap()
            .contains("n + n")
    );
    let journal = fs::read_to_string(dir.join(".rift/journal.jsonl")).unwrap();
    let entry = json::parse(journal.lines().last().unwrap()).unwrap();
    assert_eq!(entry.get("snapshot"), Some(&Json::Num("1".into())));
    assert_eq!(entry.get("author"), Some(&Json::Str("test".into())));
    assert_matches_disk(&p);
    // A restarted project keeps the snapshot number and every unchanged revision.
    drop(p);
    let again = load(&dir);
    assert_eq!(again.snapshot, 1);
    assert_eq!(again.revision("util.double"), Some(1));
    assert_eq!(again.revision("shop.size"), Some(0));
    drop(again);
    // Without saved revisions (a crash), every revision is new, so no old read matches.
    fs::remove_file(dir.join(".rift/state.json")).unwrap();
    let after_crash = load(&dir);
    assert_eq!(after_crash.snapshot, 2);
    assert_eq!(after_crash.revision("shop.size"), Some(2));
}

#[test]
fn a_stale_revision_changes_nothing_and_returns_the_current_text() {
    let dir = project_dir(&[("shop.rift", SHOP), ("util.rift", UTIL)]);
    let mut p = load(&dir);
    let first = replace(&p, "util.double", "n * 2", "n + n");
    let second = replace(&p, "util.double", "n * 2", "2 * n");
    assert!(p.transact(vec![first], &opts()).unwrap().committed);
    let r = p.transact(vec![second], &opts()).unwrap();
    assert!(!r.committed);
    assert_eq!(r.conflicts.len(), 1);
    assert_eq!(r.conflicts[0].expected, Some(0));
    assert_eq!(r.conflicts[0].current, Some(1));
    assert!(
        r.conflicts[0]
            .current_text
            .as_ref()
            .unwrap()
            .contains("n + n")
    );
    assert!(
        fs::read_to_string(dir.join("util.rift"))
            .unwrap()
            .contains("n + n")
    );
}

#[test]
fn a_transaction_with_one_bad_change_applies_none() {
    let dir = project_dir(&[("shop.rift", SHOP), ("util.rift", UTIL)]);
    let mut p = load(&dir);
    let good = replace(&p, "util.double", "n * 2", "n + n");
    let bad = Op::Remove {
        symbol: "util.missing".into(),
        expected: 0,
    };
    let r = p.transact(vec![good, bad], &opts()).unwrap();
    assert!(!r.committed);
    assert!(
        fs::read_to_string(dir.join("util.rift"))
            .unwrap()
            .contains("n * 2")
    );
    assert!(
        p.ws.def_text(p.resolve("util.double").unwrap())
            .contains("n * 2")
    );
}

#[test]
fn dry_runs_and_rejected_errors_roll_back_completely() {
    let dir = project_dir(&[("shop.rift", SHOP), ("util.rift", UTIL)]);
    let mut p = load(&dir);
    let before = normalized(&p.ws);
    let breaking = vec![
        replace(&p, "util.double", "-> I64", "-> Text"),
        Op::Remove {
            symbol: "shop.main".into(),
            expected: 0,
        },
        Op::Add {
            file: None,
            module: Some("util".into()),
            after: None,
            text: "function triple(n: I64) -> I64\n{\n  return n * 3\n}\n".into(),
        },
    ];
    let dry = p
        .transact(
            breaking.clone(),
            &TxOptions {
                dry_run: true,
                ..opts()
            },
        )
        .unwrap();
    assert!(!dry.committed);
    assert!(!dry.new_errors.is_empty());
    assert_eq!(normalized(&p.ws), before);
    assert_eq!(p.snapshot, 0);
    assert_matches_disk(&p);

    let strict = p
        .transact(
            breaking,
            &TxOptions {
                reject_new_errors: true,
                ..opts()
            },
        )
        .unwrap();
    assert!(!strict.committed);
    assert_eq!(normalized(&p.ws), before);
    assert_matches_disk(&p);
}

#[test]
fn rename_changes_every_reference_in_every_module() {
    let dir = project_dir(&[("shop.rift", SHOP), ("util.rift", UTIL)]);
    let mut p = load(&dir);
    let ops = vec![
        Op::Rename {
            symbol: "util.double".into(),
            new_name: "twice".into(),
            expected: 0,
        },
        Op::Rename {
            symbol: "shop.Kind".into(),
            new_name: "Amount".into(),
            expected: 0,
        },
    ];
    let r = p.transact(ops, &opts()).unwrap();
    assert!(r.committed, "{:?}", r.reason);
    assert_eq!(r.errors, 0, "{:#?}", r.new_errors);
    let shop = fs::read_to_string(dir.join("shop.rift")).unwrap();
    assert!(shop.contains("util.twice(n)"));
    assert!(shop.contains("type Amount = union"));
    assert!(shop.contains("Amount.Count(n) =>"));
    assert!(shop.contains("size(Amount.Count(21))"));
    assert!(!shop.contains("Kind"));
    assert_eq!(p.revision("util.double"), None);
    assert_eq!(p.revision("util.twice"), Some(1));
    assert_matches_disk(&p);
}

#[test]
fn rename_refuses_a_taken_or_badly_styled_name() {
    let dir = project_dir(&[("shop.rift", SHOP), ("util.rift", UTIL)]);
    let mut p = load(&dir);
    let taken = Op::Rename {
        symbol: "shop.size".into(),
        new_name: "main".into(),
        expected: 0,
    };
    let r = p.transact(vec![taken], &opts()).unwrap();
    assert_eq!(
        r.reason.as_deref(),
        Some("module `shop` already has `main`")
    );
    let styled = Op::Rename {
        symbol: "shop.size".into(),
        new_name: "Size".into(),
        expected: 0,
    };
    let r = p.transact(vec![styled], &opts()).unwrap();
    assert!(r.reason.unwrap().contains("lower_snake_case"));
}

#[test]
fn add_after_places_the_definition_and_remove_rollback_restores_its_place() {
    let dir = project_dir(&[("shop.rift", SHOP), ("util.rift", UTIL)]);
    let mut p = load(&dir);
    let add = Op::Add {
        file: None,
        module: None,
        after: Some("shop.Kind".into()),
        text: "function zero() -> I64\n{\n  return 0\n}".into(),
    };
    assert!(p.transact(vec![add], &opts()).unwrap().committed);
    let shop = fs::read_to_string(dir.join("shop.rift")).unwrap();
    let kind = shop.find("type Kind").unwrap();
    let zero = shop.find("function zero").unwrap();
    let size = shop.find("function size").unwrap();
    assert!(kind < zero && zero < size, "{shop}");
    assert_matches_disk(&p);

    let before = fs::read_to_string(dir.join("shop.rift")).unwrap();
    let remove = Op::Remove {
        symbol: "shop.zero".into(),
        expected: p.revision("shop.zero").unwrap(),
    };
    let dry = TxOptions {
        dry_run: true,
        ..opts()
    };
    assert!(!p.transact(vec![remove], &dry).unwrap().committed);
    let idx = p.ws.file_id("shop.rift").unwrap();
    assert_eq!(p.ws.file_text(idx), before);
}

#[test]
fn write_file_creates_a_module_and_changes_imports() {
    let dir = project_dir(&[("shop.rift", SHOP), ("util.rift", UTIL)]);
    let mut p = load(&dir);
    let shop_rev = p.file_revision("shop.rift").unwrap();
    let id = p.ws.file_id("shop.rift").unwrap();
    let new_shop =
        p.ws.file_text(id)
            .replace("import util\n", "import util\nimport money\n")
            .replace(
                "return util.double(n)",
                "return money.cents(util.double(n))",
            );
    let ops = vec![
        Op::WriteFile {
            file: "lib/money.rift".into(),
            text: "module money\n\nfunction cents(n: I64) -> I64\n{\n  return n * 100\n}\n".into(),
            expected: None,
        },
        Op::WriteFile {
            file: "shop.rift".into(),
            text: new_shop,
            expected: Some(shop_rev),
        },
    ];
    let r = p.transact(ops, &opts()).unwrap();
    assert!(r.committed, "{:?}", r.reason);
    assert_eq!(r.errors, 0, "{:#?}", r.new_errors);
    assert!(dir.join("lib/money.rift").exists());
    assert_eq!(p.revision("money.cents"), Some(1));
    assert_eq!(p.revision("util.double"), Some(0));
    assert_matches_disk(&p);
}

/// Whether the disk treats names that differ only in case as one file.
fn disk_ignores_case(dir: &Path) -> bool {
    fs::write(dir.join("case-probe.txt"), "x").unwrap();
    let same = dir.join("CASE-PROBE.txt").exists();
    fs::remove_file(dir.join("case-probe.txt")).unwrap();
    same
}

fn aliased_write_is_rejected(dry_run: bool) {
    let dir = project_dir(&[("util.rift", UTIL)]);
    if !disk_ignores_case(&dir) {
        eprintln!("skipped: this disk is case-sensitive");
        return;
    }
    let mut p = load(&dir);
    let options = TxOptions { dry_run, ..opts() };
    let r = p
        .transact(
            vec![Op::WriteFile {
                file: "UTIL.rift".into(),
                text: UTIL.replace("n * 2", "n * 3"),
                expected: None,
            }],
            &options,
        )
        .unwrap();
    assert!(!r.committed);
    assert!(
        r.reason.as_deref().unwrap_or("").contains("UTIL.rift"),
        "{:?}",
        r.reason
    );
    assert_eq!(fs::read_to_string(dir.join("util.rift")).unwrap(), UTIL);
    assert!(p.ws.file_id("UTIL.rift").is_none());
    assert_matches_disk(&p);
}

#[test]
fn write_file_to_another_spelling_of_a_file_is_rejected() {
    aliased_write_is_rejected(false);
}

#[test]
fn a_dry_run_of_an_aliased_write_file_is_rejected_too() {
    aliased_write_is_rejected(true);
}

#[test]
fn two_new_files_with_one_name_on_disk_are_rejected() {
    let dir = project_dir(&[("util.rift", UTIL)]);
    if !disk_ignores_case(&dir) {
        eprintln!("skipped: this disk is case-sensitive");
        return;
    }
    let mut p = load(&dir);
    let ops = vec![
        Op::WriteFile {
            file: "lib/a.rift".into(),
            text: "module a\n\nfunction one() -> I64\n{\n  return 1\n}\n".into(),
            expected: None,
        },
        Op::WriteFile {
            file: "lib/A.rift".into(),
            text: "module b\n\nfunction two() -> I64\n{\n  return 2\n}\n".into(),
            expected: None,
        },
    ];
    if let Ok(r) = p.transact(ops, &opts()) {
        assert!(!r.committed);
    }
    assert!(!dir.join("lib/a.rift").exists());
    assert!(!dir.join("lib/A.rift").exists());
    if let Ok(entries) = fs::read_dir(dir.join("lib")) {
        for e in entries {
            let name = e.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.contains(".tmp-"), "left behind: {name}");
        }
    }
}

#[test]
fn write_file_to_a_new_path_still_works() {
    let dir = project_dir(&[("util.rift", UTIL)]);
    let mut p = load(&dir);
    let r = p
        .transact(
            vec![Op::WriteFile {
                file: "lib/new.rift".into(),
                text: "module fresh\n\nfunction one() -> I64\n{\n  return 1\n}\n".into(),
                expected: None,
            }],
            &opts(),
        )
        .unwrap();
    assert!(r.committed, "{:?}", r.reason);
    assert!(dir.join("lib/new.rift").exists());
}

#[test]
fn write_file_over_a_file_rift_does_not_track_is_rejected() {
    let dir = project_dir(&[("util.rift", UTIL)]);
    let mut p = load(&dir);
    std::os::unix::fs::symlink("util.rift", dir.join("notes.rift")).unwrap();
    let r = p
        .transact(
            vec![Op::WriteFile {
                file: "notes.rift".into(),
                text: UTIL.replace("n * 2", "n * 3"),
                expected: None,
            }],
            &opts(),
        )
        .unwrap();
    assert!(!r.committed);
    assert_eq!(fs::read_to_string(dir.join("util.rift")).unwrap(), UTIL);
}

#[test]
fn edits_made_outside_rift_are_picked_up() {
    let dir = project_dir(&[("shop.rift", SHOP), ("util.rift", UTIL)]);
    let mut p = load(&dir);
    let stale = replace(&p, "util.double", "n * 2", "n + n");
    fs::write(dir.join("util.rift"), UTIL.replace("n * 2", "2 * n")).unwrap();
    // Some file systems keep one-second modification times; the size changed anyway.
    assert!(p.sync().unwrap());
    assert_eq!(p.snapshot, 1);
    assert_eq!(p.revision("util.double"), Some(1));
    assert_eq!(p.revision("shop.size"), Some(0));
    let r = p.transact(vec![stale], &opts()).unwrap();
    assert!(!r.committed);
    assert_eq!(r.conflicts[0].current, Some(1));
}

fn tool(p: &mut Project, name: &str, args: &str) -> Json {
    rift::tools::call(p, name, &json::parse(args).unwrap(), "test").unwrap()
}

fn num(j: &Json) -> u64 {
    match j {
        Json::Num(n) => n.parse().unwrap(),
        other => panic!("not a number: {other}"),
    }
}

#[test]
fn rift_fix_applies_repairs_inside_definitions_and_in_imports() {
    let user =
        "module user\n\nfunction show() -> Unit\n{\n  print(text_of_int(util.double(2)))\n}\n";
    let dir = project_dir(&[("util.rift", UTIL), ("user.rift", user)]);
    let mut p = load(&dir);
    let d = tool(&mut p, "rift_diagnostics", "{}");
    let Some(Json::Array(list)) = d.get("diagnostics") else {
        panic!()
    };
    let codes: Vec<String> = list
        .iter()
        .map(|e| match e.get("code") {
            Some(Json::Str(c)) => c.clone(),
            _ => String::new(),
        })
        .collect();
    assert_eq!(codes, vec!["NAM004", "EFF001"]);
    for _ in 0..2 {
        let d = tool(&mut p, "rift_diagnostics", "{}");
        let Some(Json::Array(list)) = d.get("diagnostics") else {
            panic!()
        };
        let Some(Json::Str(id)) = list[0].get("id") else {
            panic!()
        };
        let r = tool(&mut p, "rift_fix", &format!("{{\"diagnostic\":\"{id}\"}}"));
        assert_eq!(r.get("committed"), Some(&Json::Bool(true)), "{r}");
    }
    assert_eq!(p.errors().len(), 0, "{:#?}", p.errors());
    let text = fs::read_to_string(dir.join("user.rift")).unwrap();
    assert!(text.starts_with("module user\nimport util\n"), "{text}");
    assert!(text.contains("-> Unit\neffects { io }\n{"), "{text}");
    assert_matches_disk(&p);
}

#[test]
fn rift_fix_removes_an_unused_import() {
    let user = "module user\nimport util\n\nfunction show() -> I64\n{\n  return 2\n}\n";
    let dir = project_dir(&[("util.rift", UTIL), ("user.rift", user)]);
    let mut p = load(&dir);
    let status = tool(&mut p, "rift_status", "{}");
    assert_eq!(status.get("lints").map(num), Some(1), "{status}");
    let d = tool(&mut p, "rift_diagnostics", "{}");
    let Some(Json::Array(list)) = d.get("diagnostics") else {
        panic!()
    };
    assert_eq!(list.len(), 1, "{d}");
    assert_eq!(list[0].get("code"), Some(&Json::Str("LNT005".into())));
    let Some(Json::Str(id)) = list[0].get("id") else {
        panic!()
    };
    let r = tool(&mut p, "rift_fix", &format!("{{\"diagnostic\":\"{id}\"}}"));
    assert_eq!(r.get("committed"), Some(&Json::Bool(true)), "{r}");
    assert!(p.diagnostics().is_empty(), "{:#?}", p.diagnostics());
    let text = fs::read_to_string(dir.join("user.rift")).unwrap();
    assert_eq!(
        text,
        "module user\n\nfunction show() -> I64\n{\n  return 2\n}\n"
    );
    assert_matches_disk(&p);
}

#[test]
fn an_old_diagnostic_id_is_refused() {
    let dir = project_dir(&[(
        "util.rift",
        "module util\n\nfunction f() -> Unit\n{\n  print(\"x\")\n}\n",
    )]);
    let mut p = load(&dir);
    let d = tool(&mut p, "rift_diagnostics", "{}");
    let Some(Json::Array(list)) = d.get("diagnostics") else {
        panic!()
    };
    let Some(Json::Str(id)) = list[0].get("id") else {
        panic!()
    };
    let id = id.clone();
    fs::write(
        dir.join("util.rift"),
        "module util\n\nfunction f() -> Unit\n{\n  print(\"changed\")\n}\n",
    )
    .unwrap();
    let err = rift::tools::call(
        &mut p,
        "rift_fix",
        &json::parse(&format!("{{\"diagnostic\":\"{id}\"}}")).unwrap(),
        "t",
    )
    .unwrap_err();
    assert!(err.contains("call rift_diagnostics again"), "{err}");
}

#[test]
fn search_context_references_and_run_tools_work() {
    let dir = project_dir(&[("shop.rift", SHOP), ("util.rift", UTIL)]);
    let mut p = load(&dir);
    let s = tool(&mut p, "rift_search", r#"{"returns":"I64","takes":"Kind"}"#);
    let Some(Json::Array(results)) = s.get("results") else {
        panic!()
    };
    assert_eq!(results.len(), 1);
    assert_eq!(
        results[0].get("symbol"),
        Some(&Json::Str("shop.size".into()))
    );
    let s = tool(&mut p, "rift_search", r#"{"query":"dubble"}"#);
    let Some(Json::Array(results)) = s.get("results") else {
        panic!()
    };
    assert_eq!(
        results[0].get("symbol"),
        Some(&Json::Str("util.double".into()))
    );

    // Unloaded built-in standard modules are discoverable via rift_search before `import`.
    let wh = tool(
        &mut p,
        "rift_search",
        r#"{"query":"parse_signature_header"}"#,
    );
    let Some(Json::Array(wh_results)) = wh.get("results") else {
        panic!("expected array from rift_search: {wh}")
    };
    assert!(
        wh_results.iter().any(|r| {
            r.get("symbol") == Some(&Json::Str("web_webhook.parse_signature_header".into()))
                && r.get("import") == Some(&Json::Str("import web_webhook".into()))
        }),
        "expected unloaded web_webhook symbol in search results: {wh}"
    );
    let http = tool(&mut p, "rift_search", r#"{"query":"web_http.serve_on"}"#);
    let Some(Json::Array(http_results)) = http.get("results") else {
        panic!("expected array from rift_search: {http}")
    };
    assert!(
        http_results
            .iter()
            .any(|r| r.get("symbol") == Some(&Json::Str("web_http.serve_on".into()))),
        "expected qualified std symbol match: {http}"
    );

    let c = tool(&mut p, "rift_context", r#"{"symbol":"shop.size"}"#);
    let uses = c.get("uses").unwrap().to_string();
    assert!(
        uses.contains("util.double") && uses.contains("function double(n: I64) -> I64"),
        "{uses}"
    );
    assert!(!uses.contains("n * 2"), "signatures only: {uses}");
    assert_eq!(
        c.get("used_by"),
        Some(&Json::Array(vec![Json::Str("shop.main".into())]))
    );

    let r = tool(&mut p, "rift_references", r#"{"symbol":"util.double"}"#);
    let refs = r.get("references").unwrap().to_string();
    assert!(
        refs.contains("\"in\":\"shop.size\"") && refs.contains("\"line\":16,\"column\":19"),
        "{refs}"
    );

    let run = tool(&mut p, "rift_run", r#"{"record":true}"#);
    assert_eq!(run.get("output"), Some(&Json::Str("42\n".into())));
    let Some(Json::Str(trace)) = run.get("trace_file") else {
        panic!("{run}")
    };
    let replay = tool(&mut p, "rift_run", &format!("{{\"replay\":\"{trace}\"}}"));
    assert_eq!(replay.get("output"), Some(&Json::Str("42\n".into())));

    let looping = "module spin\n\nfunction main() -> Unit\n{\n  while true {\n  }\n}\n";
    let dir = project_dir(&[("spin.rift", looping)]);
    let mut p = load(&dir);
    let run = tool(&mut p, "rift_run", r#"{"max_steps":1000}"#);
    assert_eq!(run.get("ok"), Some(&Json::Bool(false)));
    assert_eq!(
        num(&tool(&mut p, "rift_status", "{}")
            .get("errors")
            .cloned()
            .unwrap()),
        0
    );
}

#[test]
fn a_replay_for_another_entry_is_refused_and_a_changed_program_is_reported() {
    let app = "module app\n\nfunction main() -> Unit\neffects { io }\n{\n  print(\"one\")\n}\n\nfunction other() -> Unit\neffects { io }\n{\n  print(\"two\")\n}\n";
    let dir = project_dir(&[("app.rift", app)]);
    let mut p = load(&dir);
    let run = tool(&mut p, "rift_run", r#"{"record":true,"entry":"app.main"}"#);
    let Some(Json::Str(trace)) = run.get("trace_file") else {
        panic!("{run}")
    };

    let wrong = tool(
        &mut p,
        "rift_run",
        &format!("{{\"replay\":\"{trace}\",\"entry\":\"app.other\"}}"),
    );
    assert_eq!(wrong.get("ok"), Some(&Json::Bool(false)), "{wrong}");
    let Some(Json::Str(error)) = wrong.get("error") else {
        panic!("{wrong}")
    };
    assert!(
        error.contains("app.main") && error.contains("app.other"),
        "{error}"
    );

    let same = tool(
        &mut p,
        "rift_run",
        &format!("{{\"replay\":\"{trace}\",\"entry\":\"app.main\"}}"),
    );
    assert_eq!(same.get("ok"), Some(&Json::Bool(true)), "{same}");
    assert!(same.get("program_changed").is_none(), "{same}");

    let op = replace(&p, "app.main", "\"one\"", "\"three\"");
    assert!(p.transact(vec![op], &opts()).unwrap().committed);
    let changed = tool(
        &mut p,
        "rift_run",
        &format!("{{\"replay\":\"{trace}\",\"entry\":\"app.main\"}}"),
    );
    assert_eq!(
        changed.get("program_changed"),
        Some(&Json::Bool(true)),
        "{changed}"
    );
}

#[test]
fn rift_run_reports_omitted_frames() {
    let deep = "module t\n\nfunction depth(n: I64) -> I64\n{\n  if n == 0 {\n    return 0\n  }\n  return 1 + depth(n - 1)\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_int(depth(200000)))\n}\n";
    let dir = project_dir(&[("t.rift", deep)]);
    let mut p = load(&dir);
    let run = tool(&mut p, "rift_run", "{}");
    assert_eq!(run.get("ok"), Some(&Json::Bool(false)));
    let Some(Json::Array(trace)) = run.get("trace") else {
        panic!("{run}")
    };
    assert_eq!(trace.len(), 40);
    assert!(num(run.get("trace_omitted").expect("trace_omitted")) > 99_000);

    let shallow = "module t\n\nfunction b(x: I64) -> I64\n{\n  return 1 / x\n}\n\nfunction a(x: I64) -> I64\n{\n  return b(x)\n}\n\nfunction main() -> Unit\n{\n  const _ = a(0)\n}\n";
    let dir = project_dir(&[("t.rift", shallow)]);
    let mut p = load(&dir);
    let run = tool(&mut p, "rift_run", "{}");
    assert_eq!(run.get("ok"), Some(&Json::Bool(false)));
    assert!(run.get("trace_omitted").is_none(), "{run}");
}

#[test]
fn a_rebuilt_workspace_matches_the_incremental_one_after_many_transactions() {
    let dir = project_dir(&[("shop.rift", SHOP), ("util.rift", UTIL)]);
    let mut p = load(&dir);
    for i in 0..20 {
        let op = replace(
            &p,
            "util.double",
            &format!("n * {}", i + 2),
            &format!("n * {}", i + 3),
        );
        assert!(p.transact(vec![op], &opts()).unwrap().committed);
    }
    let fresh = Workspace::build(
        vec![
            (
                "shop.rift".into(),
                fs::read_to_string(dir.join("shop.rift")).unwrap(),
            ),
            (
                "util.rift".into(),
                fs::read_to_string(dir.join("util.rift")).unwrap(),
            ),
        ],
        1,
    )
    .0;
    assert_eq!(normalized(&p.ws), normalized(&fresh));
    assert_eq!(p.snapshot, 20);
}

/// One agent session: a `rift mcp` process.
struct Session {
    child: std::process::Child,
    out: BufReader<std::process::ChildStdout>,
    next: u64,
}

impl Session {
    fn start(dir: &Path, name: &str) -> Session {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rift"))
            .arg("mcp")
            .arg(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let mut s = Session {
            child,
            out,
            next: 1,
        };
        let init = s.rpc("initialize", &format!(r#"{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"{name}","version":"1"}}}}"#));
        assert!(init.get("result").is_some(), "{init}");
        s
    }

    fn rpc(&mut self, method: &str, params: &str) -> Json {
        let id = self.next;
        self.next += 1;
        let stdin = self.child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#
        )
        .unwrap();
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        json::parse(&line).unwrap()
    }

    fn tool(&mut self, name: &str, args: &str) -> Json {
        let r = self.rpc(
            "tools/call",
            &format!(r#"{{"name":"{name}","arguments":{args}}}"#),
        );
        let content = r
            .get("result")
            .and_then(|r| r.get("content"))
            .unwrap_or_else(|| panic!("{r}"));
        let Json::Array(items) = content else {
            panic!()
        };
        let Some(Json::Str(text)) = items[0].get("text") else {
            panic!()
        };
        json::parse(text).unwrap_or(Json::Str(text.clone()))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn two_agent_sessions_share_one_daemon_and_cannot_overwrite_each_other() {
    let dir = project_dir(&[("util.rift", UTIL)]);
    let mut a = Session::start(&dir, "agent-a");
    let mut b = Session::start(&dir, "agent-b");
    let list = a.rpc("tools/list", "{}").to_string();
    assert!(list.contains("rift_edit"));

    let read = |s: &mut Session| {
        let r = s.tool("rift_read", r#"{"symbols":["util.double"]}"#);
        let Some(Json::Array(defs)) = r.get("definitions") else {
            panic!("{r}")
        };
        let Some(Json::Str(text)) = defs[0].get("text") else {
            panic!()
        };
        (text.clone(), num(defs[0].get("revision").unwrap()))
    };
    let (text_a, rev_a) = read(&mut a);
    let (text_b, rev_b) = read(&mut b);
    assert_eq!(rev_a, rev_b);

    let edit = |s: &mut Session, text: String, rev: u64| {
        let change = Json::Object(vec![
            ("op".into(), Json::Str("replace".into())),
            ("symbol".into(), Json::Str("util.double".into())),
            ("text".into(), Json::Str(text)),
            ("expected_revision".into(), Json::Num(rev.to_string())),
        ]);
        s.tool("rift_edit", &format!(r#"{{"changes":[{change}]}}"#))
    };
    let first = edit(&mut a, text_a.replace("n * 2", "n + n"), rev_a);
    assert_eq!(first.get("committed"), Some(&Json::Bool(true)), "{first}");
    let second = edit(&mut b, text_b.replace("n * 2", "2 * n"), rev_b);
    assert_eq!(
        second.get("committed"),
        Some(&Json::Bool(false)),
        "{second}"
    );
    assert!(
        second.to_string().contains("n + n"),
        "B sees A's text: {second}"
    );
    assert!(
        fs::read_to_string(dir.join("util.rift"))
            .unwrap()
            .contains("n + n")
    );

    let journal = fs::read_to_string(dir.join(".rift/journal.jsonl")).unwrap();
    assert!(journal.contains("\"author\":\"agent-a\""));
    drop(a);
    drop(b);
    let stop = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["daemon", "--stop"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(
        stop.status.success(),
        "{}",
        String::from_utf8_lossy(&stop.stderr)
    );
}

#[test]
fn rift_read_files_batch_and_rift_fix_all_work() {
    let dir = project_dir(&[
        ("util.rift", UTIL),
        (
            "a.rift",
            "module a\nimport util\n\nfunction fa() -> I64 {\n  return 1\n}\n",
        ),
        (
            "b.rift",
            "module b\nimport util\n\nfunction fb() -> I64 {\n  return 2\n}\n",
        ),
    ]);
    let mut p = load(&dir);

    // 1. Batch rift_read across multiple files (including a missing path).
    let batch = tool(
        &mut p,
        "rift_read",
        r#"{"files":["a.rift","b.rift","missing.rift"]}"#,
    );
    let Some(Json::Array(files)) = batch.get("files") else {
        panic!("expected files array: {batch}");
    };
    assert_eq!(files.len(), 3);
    assert_eq!(files[0].get("path"), Some(&Json::Str("a.rift".into())));
    assert!(files[0].get("revision").is_some());
    assert!(files[0].get("text").unwrap().to_string().contains("fa"));
    assert_eq!(files[1].get("path"), Some(&Json::Str("b.rift".into())));
    assert!(files[1].get("text").unwrap().to_string().contains("fb"));
    assert!(files[2].get("error").is_some());

    // 2. rift_fix all: true dry_run reports both unused-import repairs without mutating disk.
    let preview = tool(&mut p, "rift_fix", r#"{"all":true,"dry_run":true}"#);
    assert_eq!(preview.get("dry_run"), Some(&Json::Bool(true)));
    let Some(Json::Array(preview_applied)) = preview.get("applied") else {
        panic!("expected applied array: {preview}");
    };
    assert_eq!(preview_applied.len(), 2, "{preview}");
    assert_eq!(preview.get("lints"), Some(&Json::Num("2".into())));

    // 3. rift_fix all: true scoped to one file fixes only a.rift.
    let only_a = tool(&mut p, "rift_fix", r#"{"all":true,"file":"a.rift"}"#);
    let Some(Json::Array(a_applied)) = only_a.get("applied") else {
        panic!("expected applied array: {only_a}");
    };
    assert_eq!(a_applied.len(), 1, "{only_a}");
    assert_eq!(only_a.get("lints"), Some(&Json::Num("1".into())));

    // 4. rift_fix all: true fixes remaining b.rift cleanly.
    let rest = tool(&mut p, "rift_fix", r#"{"all":true}"#);
    let Some(Json::Array(rest_applied)) = rest.get("applied") else {
        panic!("expected applied array: {rest}");
    };
    assert_eq!(rest_applied.len(), 1, "{rest}");
    assert_eq!(rest.get("lints"), Some(&Json::Num("0".into())));
    assert_eq!(rest.get("errors"), Some(&Json::Num("0".into())));

    // 5. Passing both `all: true` and `diagnostic` is rejected cleanly.
    let err = rift::tools::call(
        &mut p,
        "rift_fix",
        &json::parse(r#"{"all":true,"diagnostic":"0-0"}"#).unwrap(),
        "test",
    );
    assert!(err.is_err());
}

#[test]
fn rift_run_passes_args_and_remove_file_gives_clear_error() {
    let dir = project_dir(&[(
        "app.rift",
        "module app\n\nfunction main() -> Unit\neffects { io, env }\n{\n  const args = program_args()\n  print(text_join(args, \"|\"))\n}\n",
    )]);
    let mut p = load(&dir);

    let out = tool(
        &mut p,
        "rift_run",
        r#"{"args":["--dir","data","put","doc1"]}"#,
    );
    assert_eq!(out.get("ok"), Some(&Json::Bool(true)), "{out}");
    assert_eq!(
        out.get("output"),
        Some(&Json::Str("--dir|data|put|doc1\n".into())),
        "{out}"
    );

    // Non-string args are rejected cleanly.
    let bad = rift::tools::call(
        &mut p,
        "rift_run",
        &json::parse(r#"{"args":[123]}"#).unwrap(),
        "test",
    );
    assert!(bad.is_err());

    // Calling op: "remove" with `file` instead of `symbol` returns an actionable message.
    let rem_err = rift::tools::call(
        &mut p,
        "rift_edit",
        &json::parse(r#"{"changes":[{"op":"remove","file":"app.rift"}]}"#).unwrap(),
        "test",
    )
    .unwrap_err();
    assert!(rem_err.contains("not a whole file"), "{rem_err}");
}

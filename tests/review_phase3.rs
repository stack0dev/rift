//! Regression tests for the findings of the independent review of phase 3a.

mod common;

use std::fs;
use std::path::Path;

use common::{TestDir, deep_codes, normalized};
use rift::json::{self, Json};
use rift::project::{Op, Project, TxOptions};
use rift::store::Workspace;

fn project_dir(files: &[(&str, &str)]) -> TestDir {
    TestDir::with_files("rift-review3", files)
}

fn load(dir: &Path) -> Project {
    Project::load(dir, 1).unwrap()
}

fn opts() -> TxOptions {
    TxOptions {
        author: "test".into(),
        ..TxOptions::default()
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

fn disk_check(dir: &Path, files: &[&str]) -> Workspace {
    let inputs = files
        .iter()
        .map(|f| (f.to_string(), fs::read_to_string(dir.join(f)).unwrap()))
        .collect();
    Workspace::build(inputs, 1).0
}

const A: &str = "module t\n\nfunction a() -> I64\n{\n  return 1\n}\n";

#[test]
fn a_commit_that_cannot_write_every_file_changes_nothing() {
    let dir = project_dir(&[("a.rift", A)]);
    fs::write(dir.join("blocked"), "a regular file").unwrap();
    let mut p = load(&dir);
    let before = normalized(&p.ws);
    let ops = vec![
        replace(&p, "t.a", "return 1", "return 2"),
        Op::WriteFile {
            file: "blocked/b.rift".into(),
            text: "module b\n".into(),
            expected: None,
        },
    ];
    let r = p.transact(ops, &opts()).unwrap();
    assert!(!r.committed);
    assert!(
        r.reason.as_deref().unwrap().contains("nothing was changed"),
        "{:?}",
        r.reason
    );
    assert_eq!(fs::read_to_string(dir.join("a.rift")).unwrap(), A);
    assert_eq!(normalized(&p.ws), before);
    assert_eq!(p.revision("t.a"), Some(0));
    assert_eq!(p.snapshot, 0);
    assert!(p.ws.file_id("blocked/b.rift").is_none());
}

#[test]
fn a_commit_whose_log_cannot_be_written_changes_nothing() {
    let dir = project_dir(&[("a.rift", A)]);
    let mut p = load(&dir);
    fs::remove_file(dir.join(".rift/wal.log")).unwrap();
    fs::create_dir_all(dir.join(".rift/wal.log")).unwrap();
    let r = p
        .transact(vec![replace(&p, "t.a", "return 1", "return 2")], &opts())
        .unwrap();
    assert!(!r.committed);
    assert_eq!(fs::read_to_string(dir.join("a.rift")).unwrap(), A);
    assert!(
        p.ws.def_text(p.resolve("t.a").unwrap())
            .contains("return 1")
    );
    assert_eq!(p.revision("t.a"), Some(0));
}

#[test]
fn symbolic_links_cannot_reach_outside_the_project() {
    let outside = project_dir(&[("secret.rift", "module secret\n")]);
    let dir = project_dir(&[("a.rift", A)]);
    std::os::unix::fs::symlink(&outside, dir.join("link")).unwrap();
    std::os::unix::fs::symlink(outside.join("secret.rift"), dir.join("ext.rift")).unwrap();
    let mut p = load(&dir);
    // A linked .rift file is not part of the project.
    assert!(p.ws.file_id("ext.rift").is_none());
    let r = p
        .transact(
            vec![Op::WriteFile {
                file: "link/out.rift".into(),
                text: "module out\n".into(),
                expected: None,
            }],
            &opts(),
        )
        .unwrap();
    assert!(!r.committed);
    assert!(r.reason.unwrap().contains("symbolic link"));
    assert!(!outside.join("out.rift").exists());

    fs::write(
        outside.join("t.trace"),
        "{\"rift_trace\":1,\"version\":\"0\",\"entry\":\"t.main\",\"program\":\"x\"}\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(outside.join("t.trace"), dir.join("t.trace")).unwrap();
    let err = rift::tools::call(
        &mut p,
        "rift_run",
        &json::parse(r#"{"replay":"t.trace","entry":"t.a"}"#).unwrap(),
        "t",
    );
    assert!(err.is_err());
}

#[test]
fn a_restart_keeps_revisions_and_an_outside_edit_gets_a_new_one() {
    let two = "module t\n\nfunction a() -> I64\n{\n  return 1\n}\n\nfunction b() -> I64\n{\n  return 2\n}\n";
    let dir = project_dir(&[("t.rift", two)]);
    let mut p = load(&dir);
    assert!(
        p.transact(vec![replace(&p, "t.a", "return 1", "return 3")], &opts())
            .unwrap()
            .committed
    );
    assert_eq!(p.revision("t.a"), Some(1));
    drop(p);
    let edited = fs::read_to_string(dir.join("t.rift"))
        .unwrap()
        .replace("return 3", "return 4");
    fs::write(dir.join("t.rift"), edited).unwrap();
    let mut p = load(&dir);
    assert_eq!(
        p.revision("t.b"),
        Some(0),
        "an untouched definition keeps its revision"
    );
    assert!(p.revision("t.a").unwrap() > 1);
    let stale = Op::Replace {
        symbol: "t.a".into(),
        text: "function a() -> I64\n{\n  return 5\n}\n".into(),
        expected: 1,
    };
    let r = p.transact(vec![stale], &opts()).unwrap();
    assert!(!r.committed);
    assert!(
        fs::read_to_string(dir.join("t.rift"))
            .unwrap()
            .contains("return 4")
    );
}

#[test]
fn deep_nesting_is_an_error_not_a_crash() {
    let parens = format!(
        "module t\n\nfunction f() -> I64\n{{\n  return {}1{}\n}}\n",
        "(".repeat(20_000),
        ")".repeat(20_000)
    );
    assert_eq!(deep_codes(&parens), vec!["SYN008"]);
    let chain = format!(
        "module t\n\nfunction f() -> I64\n{{\n  return 1{}\n}}\n",
        " + 1".repeat(5_000)
    );
    assert_eq!(deep_codes(&chain), vec!["SYN008"]);
    let negs = format!(
        "module t\n\nfunction f() -> I64\n{{\n  return {}1\n}}\n",
        "-".repeat(20_000)
    );
    assert_eq!(deep_codes(&negs), vec!["SYN008"]);
    let blocks = format!(
        "module t\n\nfunction f() -> Unit\n{{\n{}{}\n}}\n",
        "if true {\n".repeat(5_000),
        "}\n".repeat(5_000)
    );
    assert_eq!(deep_codes(&blocks), vec!["SYN008"]);
    // Nesting below the limit still checks and runs.
    let ok = format!(
        "module t\n\nfunction f() -> I64\n{{\n  return {}1{}\n}}\n",
        "(1 + ".repeat(150),
        ")".repeat(150)
    );
    assert!(deep_codes(&ok).is_empty());
}

#[test]
fn undo_of_a_replace_then_remove_restores_the_definition() {
    let dir = project_dir(&[("a.rift", A)]);
    let mut p = load(&dir);
    let before = normalized(&p.ws);
    let ops = vec![
        replace(&p, "t.a", "return 1", "return 2"),
        Op::Remove {
            symbol: "t.a".into(),
            expected: 0,
        },
    ];
    let dry = TxOptions {
        dry_run: true,
        ..opts()
    };
    let r = p.transact(ops, &dry).unwrap();
    assert!(!r.committed);
    assert_eq!(normalized(&p.ws), before);
    assert!(
        p.ws.def_text(p.resolve("t.a").unwrap())
            .contains("return 1")
    );
}

#[test]
fn add_refuses_the_prelude() {
    let dir = project_dir(&[("a.rift", A)]);
    let mut p = load(&dir);
    let add = Op::Add {
        file: None,
        module: None,
        after: Some("prelude.print".into()),
        text: "function helper() -> I64\n{\n  return 7\n}\n".into(),
    };
    let r = p.transact(vec![add], &opts()).unwrap();
    assert!(!r.committed);
    assert_eq!(r.reason.as_deref(), Some("the prelude cannot be edited"));
    assert!(p.resolve("prelude.helper").is_none());
}

#[test]
fn definitions_split_the_same_way_in_memory_and_on_disk() {
    let dir = project_dir(&[("a.rift", A)]);
    let mut p = load(&dir);
    // Replacing one definition with two splits into two chunks in memory and on disk.
    let two = Op::Replace {
        symbol: "t.a".into(),
        text: "function a() -> I64\n{\n  return 1\n}\n\nfunction b() -> I64\n{\n  return 2\n}\n"
            .into(),
        expected: 0,
    };
    let r = p.transact(vec![two], &opts()).unwrap();
    assert!(r.committed, "{:?}", r.reason);
    assert!(p.resolve("t.a").is_some());
    assert!(p.resolve("t.b").is_some());
    let disk = disk_check(&dir, &["a.rift"]);
    assert_eq!(normalized(&disk), normalized(&p.ws));
    assert!(normalized(&disk).is_empty(), "{:?}", normalized(&disk));

    // A replace with a preamble (module header) is still rejected.
    let with_header = Op::Replace {
        symbol: "t.a".into(),
        text: "module t\n\nfunction a() -> I64\n{\n  return 3\n}\n".into(),
        expected: p.revision("t.a").unwrap(),
    };
    let r = p.transact(vec![with_header], &opts()).unwrap();
    assert!(!r.committed);
    assert!(r.reason.unwrap().contains("one or more definitions"));

    // Multi-definition replace rolls back cleanly on dry_run or error.
    let mut dry = opts();
    dry.dry_run = true;
    let two_more = Op::Replace {
        symbol: "t.b".into(),
        text: "function b() -> I64\n{\n  return 20\n}\n\nfunction c() -> I64\n{\n  return 30\n}\n"
            .into(),
        expected: p.revision("t.b").unwrap(),
    };
    let r = p.transact(vec![two_more], &dry).unwrap();
    assert!(!r.committed);
    assert!(p.resolve("t.c").is_none());

    let no_newline = "module t\n\nfunction a() -> I64\n{\n  return 1\n}";
    let dir = project_dir(&[("a.rift", no_newline)]);
    let mut p = load(&dir);
    let add = Op::Add {
        file: Some("a.rift".into()),
        module: None,
        after: None,
        text: "function b() -> I64\n{\n  return 2\n}".into(),
    };
    let r = p.transact(vec![add], &opts()).unwrap();
    assert!(r.committed, "{:?}", r.reason);
    let disk = disk_check(&dir, &["a.rift"]);
    assert_eq!(normalized(&disk), normalized(&p.ws));
    assert!(normalized(&disk).is_empty(), "{:?}", normalized(&disk));

    // A file that is only a `module` line without a newline.
    let dir = project_dir(&[("m.rift", "module m")]);
    let mut p = load(&dir);
    let add = Op::Add {
        file: Some("m.rift".into()),
        module: None,
        after: None,
        text: "function c() -> I64\n{\n  return 3\n}".into(),
    };
    let r = p.transact(vec![add], &opts()).unwrap();
    assert!(r.committed, "{:?}", r.reason);
    assert!(normalized(&disk_check(&dir, &["m.rift"])).is_empty());
    assert!(p.resolve("m.c").is_some());
}

#[test]
fn rift_guide_defaults_to_brief_and_supports_sections() {
    let dir = project_dir(&[("a.rift", A)]);
    let mut p = load(&dir);
    let brief =
        rift::tools::call(&mut p, "rift_guide", &rift::json::Json::Object(vec![]), "t").unwrap();
    assert_eq!(brief, rift::json::Json::Str(rift::GUIDE_BRIEF.into()));
    let section = rift::tools::call(
        &mut p,
        "rift_guide",
        &rift::json::Json::Object(vec![(
            "section".into(),
            rift::json::Json::Str("laws".into()),
        )]),
        "t",
    )
    .unwrap();
    let rift::json::Json::Str(body) = section else {
        panic!("expected string");
    };
    assert!(body.starts_with("## Laws"));
    assert!(body.len() < rift::GUIDE.len() / 5);
    let err = rift::tools::call(
        &mut p,
        "rift_guide",
        &rift::json::Json::Object(vec![(
            "section".into(),
            rift::json::Json::Str("nonexistent-topic".into()),
        )]),
        "t",
    )
    .unwrap_err();
    assert!(err.contains("available sections:"));
}

#[test]
fn an_edit_that_keeps_size_and_modification_time_is_noticed() {
    let print = |s: &str| {
        format!("module t\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n  print(\"{s}\")\n}}\n")
    };
    let dir = project_dir(&[("t.rift", &print("old"))]);
    let mut p = load(&dir);
    let path = dir.join("t.rift");
    let mtime = fs::metadata(&path).unwrap().modified().unwrap();
    fs::write(&path, print("new")).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let run = rift::tools::call(&mut p, "rift_run", &json::parse("{}").unwrap(), "t").unwrap();
    assert_eq!(run.get("output"), Some(&Json::Str("new\n".into())));
}

#[test]
fn rename_keeps_references_away_from_locals_with_the_new_name() {
    let src = "module t\n\nfunction a() -> I64\n{\n  return 1\n}\n\nfunction user() -> I64\n{\n  const b = 2\n  return a() + b\n}\n";
    let dir = project_dir(&[("t.rift", src)]);
    let mut p = load(&dir);
    let r = p
        .transact(
            vec![Op::Rename {
                symbol: "t.a".into(),
                new_name: "b".into(),
                expected: 0,
            }],
            &opts(),
        )
        .unwrap();
    assert!(r.committed, "{:?}", r.reason);
    assert_eq!(r.errors, 0, "{:#?}", r.new_errors);
    let text = fs::read_to_string(dir.join("t.rift")).unwrap();
    assert!(text.contains("return t.b() + b"), "{text}");

    let shadow_prelude = Op::Rename {
        symbol: "t.b".into(),
        new_name: "print".into(),
        expected: p.revision("t.b").unwrap(),
    };
    let r = p.transact(vec![shadow_prelude], &opts()).unwrap();
    assert_eq!(r.reason.as_deref(), Some("the prelude already has `print`"));
}

#[test]
fn escaped_surrogate_pairs_decode() {
    assert_eq!(json::parse(r#""😀""#).unwrap(), Json::Str("😀".into()));
    assert!(json::parse(r#""\ud83d""#).is_err());
    assert!(json::parse(r#""\ude00""#).is_err());
}

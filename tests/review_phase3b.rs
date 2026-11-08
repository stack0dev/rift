//! Regression tests for the findings of the independent review of phase 3b.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{codes, normalized};
use rift::project::{Op, Project, TxOptions};
use rift::store::Workspace;

fn project_dir(files: &[(&str, &str)]) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "rift-review3b-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    fs::create_dir_all(&dir).unwrap();
    for (path, text) in files {
        fs::write(dir.join(path), text).unwrap();
    }
    dir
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

fn disk(dir: &Path) -> Workspace {
    let mut inputs: Vec<(String, String)> = fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| {
            let p = e.ok()?.path();
            (p.extension()? == "rift").then(|| {
                (
                    p.file_name().unwrap().to_string_lossy().into_owned(),
                    fs::read_to_string(&p).unwrap(),
                )
            })
        })
        .collect();
    inputs.sort();
    Workspace::build(inputs, 1).0
}

const OLD: &str = "module t\n\nfunction f(n: I64) -> I64\n{\n  return n\n}\n\nfunction old() -> I64\nreplaced_by f\n{\n  return 1\n}\n\nfunction user() -> I64\n{\n  return old()\n}\n";

#[test]
fn nested_one_statement_match_arms_hit_the_nesting_limit() {
    let src = format!(
        "module t\n\nfunction f() -> Unit\n{{\n  {}return\n{}\n}}\n",
        "match true { _ => ".repeat(20_000),
        "}".repeat(20_000)
    );
    assert_eq!(codes(&src), vec!["SYN008"]);
}

/// Leaves the files the way a crash in the middle of a two-file commit would: `a.rift`
/// swapped in, `b.rift` not yet, the intent file written.
fn interrupted_commit(dir: &Path, tag: &str) {
    fs::write(
        dir.join(format!("a.rift.tmp-{tag}")),
        "module a\n\nfunction x() -> I64\n{\n  return 2\n}\n",
    )
    .unwrap();
    fs::write(
        dir.join(format!("b.rift.tmp-{tag}")),
        "module b\n\nfunction y() -> I64\n{\n  return 2\n}\n",
    )
    .unwrap();
    fs::write(dir.join(format!("c.rift.tmp-{tag}")), "module c\n").unwrap();
    fs::hard_link(dir.join("a.rift"), dir.join(format!("a.rift.bak-{tag}"))).unwrap();
    fs::rename(dir.join(format!("a.rift.tmp-{tag}")), dir.join("a.rift")).unwrap();
    fs::rename(dir.join(format!("c.rift.tmp-{tag}")), dir.join("c.rift")).unwrap();
    fs::create_dir_all(dir.join(".rift")).unwrap();
    fs::write(
        dir.join(".rift/commit.json"),
        format!("{{\"tag\":\"{tag}\",\"files\":[{{\"path\":\"a.rift\",\"existed\":true}},{{\"path\":\"b.rift\",\"existed\":true}},{{\"path\":\"c.rift\",\"existed\":false}}]}}\n"),
    )
    .unwrap();
}

const A: &str = "module a\n\nfunction x() -> I64\n{\n  return 1\n}\n";
const B: &str = "module b\n\nfunction y() -> I64\n{\n  return 1\n}\n";

#[test]
fn a_commit_interrupted_before_its_journal_entry_is_undone_on_load() {
    let dir = project_dir(&[("a.rift", A), ("b.rift", B)]);
    interrupted_commit(&dir, "T1");
    let p = load(&dir);
    assert_eq!(fs::read_to_string(dir.join("a.rift")).unwrap(), A);
    assert_eq!(fs::read_to_string(dir.join("b.rift")).unwrap(), B);
    assert!(!dir.join("c.rift").exists());
    assert!(!dir.join(".rift/commit.json").exists());
    assert!(!dir.join("a.rift.bak-T1").exists() && !dir.join("b.rift.tmp-T1").exists());
    assert!(
        p.ws.def_text(p.resolve("a.x").unwrap())
            .contains("return 1")
    );
}

#[test]
fn a_commit_interrupted_after_its_journal_entry_is_finished_on_load() {
    let dir = project_dir(&[("a.rift", A), ("b.rift", B)]);
    interrupted_commit(&dir, "T2");
    fs::write(
        dir.join(".rift/journal.jsonl"),
        "{\"snapshot\":1,\"author\":\"x\",\"commit\":\"T2\"}\n",
    )
    .unwrap();
    let p = load(&dir);
    assert!(
        fs::read_to_string(dir.join("a.rift"))
            .unwrap()
            .contains("return 2")
    );
    assert!(
        fs::read_to_string(dir.join("b.rift"))
            .unwrap()
            .contains("return 2")
    );
    assert!(dir.join("c.rift").exists());
    assert!(!dir.join(".rift/commit.json").exists());
    assert!(
        p.ws.def_text(p.resolve("b.y").unwrap())
            .contains("return 2")
    );
}

#[test]
fn revisions_handed_out_before_a_crash_cannot_be_reused() {
    let one = "module t\n\nfunction f() -> I64\n{\n  return 1\n}\n";
    let dir = project_dir(&[("t.rift", one)]);
    let p = load(&dir);
    let read = p.revision("t.f").unwrap();
    // A crash: no destructor runs.
    std::mem::forget(p);
    fs::write(dir.join("t.rift"), one.replace("return 1", "return 2")).unwrap();
    let mut p = load(&dir);
    let stale = Op::Replace {
        symbol: "t.f".into(),
        text: "function f() -> I64\n{\n  return 3\n}\n".into(),
        expected: read,
    };
    assert!(!p.transact(vec![stale], &opts()).unwrap().committed);
    assert!(
        fs::read_to_string(dir.join("t.rift"))
            .unwrap()
            .contains("return 2")
    );
}

#[test]
fn a_linked_rift_directory_is_refused() {
    let outside = project_dir(&[]);
    let dir = project_dir(&[("t.rift", "module t\n")]);
    std::os::unix::fs::symlink(&outside, dir.join(".rift")).unwrap();
    let err = Project::load(&dir, 1).err().unwrap();
    assert!(err.contains("symbolic link"), "{err}");
    assert!(fs::read_dir(&outside).unwrap().next().is_none());
}

#[test]
fn versioning_an_old_version_keeps_one_replaced_by_clause() {
    let dir = project_dir(&[("t.rift", OLD)]);
    let mut p = load(&dir);
    let op = Op::ChangeSignature {
        symbol: "t.old".into(),
        text: "function old(k: I64) -> I64\nreplaced_by f\n{\n  return k\n}\n".into(),
        expected: p.revision("t.old").unwrap(),
        keep_old: true,
    };
    let r = p.transact(vec![op], &opts()).unwrap();
    assert!(
        r.committed && r.errors == 0,
        "{:?} {:#?}",
        r.reason,
        r.new_errors
    );
    let text = fs::read_to_string(dir.join("t.rift")).unwrap();
    assert!(
        text.contains("function old_v1() -> I64\nreplaced_by old\n{"),
        "{text}"
    );
    assert_eq!(text.matches("replaced_by").count(), 2, "{text}");
    assert!(text.contains("return old_v1()"), "{text}");
}

#[test]
fn a_rebuild_orders_files_like_a_fresh_load() {
    let z = "module t\n\nfunction f() -> I64\n{\n  return 1\n}\n\nfunction user() -> I64\n{\n  return f()\n}\n";
    let dir = project_dir(&[("z.rift", z)]);
    let mut p = load(&dir);
    let op = Op::WriteFile {
        file: "a.rift".into(),
        text: "module t\n\nfunction f() -> Text\n{\n  return \"a\"\n}\n".into(),
        expected: None,
    };
    assert!(p.transact(vec![op], &opts()).unwrap().committed);
    assert_eq!(normalized(&p.ws), normalized(&disk(&dir)));
}

#[test]
fn an_implicit_rebuild_still_checks_calls_to_old_versions() {
    let dir = project_dir(&[("t.rift", OLD), ("empty.rift", "module empty")]);
    let mut p = load(&dir);
    let ops = vec![
        Op::Add {
            file: Some("empty.rift".into()),
            module: None,
            after: None,
            text: "function z() -> I64\n{\n  return 0\n}\n".into(),
        },
        Op::Replace {
            symbol: "t.user".into(),
            text: "function user() -> I64\n{\n  return old() + old()\n}\n".into(),
            expected: p.revision("t.user").unwrap(),
        },
    ];
    let r = p.transact(ops, &opts()).unwrap();
    assert!(!r.committed, "{:?}", r.reason);
}

#[test]
fn file_rewrites_allow_renaming_callers_but_not_more_calls() {
    let dir = project_dir(&[("t.rift", OLD)]);
    let mut p = load(&dir);
    let rev = p.file_revision("t.rift").unwrap();
    let renamed_caller = OLD.replace("function user()", "function renamed()");
    let r = p
        .transact(
            vec![Op::WriteFile {
                file: "t.rift".into(),
                text: renamed_caller,
                expected: Some(rev),
            }],
            &opts(),
        )
        .unwrap();
    assert!(r.committed, "{:?}", r.reason);

    let rev = p.file_revision("t.rift").unwrap();
    let current = fs::read_to_string(dir.join("t.rift")).unwrap();
    let renamed_old_with_more_calls = current
        .replace("function old()", "function older()")
        .replace("return old()", "return older() + older()");
    let r = p
        .transact(
            vec![Op::WriteFile {
                file: "t.rift".into(),
                text: renamed_old_with_more_calls,
                expected: Some(rev),
            }],
            &opts(),
        )
        .unwrap();
    assert!(!r.committed);
    assert!(r.reason.unwrap().contains("adds calls to old versions"));
}

#[test]
fn removing_the_marker_does_not_hide_new_calls() {
    let dir = project_dir(&[("t.rift", OLD)]);
    let mut p = load(&dir);
    let ops = vec![
        Op::Replace {
            symbol: "t.old".into(),
            text: "function old() -> I64\n{\n  return 1\n}\n".into(),
            expected: p.revision("t.old").unwrap(),
        },
        Op::Replace {
            symbol: "t.user".into(),
            text: "function user() -> I64\n{\n  return old() + old()\n}\n".into(),
            expected: p.revision("t.user").unwrap(),
        },
    ];
    let r = p.transact(ops, &opts()).unwrap();
    assert!(!r.committed, "{:?}", r.reason);
    assert!(r.reason.unwrap().contains("`t.user` adds calls to `t.old`"));
}

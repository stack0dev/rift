//! Regression tests for the findings of the independent review of the phase 3b fixes.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use common::normalized;
use rift::json;
use rift::project::{Op, Project, TxOptions};
use rift::store::Workspace;

fn project_dir(files: &[(&str, &str)]) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "rift-review3c-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    fs::create_dir_all(&dir).unwrap();
    for (path, text) in files {
        let p = dir.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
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

fn replace(p: &Project, symbol: &str, text: &str) -> Op {
    Op::Replace {
        symbol: symbol.into(),
        text: text.into(),
        expected: p.revision(symbol).unwrap(),
    }
}

const F: &str = "module t\n\nfunction f() -> I64\n{\n  return 1\n}\n";

#[test]
fn a_planted_link_at_a_temporary_path_is_not_followed() {
    let outside = project_dir(&[("victim.txt", "keep me")]);
    let dir = project_dir(&[("t.rift", F)]);
    fs::create_dir_all(dir.join(".rift")).unwrap();
    let tmp = dir.join(format!(".rift/state.json.tmp-{}", std::process::id()));
    std::os::unix::fs::symlink(outside.join("victim.txt"), &tmp).unwrap();
    let p = load(&dir);
    drop(p);
    assert_eq!(
        fs::read_to_string(outside.join("victim.txt")).unwrap(),
        "keep me"
    );
    let state = dir.join(".rift/state.json");
    assert!(fs::symlink_metadata(&state).unwrap().file_type().is_file());
}

#[test]
fn every_commit_has_its_own_tag() {
    let dir = project_dir(&[("t.rift", F)]);
    let mut p = load(&dir);
    for i in 0..30 {
        let op = replace(
            &p,
            "t.f",
            &format!("function f() -> I64\n{{\n  return {i}\n}}\n"),
        );
        assert!(p.transact(vec![op], &opts()).unwrap().committed);
    }
    let journal = fs::read_to_string(dir.join(".rift/journal.jsonl")).unwrap();
    let mut tags: Vec<String> = journal
        .lines()
        .filter_map(|l| {
            let e = json::parse(l).ok()?;
            if e.get("author") != Some(&json::Json::Str("test".into())) {
                return None;
            }
            match e.get("commit") {
                Some(json::Json::Str(t)) => Some(t.clone()),
                _ => None,
            }
        })
        .collect();
    assert_eq!(tags.len(), 30);
    tags.sort();
    tags.dedup();
    assert_eq!(tags.len(), 30);
}

#[test]
fn a_half_written_journal_line_does_not_hide_the_next_entry() {
    let dir = project_dir(&[("t.rift", F)]);
    drop(load(&dir));
    let journal = dir.join(".rift/journal.jsonl");
    let mut text = fs::read_to_string(&journal).unwrap_or_default();
    text.push_str("{\"snapshot\":");
    fs::write(&journal, text).unwrap();
    let mut p = load(&dir);
    assert!(
        p.transact(
            vec![replace(
                &p,
                "t.f",
                "function f() -> I64\n{\n  return 2\n}\n"
            )],
            &opts()
        )
        .unwrap()
        .committed
    );
    let read = p.revision("t.f").unwrap();
    std::mem::forget(p);
    fs::write(dir.join("t.rift"), F.replace("return 1", "return 3")).unwrap();
    let mut p = load(&dir);
    let stale = Op::Replace {
        symbol: "t.f".into(),
        text: "function f() -> I64\n{\n  return 4\n}\n".into(),
        expected: read,
    };
    assert!(!p.transact(vec![stale], &opts()).unwrap().committed);
}

#[test]
fn text_that_returns_to_a_saved_value_still_gets_a_new_revision_after_a_crash() {
    let dir = project_dir(&[("t.rift", F)]);
    let mut p = load(&dir);
    let original = p.revision("t.f").unwrap();
    assert!(
        p.transact(
            vec![replace(
                &p,
                "t.f",
                "function f() -> I64\n{\n  return 2\n}\n"
            )],
            &opts()
        )
        .unwrap()
        .committed
    );
    assert!(
        p.transact(
            vec![replace(
                &p,
                "t.f",
                "function f() -> I64\n{\n  return 1\n}\n"
            )],
            &opts()
        )
        .unwrap()
        .committed
    );
    std::mem::forget(p);
    let mut p = load(&dir);
    let stale = Op::Replace {
        symbol: "t.f".into(),
        text: "function f() -> I64\n{\n  return 9\n}\n".into(),
        expected: original,
    };
    assert!(!p.transact(vec![stale], &opts()).unwrap().committed);
}

#[test]
fn a_fifo_cannot_block_replay_or_loading() {
    let dir = project_dir(&[("t.rift", "module t\n\nfunction main() -> Unit\n{\n}\n")]);
    let fifo = |path: &Path| {
        let status = std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success());
    };
    fifo(&dir.join("block.trace"));
    fifo(&dir.join("pipe.rift"));
    let mut p = load(&dir);
    assert!(p.ws.file_id("pipe.rift").is_none());
    let err = rift::tools::call(
        &mut p,
        "rift_run",
        &json::parse(r#"{"replay":"block.trace"}"#).unwrap(),
        "t",
    )
    .unwrap_err();
    assert!(err.contains("not a regular file"), "{err}");
}

const OLD: &str = "module t\n\nfunction f() -> I64\n{\n  return 1\n}\n\nfunction old() -> I64\nreplaced_by f\n{\n  return 0\n}\n\nfunction user() -> I64\n{\n  return f()\n}\n";

#[test]
fn swapping_names_cannot_point_an_unchanged_caller_at_an_old_version() {
    let dir = project_dir(&[("t.rift", OLD)]);
    let mut p = load(&dir);
    let ops = vec![
        replace(&p, "t.f", "function new() -> I64\n{\n  return 1\n}\n"),
        replace(
            &p,
            "t.old",
            "function f() -> I64\nreplaced_by new\n{\n  return 0\n}\n",
        ),
    ];
    let r = p.transact(ops, &opts()).unwrap();
    assert!(!r.committed, "{:?}", r.reason);
    assert!(r.reason.unwrap().contains("`t.user` adds calls to"));
}

#[test]
fn a_file_rewrite_cannot_move_a_call_to_another_old_version() {
    let two_old = "module t\n\nfunction f() -> I64\n{\n  return 1\n}\n\nfunction old() -> I64\nreplaced_by f\n{\n  return 0\n}\n\nfunction older() -> I64\nreplaced_by f\n{\n  return 0\n}\n\nfunction user() -> I64\n{\n  return old()\n}\n";
    let dir = project_dir(&[("t.rift", two_old)]);
    let mut p = load(&dir);
    let op = Op::WriteFile {
        file: "t.rift".into(),
        text: two_old.replace("return old()", "return older()"),
        expected: p.file_revision("t.rift"),
    };
    let r = p.transact(vec![op], &opts()).unwrap();
    assert!(!r.committed);
    assert!(
        r.reason
            .unwrap()
            .contains("`t.older` has 1 call(s), up from 0")
    );
}

#[test]
fn a_version_copy_keeps_the_calls_of_the_function_it_copies() {
    let src = "module t\n\nfunction f() -> I64\n{\n  return 1\n}\n\nfunction old() -> I64\nreplaced_by f\n{\n  return 0\n}\n\nfunction user() -> I64\n{\n  return old()\n}\n\nfunction caller() -> I64\n{\n  return user()\n}\n";
    let dir = project_dir(&[("t.rift", src)]);
    let mut p = load(&dir);
    let op = Op::ChangeSignature {
        symbol: "t.user".into(),
        text: "function user(n: I64) -> I64\n{\n  return n\n}\n".into(),
        expected: p.revision("t.user").unwrap(),
        keep_old: true,
    };
    let r = p.transact(vec![op.clone()], &opts()).unwrap();
    assert!(
        r.committed && r.errors == 0,
        "{:?} {:#?}",
        r.reason,
        r.new_errors
    );
    assert!(
        fs::read_to_string(dir.join("t.rift"))
            .unwrap()
            .contains("function user_v1() -> I64\nreplaced_by user\n{\n  return old()\n}")
    );

    // But the new version may not add a call on top of the copy's.
    let dir = project_dir(&[("t.rift", src)]);
    let mut p = load(&dir);
    let op = Op::ChangeSignature {
        symbol: "t.user".into(),
        text: "function user(n: I64) -> I64\n{\n  return n + old()\n}\n".into(),
        expected: p.revision("t.user").unwrap(),
        keep_old: true,
    };
    assert!(!p.transact(vec![op], &opts()).unwrap().committed);
}

#[test]
fn files_under_target_are_refused() {
    let dir = project_dir(&[("t.rift", F)]);
    let mut p = load(&dir);
    let op = Op::WriteFile {
        file: "target/b.rift".into(),
        text: "module b\n".into(),
        expected: None,
    };
    let r = p.transact(vec![op], &opts()).unwrap();
    assert!(!r.committed);
    assert!(r.reason.unwrap().contains("target/"));
    let fresh = Workspace::build(
        vec![(
            "t.rift".into(),
            fs::read_to_string(dir.join("t.rift")).unwrap(),
        )],
        1,
    )
    .0;
    assert_eq!(normalized(&p.ws), normalized(&fresh));
}

//! Regression tests for the findings of the independent review of the write-ahead log.

mod common;

use std::fs;
use std::hash::Hasher;
use std::path::Path;

use common::TestDir;
use rift::json::Json;
use rift::lexer::Fnv;
use rift::project::{Op, Project, TxOptions};
use rift::wal;

fn project_dir(files: &[(&str, &str)]) -> TestDir {
    TestDir::with_files("rift-review-wal", files)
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

fn hash(text: &str) -> u64 {
    let mut h = Fnv::new();
    h.write(text.as_bytes());
    h.finish()
}

fn read(dir: &Path, rel: &str) -> String {
    fs::read_to_string(dir.join(rel)).unwrap()
}

fn wal_len(dir: &Path) -> u64 {
    fs::metadata(dir.join(".rift/wal.log")).map_or(0, |m| m.len())
}

const A1: &str = "module a\n\nfunction x() -> I64\n{\n  return 1\n}\n";
const A2: &str = "module a\n\nfunction x() -> I64\n{\n  return 2\n}\n";
const A3: &str = "module a\n\nfunction x() -> I64\n{\n  return 3\n}\n";
const B1: &str = "module b\n\nfunction y() -> I64\n{\n  return 1\n}\n";
const B2: &str = "module b\n\nfunction y() -> I64\n{\n  return 2\n}\n";

fn log_commit(dir: &Path, tag: &str, snapshot: u64, files: &[(&str, Option<&str>, &str)]) {
    let entry = Json::Object(vec![
        ("snapshot".into(), Json::Num(snapshot.to_string())),
        ("author".into(), Json::Str("test".into())),
        ("commit".into(), Json::Str(tag.into())),
    ]);
    let header = wal::Header {
        tag,
        entry: &entry,
        files: files
            .iter()
            .map(|(p, old, new)| (*p, old.map(hash), new.len() as u64))
            .collect(),
    };
    let mut bytes = fs::read(dir.join(".rift/wal.log")).unwrap_or_default();
    wal::write_record(&mut bytes, &header, |i, out| {
        out.write_all(files[i].2.as_bytes())?;
        Ok(hash(files[i].2))
    })
    .unwrap();
    fs::create_dir_all(dir.join(".rift")).unwrap();
    fs::write(dir.join(".rift/wal.log"), bytes).unwrap();
}

fn replace_with(p: &mut Project, value: u32) {
    let op = Op::Replace {
        symbol: "a.x".into(),
        text: format!("function x() -> I64\n{{\n  return {value}\n}}\n"),
        expected: p.revision("a.x").unwrap(),
    };
    assert!(p.transact(vec![op], &opts()).unwrap().committed);
}

/// Commits new files at paths where directories stand, so placing them fails.
fn unplaced_project(dir: &Path, names: &[(&str, &str)]) -> Project {
    let mut p = load(dir);
    for (name, _) in names {
        fs::create_dir(dir.join(name)).unwrap();
    }
    let ops = names
        .iter()
        .map(|(name, text)| Op::WriteFile {
            file: (*name).into(),
            text: (*text).into(),
            expected: None,
        })
        .collect();
    let r = p.transact(ops, &opts()).unwrap();
    assert!(r.committed, "{:?}", r.reason);
    assert_eq!(r.warnings.len(), names.len());
    p
}

#[test]
fn a_parent_swapped_for_a_link_during_a_commit_cannot_send_the_write_outside() {
    use std::os::unix::fs::symlink;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let base = project_dir(&[]);
    let root = base.join("project");
    let outside = base.join("outside");
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(root.join("sub/a.rift"), A1).unwrap();
    fs::write(outside.join("a.rift"), "outside original").unwrap();
    let mut p = load(&root);
    let (swap_root, swap_outside) = (root.clone(), outside.clone());
    let ready = Arc::new(AtomicBool::new(false));
    let swapped = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let (r_flag, s_flag, d_flag) = (Arc::clone(&ready), Arc::clone(&swapped), Arc::clone(&done));
    let attacker = std::thread::spawn(move || {
        r_flag.store(true, Ordering::Release);
        let start = std::time::Instant::now();
        let mut polls = 0u32;
        while !d_flag.load(Ordering::Acquire) {
            for ent in fs::read_dir(swap_root.join("sub")).unwrap() {
                let name = ent.unwrap().file_name();
                if name.to_string_lossy().contains(".tmp-") {
                    fs::write(swap_outside.join(&name), "outside replacement").unwrap();
                    fs::rename(swap_root.join("sub"), swap_root.join(".moved")).unwrap();
                    symlink(&swap_outside, swap_root.join("sub")).unwrap();
                    s_flag.store(true, Ordering::Release);
                    return;
                }
            }
            assert!(start.elapsed().as_secs() < 30);
            polls = polls.wrapping_add(1);
            if polls.is_multiple_of(32) {
                std::thread::yield_now();
            } else {
                std::hint::spin_loop();
            }
        }
    });
    while !ready.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    let commit_start = std::time::Instant::now();
    for attempt in 0..256 {
        if swapped.load(Ordering::Acquire) || commit_start.elapsed().as_secs() >= 20 {
            break;
        }
        std::thread::yield_now();
        let text = format!("{A2}// {}\n", "x".repeat(16 * 1024 * 1024 + attempt));
        let op = Op::WriteFile {
            file: "sub/a.rift".into(),
            text,
            expected: p.file_revision("sub/a.rift"),
        };
        let _ = p.transact(vec![op], &opts());
    }
    done.store(true, Ordering::Release);
    attacker.join().unwrap();
    assert!(
        swapped.load(Ordering::Acquire),
        "attacker did not observe a temporary file during commit"
    );
    assert_eq!(read(&outside, "a.rift"), "outside original");
    for e in fs::read_dir(&outside).unwrap() {
        let name = e.unwrap().file_name().to_string_lossy().into_owned();
        if name.contains(".tmp-") {
            assert_eq!(read(&outside, &name), "outside replacement");
        }
    }
    p.abandon();
}

#[test]
fn a_failed_recovery_keeps_the_log() {
    use std::os::unix::fs::symlink;
    let dir = project_dir(&[("a.rift", A1), ("b.rift", B1)]);
    drop(load(&dir));
    log_commit(
        &dir,
        "T1",
        1,
        &[("a.rift", Some(A1), A2), ("b.rift", Some(B1), B2)],
    );
    fs::remove_file(dir.join("b.rift")).unwrap();
    symlink(dir.join("a.rift"), dir.join("b.rift")).unwrap();
    assert!(Project::load(&dir, 1).is_err());
    assert!(wal_len(&dir) > 0);
    fs::remove_file(dir.join("b.rift")).unwrap();
    fs::write(dir.join("b.rift"), B1).unwrap();
    drop(load(&dir));
    assert_eq!(read(&dir, "a.rift"), A2);
    assert_eq!(read(&dir, "b.rift"), B2);
}

#[test]
fn a_record_with_a_foreign_tag_is_refused_without_changes() {
    let dir = project_dir(&[("a.rift", A1)]);
    drop(load(&dir));
    log_commit(&dir, "../bad", 1, &[("a.rift", Some(A1), A2)]);
    let len = wal_len(&dir);
    let err = Project::load(&dir, 1).err().unwrap();
    assert!(err.contains("tag"), "{err}");
    assert_eq!(wal_len(&dir), len);
    assert_eq!(read(&dir, "a.rift"), A1);
}

#[test]
fn a_record_naming_a_path_outside_is_refused() {
    let dir = project_dir(&[("a.rift", A1)]);
    drop(load(&dir));
    log_commit(&dir, "T1", 1, &[("../escape.rift", None, A2)]);
    assert!(Project::load(&dir, 1).is_err());
    assert!(!dir.parent().unwrap().join("escape.rift").exists());
}

#[test]
fn a_second_instance_cannot_open_the_project() {
    let dir = project_dir(&[("a.rift", A1)]);
    let p = load(&dir);
    let err = Project::load(&dir, 1).err().unwrap();
    assert!(err.contains("another Rift process"), "{err}");
    drop(p);
    drop(load(&dir));
}

#[test]
fn a_failed_retry_keeps_every_unwritten_file() {
    let dir = project_dir(&[]);
    let mut p = unplaced_project(&dir, &[("a.rift", A2), ("b.rift", B2)]);
    assert!(p.checkpoint().is_err());
    fs::remove_dir(dir.join("a.rift")).unwrap();
    fs::remove_dir(dir.join("b.rift")).unwrap();
    p.checkpoint().unwrap();
    assert_eq!(wal_len(&dir), 0);
    assert_eq!(read(&dir, "a.rift"), A2);
    assert_eq!(read(&dir, "b.rift"), B2);
}

#[test]
fn a_retry_keeps_a_copy_of_outside_text() {
    let dir = project_dir(&[]);
    let mut p = unplaced_project(&dir, &[("a.rift", A2)]);
    fs::remove_dir(dir.join("a.rift")).unwrap();
    fs::write(dir.join("a.rift"), A3).unwrap();
    assert!(p.sync().unwrap());
    let kept: Vec<_> = fs::read_dir(dir.join(".rift/recovered"))
        .unwrap()
        .map(|e| e.unwrap().path().join("a.rift"))
        .collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(fs::read_to_string(&kept[0]).unwrap(), A3);
}

#[test]
fn reopening_after_an_internal_error_writes_nothing_from_memory() {
    let dir = project_dir(&[]);
    let mut p = unplaced_project(&dir, &[("a.rift", A2)]);
    fs::remove_dir(dir.join("a.rift")).unwrap();
    // A request that panicked after changing the workspace, before logging it.
    let id = p.resolve("a.x").unwrap();
    p.ws.replace_def(id, "function x() -> I64\n{\n  return 99\n}\n".into());
    p.reopen().unwrap();
    assert_eq!(read(&dir, "a.rift"), A2);
    assert!(
        p.ws.def_text(p.resolve("a.x").unwrap())
            .contains("return 2")
    );
    drop(p);
    assert_eq!(read(&dir, "a.rift"), A2);
}

#[test]
fn a_repaired_journal_does_not_lower_the_snapshot() {
    let dir = project_dir(&[("a.rift", A1)]);
    let mut p = load(&dir);
    let journal = dir.join(".rift/journal.jsonl");
    let init = fs::read(&journal).unwrap();
    fs::remove_file(&journal).unwrap();
    fs::create_dir(&journal).unwrap();
    replace_with(&mut p, 2);
    fs::remove_dir(&journal).unwrap();
    fs::write(&journal, init).unwrap();
    replace_with(&mut p, 3);
    let seen = p.revision("a.x").unwrap();
    p.save().unwrap();
    p.abandon();
    fs::remove_file(dir.join(".rift/state.json")).unwrap();
    fs::write(dir.join("a.rift"), A1).unwrap();
    let mut p = load(&dir);
    assert_ne!(p.revision("a.x"), Some(seen));
    let op = Op::Replace {
        symbol: "a.x".into(),
        text: "function x() -> I64\n{\n  return 9\n}\n".into(),
        expected: seen,
    };
    assert!(!p.transact(vec![op], &opts()).unwrap().committed);
}

#[test]
fn a_failed_sync_shows_no_new_revision() {
    let dir = project_dir(&[("a.rift", A1)]);
    let mut p = load(&dir);
    let before = p.revision("a.x");
    fs::remove_file(dir.join(".rift/wal.log")).unwrap();
    fs::create_dir(dir.join(".rift/wal.log")).unwrap();
    fs::write(dir.join("a.rift"), A2).unwrap();
    assert!(p.sync().is_err());
    assert!(p.sync().is_err());
    assert_eq!(p.revision("a.x"), before);
    assert!(
        p.ws.def_text(p.resolve("a.x").unwrap())
            .contains("return 1")
    );
    p.abandon();
}

#[test]
fn recovery_flushes_files_whose_text_already_matches() {
    // The flush itself is checked with a system-call trace (see the review notes); this
    // checks the file stays committed when recovery finds it already in place.
    let dir = project_dir(&[("a.rift", A1)]);
    let mut p = load(&dir);
    replace_with(&mut p, 2);
    p.abandon();
    drop(load(&dir));
    assert_eq!(read(&dir, "a.rift"), A2);
    assert_eq!(wal_len(&dir), 0);
}

//! Crash recovery through the write-ahead log, `.rift/wal.log`.

use std::fs;
use std::hash::Hasher;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use rift::json::{self, Json};
use rift::lexer::Fnv;
use rift::project::{Op, Project, TxOptions};
use rift::wal;

fn project_dir(files: &[(&str, &str)]) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "rift-wal-{}-{}",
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

/// Appends a committed record to the log, the way `persist` does before it puts the
/// files in place. Each file is (path, old text, new text).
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

fn journal_tags(dir: &Path) -> Vec<String> {
    read(dir, ".rift/journal.jsonl")
        .lines()
        .filter_map(|l| match json::parse(l).ok()?.get("commit") {
            Some(Json::Str(t)) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_logged_commit_whose_files_did_not_reach_the_disk_is_finished_on_load() {
    let dir = project_dir(&[("a.rift", A1), ("b.rift", B1)]);
    drop(load(&dir));
    log_commit(
        &dir,
        "T1",
        1,
        &[("a.rift", Some(A1), A2), ("b.rift", Some(B1), B2)],
    );
    // Power loss: a.rift kept its old text; b.rift was renamed but its data was lost.
    fs::write(dir.join("b.rift"), "").unwrap();
    let p = load(&dir);
    assert_eq!(read(&dir, "a.rift"), A2);
    assert_eq!(read(&dir, "b.rift"), B2);
    assert!(
        p.ws.def_text(p.resolve("b.y").unwrap())
            .contains("return 2")
    );
    assert!(journal_tags(&dir).contains(&"T1".to_string()));
    assert_eq!(wal_len(&dir), 0);
    assert!(!dir.join(".rift/recovered").exists());
}

#[test]
fn a_record_cut_short_is_dropped() {
    let dir = project_dir(&[("a.rift", A1)]);
    drop(load(&dir));
    log_commit(&dir, "T1", 1, &[("a.rift", Some(A1), A2)]);
    let path = dir.join(".rift/wal.log");
    let mut bytes = fs::read(&path).unwrap();
    bytes.truncate(bytes.len() - 3);
    fs::write(&path, bytes).unwrap();
    let p = load(&dir);
    assert_eq!(read(&dir, "a.rift"), A1);
    assert!(!journal_tags(&dir).contains(&"T1".to_string()));
    assert_eq!(wal_len(&dir), 0);
    assert_eq!(p.snapshot, 0);
}

#[test]
fn a_record_with_damaged_file_bytes_is_dropped() {
    let dir = project_dir(&[("a.rift", A1)]);
    drop(load(&dir));
    log_commit(&dir, "T1", 1, &[("a.rift", Some(A1), A2)]);
    let path = dir.join(".rift/wal.log");
    let mut bytes = fs::read(&path).unwrap();
    let at = bytes.windows(8).position(|w| w == b"return 2").unwrap();
    bytes[at + 7] = b'9';
    fs::write(&path, bytes).unwrap();
    load(&dir);
    assert_eq!(read(&dir, "a.rift"), A1);
}

#[test]
fn an_outside_change_is_kept_as_a_copy_when_recovery_replaces_it() {
    let dir = project_dir(&[("a.rift", A1)]);
    drop(load(&dir));
    log_commit(&dir, "T1", 1, &[("a.rift", Some(A1), A2)]);
    let outside = "module a\n\nfunction x() -> I64\n{\n  return 77\n}\n";
    fs::write(dir.join("a.rift"), outside).unwrap();
    load(&dir);
    assert_eq!(read(&dir, "a.rift"), A2);
    assert_eq!(read(&dir, ".rift/recovered/T1/a.rift"), outside);
    assert!(read(&dir, ".rift/journal.jsonl").contains("\"author\":\"recovery\""));
}

#[test]
fn text_from_an_earlier_record_is_not_taken_for_an_outside_change() {
    let dir = project_dir(&[("a.rift", A1)]);
    drop(load(&dir));
    log_commit(&dir, "T1", 1, &[("a.rift", Some(A1), A2)]);
    log_commit(&dir, "T2", 2, &[("a.rift", Some(A2), A3)]);
    fs::write(dir.join("a.rift"), A2).unwrap();
    let p = load(&dir);
    assert_eq!(read(&dir, "a.rift"), A3);
    assert!(!dir.join(".rift/recovered").exists());
    let tags = journal_tags(&dir);
    let t1 = tags.iter().position(|t| t == "T1").unwrap();
    assert_eq!(tags[t1 + 1], "T2");
    assert!(p.snapshot >= 2);
}

#[test]
fn a_real_commit_survives_losing_its_file_write() {
    let dir = project_dir(&[("a.rift", A1)]);
    let mut p = load(&dir);
    let op = Op::Replace {
        symbol: "a.x".into(),
        text: "function x() -> I64\n{\n  return 2\n}\n".into(),
        expected: p.revision("a.x").unwrap(),
    };
    let r = p.transact(vec![op], &opts()).unwrap();
    assert!(r.committed && r.warnings.is_empty(), "{:?}", r.reason);
    assert!(wal_len(&dir) > 0);
    // A crash before any checkpoint, and the rename never reached the disk.
    p.abandon();
    fs::write(dir.join("a.rift"), A1).unwrap();
    let p = load(&dir);
    assert_eq!(read(&dir, "a.rift"), A2);
    assert!(
        p.ws.def_text(p.resolve("a.x").unwrap())
            .contains("return 2")
    );
}

#[test]
fn a_checkpoint_empties_the_log() {
    let dir = project_dir(&[("a.rift", A1)]);
    let mut p = load(&dir);
    for i in 2..5 {
        let op = Op::Replace {
            symbol: "a.x".into(),
            text: format!("function x() -> I64\n{{\n  return {i}\n}}\n"),
            expected: p.revision("a.x").unwrap(),
        };
        assert!(p.transact(vec![op], &opts()).unwrap().committed);
    }
    assert!(wal_len(&dir) > 0);
    p.save().unwrap();
    assert_eq!(wal_len(&dir), 0);
    assert_eq!(journal_tags(&dir).len(), 4);
}

#[test]
fn an_outside_change_seen_by_sync_is_not_undone_by_a_later_crash() {
    let dir = project_dir(&[("a.rift", A1)]);
    let mut p = load(&dir);
    let op = Op::Replace {
        symbol: "a.x".into(),
        text: "function x() -> I64\n{\n  return 2\n}\n".into(),
        expected: p.revision("a.x").unwrap(),
    };
    assert!(p.transact(vec![op], &opts()).unwrap().committed);
    fs::write(dir.join("a.rift"), A3).unwrap();
    assert!(p.sync().unwrap());
    p.abandon();
    load(&dir);
    assert_eq!(read(&dir, "a.rift"), A3);
    assert!(!dir.join(".rift/recovered").exists());
}

#[test]
fn a_snapshot_found_on_disk_is_not_handed_out_again_after_losing_the_journal() {
    let dir = project_dir(&[("a.rift", A1)]);
    let mut p = load(&dir);
    let journal_at_start = read(&dir, ".rift/journal.jsonl");
    fs::write(dir.join("a.rift"), A2).unwrap();
    assert!(p.sync().unwrap());
    let seen = p.revision("a.x").unwrap();
    p.abandon();
    // Power loss: the journal append and the state file did not reach the disk.
    fs::write(dir.join(".rift/journal.jsonl"), journal_at_start).unwrap();
    let _ = fs::remove_file(dir.join(".rift/state.json"));
    fs::write(dir.join("a.rift"), A3).unwrap();
    let mut p = load(&dir);
    let stale = Op::Replace {
        symbol: "a.x".into(),
        text: "function x() -> I64\n{\n  return 9\n}\n".into(),
        expected: seen,
    };
    assert!(!p.transact(vec![stale], &opts()).unwrap().committed);
    assert_eq!(read(&dir, "a.rift"), A3);
}

#[test]
fn a_journal_that_cannot_be_written_does_not_undo_the_commit() {
    let dir = project_dir(&[("a.rift", A1)]);
    let mut p = load(&dir);
    let journal = dir.join(".rift/journal.jsonl");
    let saved = read(&dir, ".rift/journal.jsonl");
    fs::remove_file(&journal).unwrap();
    fs::create_dir(&journal).unwrap();
    let op = Op::Replace {
        symbol: "a.x".into(),
        text: "function x() -> I64\n{\n  return 2\n}\n".into(),
        expected: p.revision("a.x").unwrap(),
    };
    let r = p.transact(vec![op], &opts()).unwrap();
    assert!(r.committed);
    assert_eq!(read(&dir, "a.rift"), A2);
    // The checkpoint cannot finish while the journal is missing the entry.
    assert!(p.save().is_err());
    assert!(wal_len(&dir) > 0);
    fs::remove_dir(&journal).unwrap();
    fs::write(&journal, saved).unwrap();
    p.save().unwrap();
    assert_eq!(wal_len(&dir), 0);
    assert_eq!(journal_tags(&dir).len(), 2);
}

/// Changes `return 2` to `return 9` in the first record that holds it.
fn damage_first_return(dir: &Path) {
    let path = dir.join(".rift/wal.log");
    let mut bytes = fs::read(&path).unwrap();
    let at = bytes.windows(8).position(|w| w == b"return 2").unwrap();
    bytes[at + 7] = b'9';
    fs::write(&path, bytes).unwrap();
}

#[test]
fn damage_before_a_later_commit_stops_the_project_from_opening() {
    let dir = project_dir(&[("a.rift", A1), ("b.rift", B1)]);
    drop(load(&dir));
    log_commit(&dir, "T1", 1, &[("a.rift", Some(A1), A2)]);
    log_commit(&dir, "T2", 2, &[("b.rift", Some(B1), B2)]);
    damage_first_return(&dir);
    let before = fs::read(dir.join(".rift/wal.log")).unwrap();
    let err = match Project::load(&dir, 1) {
        Ok(_) => panic!("a log damaged before a complete commit must not open"),
        Err(e) => e,
    };
    assert!(err.contains("wal.log") && err.contains("damaged"), "{err}");
    assert_eq!(fs::read(dir.join(".rift/wal.log")).unwrap(), before);
    assert_eq!(read(&dir, "a.rift"), A1);
    assert_eq!(read(&dir, "b.rift"), B1);
    let tags = journal_tags(&dir);
    assert!(!tags.contains(&"T1".to_string()) && !tags.contains(&"T2".to_string()));
}

#[test]
fn damage_in_the_first_of_three_commits_names_the_next_complete_one() {
    let dir = project_dir(&[("a.rift", A1), ("b.rift", B1)]);
    drop(load(&dir));
    log_commit(&dir, "T1", 1, &[("a.rift", Some(A1), A2)]);
    let second = wal_len(&dir);
    log_commit(&dir, "T2", 2, &[("b.rift", Some(B1), B2)]);
    log_commit(&dir, "T3", 3, &[("a.rift", Some(A2), A3)]);
    damage_first_return(&dir);
    let err = match Project::load(&dir, 1) {
        Ok(_) => panic!("a log damaged before a complete commit must not open"),
        Err(e) => e,
    };
    assert!(err.contains("damaged at byte 0"), "{err}");
    assert!(
        err.contains(&format!("a complete commit follows at byte {second}")),
        "{err}"
    );
}

#[test]
fn magic_bytes_inside_file_text_are_not_a_later_commit() {
    let dir = project_dir(&[("a.rift", A1)]);
    drop(load(&dir));
    // A line that starts with the log's magic string (`MAGIC` in src/wal.rs). It is not
    // a record, so the cut-short commit around it is dropped as usual.
    let text = format!("{A2}RIFT-WAL not a record\n");
    log_commit(&dir, "T1", 1, &[("a.rift", Some(A1), &text)]);
    let path = dir.join(".rift/wal.log");
    let mut bytes = fs::read(&path).unwrap();
    bytes.truncate(bytes.len() - 3);
    fs::write(&path, bytes).unwrap();
    let p = load(&dir);
    assert_eq!(read(&dir, "a.rift"), A1);
    assert_eq!(wal_len(&dir), 0);
    assert_eq!(p.snapshot, 0);
}

#[test]
fn a_stopped_project_does_not_save_state() {
    let dir = project_dir(&[("a.rift", A1)]);
    let mut p = load(&dir);
    let op = Op::Replace {
        symbol: "a.x".into(),
        text: "function x() -> I64\n{\n  return 2\n}\n".into(),
        expected: p.revision("a.x").unwrap(),
    };
    assert!(p.transact(vec![op], &opts()).unwrap().committed);
    let state = dir.join(".rift/state.json");
    let before = fs::read(&state).ok();
    // Another process replaces the lock, so Rift must stop writing.
    let lock = dir.join(".rift/lock");
    fs::remove_file(&lock).unwrap();
    fs::write(&lock, b"").unwrap();
    assert!(p.save().is_err());
    assert_eq!(fs::read(&state).ok(), before);
    p.abandon();
}

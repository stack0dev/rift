//! Regression tests for the second review of the write-ahead log and the formatter, and
//! for the review of the linter.

mod common;

use std::fs;
use std::hash::Hasher;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use rift::format::{format_chunk, format_file};
use rift::json::Json;
use rift::lexer::Fnv;
use rift::project::{Op, Project, TxOptions};
use rift::wal;

fn dir() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!(
        "rift-review-wal2-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    fs::create_dir_all(&d).unwrap();
    d
}

fn hash(s: &str) -> u64 {
    let mut h = Fnv::new();
    h.write(s.as_bytes());
    h.finish()
}

const A: &str = "module a\n\nfunction x() -> I64\n{\n  return 1\n}\n";
const B: &str = "module a\n\nfunction x() -> I64\n{\n  return 2\n}\n";

/// Logs a committed record T1 that changes each file from `A` to its text.
fn record(d: &Path, files: &[(&str, &str)]) {
    let entry = Json::Object(vec![
        ("snapshot".into(), Json::Num("1".into())),
        ("commit".into(), Json::Str("T1".into())),
    ]);
    let head = wal::Header {
        tag: "T1",
        entry: &entry,
        files: files
            .iter()
            .map(|(p, t)| (*p, Some(hash(A)), t.len() as u64))
            .collect(),
    };
    let mut bytes = Vec::new();
    wal::write_record(&mut bytes, &head, |i, out| {
        out.write_all(files[i].1.as_bytes())?;
        Ok(hash(files[i].1))
    })
    .unwrap();
    fs::write(d.join(".rift/wal.log"), bytes).unwrap();
}

fn replace(p: &mut Project) -> rift::project::TxResult {
    let op = Op::Replace {
        symbol: "a.x".into(),
        expected: p.revision("a.x").unwrap(),
        text: "function x() -> I64\n{\n  return 2\n}\n".into(),
    };
    p.transact(vec![op], &TxOptions::default()).unwrap()
}

#[test]
fn a_hard_linked_log_is_refused_and_the_other_file_is_kept() {
    let d = dir();
    let root = d.join("project");
    fs::create_dir_all(root.join(".rift")).unwrap();
    let outside = d.join("outside");
    fs::write(&outside, "external data").unwrap();
    fs::hard_link(&outside, root.join(".rift/wal.log")).unwrap();
    let err = Project::load(&root, 1).err().unwrap();
    assert!(err.contains("hard link"), "{err}");
    assert_eq!(fs::read_to_string(&outside).unwrap(), "external data");
}

#[test]
fn fmt_does_not_follow_a_linked_directory() {
    use std::os::unix::fs::symlink;
    let d = dir();
    let root = d.join("project");
    let outside = d.join("outside");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&outside).unwrap();
    let src = "module a\nfunction x()->I64\n{\nreturn 1\n}\n";
    fs::write(outside.join("a.rift"), src).unwrap();
    symlink(&outside, root.join("linked")).unwrap();
    let r = std::process::Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("fmt")
        .arg(&root)
        .output()
        .unwrap();
    assert!(r.status.success());
    assert_eq!(fs::read_to_string(outside.join("a.rift")).unwrap(), src);
}

#[test]
fn fmt_does_not_write_through_a_planted_temporary_link() {
    let d = dir();
    let src = d.join("a.rift");
    let outside = d.join("outside");
    fs::write(&src, "module a\nfunction x()->I64\n{\nreturn 1\n}\n").unwrap();
    fs::write(&outside, "outside data").unwrap();
    // The shell execs Rift, so both have the same process id.
    let status = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("ln -s \"$2\" \"$1.fmt-$$\"; exec \"$3\" fmt \"$1\"")
        .arg("sh")
        .arg(&src)
        .arg(&outside)
        .arg(env!("CARGO_BIN_EXE_rift"))
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(fs::read_to_string(&outside).unwrap(), "outside data");
    assert!(fs::symlink_metadata(&src).unwrap().file_type().is_file());
    assert!(
        fs::read_to_string(&src)
            .unwrap()
            .contains("function x() -> I64")
    );
}

#[test]
fn a_second_recovery_keeps_every_outside_version() {
    let d = dir();
    fs::write(d.join("a.rift"), A).unwrap();
    drop(Project::load(&d, 1).unwrap());
    record(&d, &[("a.rift", B), ("z.rift", B)]);
    fs::write(d.join("a.rift"), "first outside text").unwrap();
    fs::create_dir(d.join("z.rift")).unwrap();
    assert!(Project::load(&d, 1).is_err());
    fs::write(d.join("a.rift"), "second outside text").unwrap();
    assert!(Project::load(&d, 1).is_err());
    let kept = d.join(".rift/recovered/T1");
    assert_eq!(
        fs::read_to_string(kept.join("a.rift")).unwrap(),
        "first outside text"
    );
    assert_eq!(
        fs::read_to_string(kept.join("a.rift.1")).unwrap(),
        "second outside text"
    );
}

#[test]
fn rift_files_cannot_be_replaced_through_write_rift_file() {
    let d = dir();
    fs::write(d.join("a.rift"), A).unwrap();
    let p = Project::load(&d, 1).unwrap();
    for name in [
        "lock",
        "wal.log",
        "journal.jsonl",
        "state.json",
        "recovered/x",
    ] {
        assert!(p.write_rift_file(name, b"").is_err(), "{name}");
    }
}

#[test]
fn a_replaced_lock_stops_the_first_project_from_writing() {
    let d = dir();
    fs::write(d.join("a.rift"), A).unwrap();
    let mut p = Project::load(&d, 1).unwrap();
    fs::remove_file(d.join(".rift/lock")).unwrap();
    let q = Project::load(&d, 1).unwrap();
    let r = replace(&mut p);
    assert!(!r.committed);
    assert!(r.reason.unwrap().contains("lock"));
    assert_eq!(fs::read_to_string(d.join("a.rift")).unwrap(), A);
    p.abandon();
    drop(q);
}

/// Needs the fault injector: see tests/fault/fail_flush.c. Run with
/// `DYLD_INSERT_LIBRARIES=target/fail_flush.dylib RIFT_FAULT_MARKER=<path>
/// cargo test --test review_wal2 -- --ignored`.
#[test]
#[ignore = "needs tests/fault/fail_flush.dylib"]
fn a_commit_that_cannot_be_undone_for_certain_stops_writing() {
    let d = dir();
    fs::write(d.join("a.rift"), A).unwrap();
    let mut p = Project::load(&d, 1).unwrap();
    let marker = std::env::var("RIFT_FAULT_MARKER").unwrap();
    fs::write(&marker, b"armed").unwrap();
    let r = replace(&mut p);
    fs::remove_file(&marker).unwrap();
    assert!(!r.committed);
    let reason = r.reason.unwrap();
    assert!(!reason.contains("nothing was changed"), "{reason}");
    assert!(reason.contains("may still apply"), "{reason}");
    // Nothing more is written until the project is opened again.
    let again = replace(&mut p);
    assert!(!again.committed);
    assert!(p.checkpoint().is_err());
    p.abandon();
    // Recovery settles the outcome: the complete record applies.
    drop(Project::load(&d, 1).unwrap());
    assert_eq!(fs::read_to_string(d.join("a.rift")).unwrap(), B);
}

#[test]
fn formatting_keeps_definition_boundaries() {
    let s = "module m\n\nextern \n function f() -> I64\n";
    assert_eq!(format_file(s), s);
}

#[test]
fn text_that_does_not_lex_is_returned_unchanged() {
    let s = "function x() -> Text { return \"unfinished   ";
    assert_eq!(format_chunk(s), s);
    assert_eq!(format_file(s), s);
}

#[test]
fn spacing_leaves_an_unfinished_text_literal_alone() {
    for rebuild in [false, true] {
        let d = dir();
        let src = format!("{A}\nfunction y() -> Text {{ return \"unfinished   ");
        fs::write(d.join("a.rift"), &src).unwrap();
        let mut p = Project::load(&d, 1).unwrap();
        let before = p.ws.def_text(p.resolve("a.y").unwrap()).to_owned();
        let mut ops = vec![Op::Replace {
            symbol: "a.x".into(),
            expected: p.revision("a.x").unwrap(),
            text: "function x() -> I64\n{\n  return 2\n}\n".into(),
        }];
        if rebuild {
            ops.push(Op::WriteFile {
                file: "b.rift".into(),
                expected: None,
                text: "module b\n".into(),
            });
        }
        assert!(
            p.transact(ops, &TxOptions::default()).unwrap().committed,
            "rebuild {rebuild}"
        );
        // A final newline may follow; the literal's spaces stay.
        let after = p.ws.def_text(p.resolve("a.y").unwrap());
        assert_eq!(after.trim_end_matches('\n'), before);
        p.abandon();
    }
}

#[test]
fn a_journal_line_cut_inside_a_character_does_not_block_recovery() {
    let d = dir();
    fs::write(d.join("a.rift"), A).unwrap();
    let mut p = Project::load(&d, 1).unwrap();
    assert!(replace(&mut p).committed);
    p.abandon();
    let path = d.join(".rift/journal.jsonl");
    let mut bytes = fs::read(&path).unwrap();
    bytes.extend_from_slice(b"{\"author\":\"\xc3");
    fs::write(&path, bytes).unwrap();
    drop(Project::load(&d, 1).unwrap());
    assert_eq!(fs::read_to_string(d.join("a.rift")).unwrap(), B);
}

#[test]
fn deeply_nested_type_arguments_format_in_linear_time() {
    let depth = 32_000;
    let src = format!(
        "module m\n\ntype X = {}B{}\n",
        "A<".repeat(depth),
        ">".repeat(depth)
    );
    let start = std::time::Instant::now();
    let _ = format_file(&src);
    assert!(start.elapsed().as_millis() < 300, "{:?}", start.elapsed());
}

// Linter review.

fn lint_fixed(src: &str) -> String {
    let found: Vec<_> = common::diags(src)
        .into_iter()
        .filter(|d| d.code == "LNT004")
        .collect();
    assert_eq!(found.len(), 1, "{found:#?}");
    let mut files = vec![("test.rift".to_string(), src.to_string())];
    common::apply(&mut files, &found[0].repairs[0]);
    files.pop().unwrap().1
}

#[test]
fn a_grouped_comparison_keeps_its_parentheses() {
    let src = "module t\n\nfunction f(a: I64, b: I64) -> Bool\n{\n  return !(a < b == true)\n}\n";
    let out = lint_fixed(src);
    assert!(out.contains("return !(a < b)"), "{out}");
    assert!(common::codes(&out).is_empty(), "{:?}", common::codes(&out));
}

#[test]
fn parentheses_in_comments_do_not_confuse_the_repair() {
    let src =
        "module t\n\nfunction f() -> Bool\n{\n  return (1 // (\n  ) < (2 // )\n  ) == false\n}\n";
    let out = lint_fixed(src);
    assert!(
        common::codes(&out).is_empty(),
        "{out}\n{:?}",
        common::codes(&out)
    );
}

#[test]
fn signature_errors_suppress_lints() {
    let src =
        "module t\n\nfunction f(x: I64, x: I64) -> I64\n{\n  const extra = 1\n  return x\n}\n";
    assert_eq!(common::codes(src), vec!["NAM002"]);
}

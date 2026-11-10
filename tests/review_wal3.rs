//! Regression tests for the third review of the write-ahead log, file safety, and the
//! formatter. The ignored tests need a fault injector: `sh tests/fault/run.sh`.

mod common;

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use rift::project::{Op, Project, TxOptions};

const A: &str = "module a\n\nfunction x() -> I64\n{\n  return 1\n}\n";

fn dir() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!(
        "rift-review-wal3-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    fs::create_dir_all(&d).unwrap();
    d
}

fn replace(p: &mut Project, n: u32) -> rift::project::TxResult {
    p.transact(
        vec![Op::Replace {
            symbol: "a.x".into(),
            expected: p.revision("a.x").unwrap(),
            text: format!("function x() -> I64\n{{\n  return {n}\n}}\n"),
        }],
        &TxOptions::default(),
    )
    .unwrap()
}

fn write_z(p: &mut Project) -> rift::project::TxResult {
    p.transact(
        vec![Op::WriteFile {
            file: "z.rift".into(),
            expected: None,
            text: "module z\n".into(),
        }],
        &TxOptions::default(),
    )
    .unwrap()
}

#[test]
fn only_traces_and_daemon_json_can_be_written_in_rift() {
    let d = dir();
    fs::write(d.join("a.rift"), A).unwrap();
    let mut p = Project::load(&d, 1).unwrap();
    assert!(replace(&mut p, 2).committed);
    let len = fs::metadata(d.join(".rift/wal.log")).unwrap().len();
    for name in [
        "WAL.LOG",
        "Lock",
        "JOURNAL.jsonl",
        "State.json",
        "traces",
        "traces/a/b",
    ] {
        assert!(p.write_rift_file(name, b"").is_err(), "{name}");
    }
    assert_eq!(fs::metadata(d.join(".rift/wal.log")).unwrap().len(), len);
    p.write_rift_file("traces/run.trace", b"x").unwrap();
    p.write_rift_file("daemon.json", b"{}").unwrap();
    p.abandon();
}

#[test]
fn a_replaced_rift_directory_stops_the_first_project_from_writing() {
    let d = dir();
    fs::write(d.join("a.rift"), A).unwrap();
    let mut p = Project::load(&d, 1).unwrap();
    fs::rename(d.join(".rift"), d.join(".old-rift")).unwrap();
    let mut q = Project::load(&d, 1).unwrap();
    let r = replace(&mut p, 2);
    assert!(!r.committed);
    assert!(r.reason.unwrap().contains("`.rift`"));
    assert!(replace(&mut q, 3).committed);
    p.abandon();
    q.abandon();
}

#[test]
#[ignore = "needs tests/fault/fail_checkpoint.c"]
fn a_failed_checkpoint_does_not_hide_a_later_commit() {
    let d = dir();
    fs::write(d.join("a.rift"), A).unwrap();
    let mut p = Project::load(&d, 1).unwrap();
    assert!(replace(&mut p, 2).committed);
    let marker = std::env::var("RIFT_FAULT_MARKER").unwrap();
    fs::write(&marker, b"armed").unwrap();
    assert!(p.checkpoint().is_err());
    fs::remove_file(&marker).unwrap();
    // A directory blocks placement, so only the log record can bring the file back.
    fs::create_dir(d.join("z.rift")).unwrap();
    let r = write_z(&mut p);
    assert!(r.committed, "{:?}", r.reason);
    let bytes = fs::read(d.join(".rift/wal.log")).unwrap();
    assert_eq!(rift::wal::read_records(&bytes).records.len(), 1);
    p.abandon();
    fs::remove_dir(d.join("z.rift")).unwrap();
    Project::load(&d, 1).unwrap().abandon();
    assert_eq!(fs::read_to_string(d.join("z.rift")).unwrap(), "module z\n");
}

#[test]
#[ignore = "needs tests/fault/fail_backup.c"]
fn a_backup_that_could_not_be_flushed_is_flushed_before_replacing() {
    let d = dir();
    fs::write(d.join("a.rift"), A).unwrap();
    let mut p = Project::load(&d, 1).unwrap();
    assert!(replace(&mut p, 2).committed);
    p.abandon();
    fs::write(d.join("a.rift"), "outside bytes").unwrap();
    let marker = std::env::var("RIFT_FAULT_MARKER").unwrap();
    fs::write(&marker, b"armed").unwrap();
    assert!(Project::load(&d, 1).is_err());
    // The copy still cannot be flushed, so the file is not replaced.
    assert!(Project::load(&d, 1).is_err());
    assert_eq!(
        fs::read_to_string(d.join("a.rift")).unwrap(),
        "outside bytes"
    );
    fs::remove_file(&marker).unwrap();
    Project::load(&d, 1).unwrap().abandon();
    assert!(
        fs::read_to_string(d.join("a.rift"))
            .unwrap()
            .contains("return 2")
    );
}

#[test]
fn spacing_leaves_a_definition_that_does_not_lex_alone() {
    let d = dir();
    let src = format!("{A}\nfunction y() -> Text {{ return \"unfinished\\");
    fs::write(d.join("a.rift"), src).unwrap();
    let mut p = Project::load(&d, 1).unwrap();
    let id = p.resolve("a.y").unwrap();
    let before = p.ws.def_text(id).to_owned();
    let rev = p.revision("a.y");
    assert!(replace(&mut p, 2).committed);
    assert_eq!(p.ws.def_text(id), before);
    assert_eq!(p.revision("a.y"), rev);
    p.abandon();
}

#[test]
fn lint_suppression_matches_a_cold_build_after_edits() {
    let src =
        "module t\n\nfunction f(x: I64, x: I64) -> I64\n{\n  const extra = 1\n  return x\n}\n";
    let mut ws = common::build(&[("a.rift", src)]);
    let id = ws.lookup("t", "f").unwrap();
    for def in [
        "function f(x: I64) -> I64\n{\n  const extra = 1\n  return x\n}\n",
        "function f(x: I64, x: I64) -> I64\n{\n  const extra = 1\n  return x\n}\n",
    ] {
        ws.replace_def(id, def.into());
        assert_eq!(
            common::normalized(&ws),
            common::normalized(&common::cold_rebuild(&ws))
        );
    }
}

#[test]
fn nested_and_broken_angles_keep_the_parse_and_are_stable() {
    for expr in [
        "first<A<B<C>>>(x)",
        "first<A<B<C>> (x)",
        "a < b < c > d > e",
        "a < b<c> > (d)",
        "A < b < c > d > (e)",
        "a < b, > (c)",
        "A < B < C > >",
        "a < B<C> + d",
        "A < B, C",
        "(f)<A<B>>(x)",
        "first <\n A<B>\n>(x)",
        "a\n< B > (c)",
    ] {
        let s = format!("module m\n\nfunction f() -> I64\n{{\n return {expr}\n}}\n");
        let out = rift::format::format_file(&s);
        assert_eq!(rift::format::format_file(&out), out, "{s}");
        let codes = |t: &str| {
            common::diags(t)
                .into_iter()
                .map(|d| (d.code, d.message))
                .collect::<Vec<_>>()
        };
        assert_eq!(codes(&s), codes(&out), "{s}\n{out}");
    }
}

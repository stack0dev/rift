use rift::{
    fsafe::Dir,
    project::{Op, Project, TxOptions},
};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

const A: &str = "module a\n\nfunction x() -> I64\n{\n  return 1\n}\n";

fn dir() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(format!(
            "review-wal4-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn replace(p: &Project, n: u32) -> Op {
    Op::Replace {
        symbol: "a.x".into(),
        expected: p.revision("a.x").unwrap(),
        text: format!("function x() -> I64\n{{\n  return {n}\n}}\n"),
    }
}

#[test]
fn shortened_log_rejects_commit_without_extending_log() {
    let d = dir();
    fs::write(d.join("a.rift"), A).unwrap();
    let mut p = Project::load(&d, 1).unwrap();
    assert!(
        p.transact(vec![replace(&p, 2)], &TxOptions::default())
            .unwrap()
            .committed
    );
    let before = fs::read(d.join("a.rift")).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(d.join(".rift/wal.log"))
        .unwrap()
        .set_len(1)
        .unwrap();
    let result = p
        .transact(vec![replace(&p, 3)], &TxOptions::default())
        .unwrap();
    assert!(!result.committed);
    assert!(result.reason.unwrap().contains("shorter"));
    assert_eq!(fs::metadata(d.join(".rift/wal.log")).unwrap().len(), 1);
    assert_eq!(fs::read(d.join("a.rift")).unwrap(), before);
    assert!(p.checkpoint().is_err());
    p.abandon();
}

#[test]
fn directory_identity_rejects_missing_replaced_and_linked_entries() {
    let d = dir();
    fs::create_dir(d.join("child")).unwrap();
    let root = Dir::open(&d).unwrap();
    let child = root.child("child", false).unwrap();
    assert!(root.is_child("child", &child).unwrap());
    fs::rename(d.join("child"), d.join("old")).unwrap();
    assert!(!root.is_child("child", &child).unwrap());
    std::os::unix::fs::symlink("old", d.join("child")).unwrap();
    assert!(!root.is_child("child", &child).unwrap());
    fs::remove_file(d.join("child")).unwrap();
    fs::create_dir(d.join("child")).unwrap();
    assert!(!root.is_child("child", &child).unwrap());
    assert!(root.is_child("old", &child).unwrap());
}

#[test]
fn malformed_suffix_survives_rebuild_and_changes_revision_when_edited() {
    for suffix in ["\"unfinished\\", "\"unfinished   ", "\"unfinished\\\n  "] {
        let d = dir();
        fs::write(
            d.join("a.rift"),
            format!("{A}\nfunction y() -> Text {{ return {suffix}"),
        )
        .unwrap();
        let mut p = Project::load(&d, 1).unwrap();
        let before = p.ws.def_text(p.resolve("a.y").unwrap()).to_owned();
        let rev = p.revision("a.y");
        let ops = vec![
            replace(&p, 2),
            Op::WriteFile {
                file: "b.rift".into(),
                expected: None,
                text: "module b\n".into(),
            },
        ];
        assert!(p.transact(ops, &TxOptions::default()).unwrap().committed);
        assert_eq!(p.ws.def_text(p.resolve("a.y").unwrap()), before);
        assert_eq!(p.revision("a.y"), rev);
        p.checkpoint().unwrap();
        let mut text = fs::read_to_string(d.join("a.rift")).unwrap();
        text.push(' ');
        fs::write(d.join("a.rift"), text).unwrap();
        assert!(p.sync().unwrap());
        assert_ne!(p.revision("a.y"), rev);
        p.abandon();
    }
}

#[test]
fn explicit_formatter_path_follows_linked_parent_as_documented() {
    let d = dir();
    fs::create_dir(d.join("root")).unwrap();
    fs::create_dir(d.join("outside")).unwrap();
    std::os::unix::fs::symlink("../outside", d.join("root/link")).unwrap();
    let src = "module a\nfunction x()->I64\n{\nreturn 1\n}\n";
    fs::write(d.join("outside/a.rift"), src).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("fmt")
        .arg(d.join("root/link/a.rift"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}", out);
    assert_ne!(fs::read_to_string(d.join("outside/a.rift")).unwrap(), src);
}

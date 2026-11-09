//! Independent tests for LNT005.

mod common;

use common::*;
use rift::diag::is_lint;
use rift::store::{Located, Workspace};

const LIB: &str =
    "module lib\n\ntype Size = nominal I64\n\nfunction one() -> I64\n{\n  return 1\n}\n";
const UNUSED: &str = "function f() -> I64\n{\n  return 2\n}\n";
const USED: &str = "function f() -> I64\n{\n  return lib.one()\n}\n";

fn workspace(body: &str) -> Workspace {
    build(&[
        ("lib.rift", LIB),
        ("t.rift", &format!("module t\nimport lib\n\n{body}")),
    ])
}

fn imports(ws: &Workspace) -> Vec<Located> {
    diags_of(ws)
        .into_iter()
        .filter(|d| d.code == "LNT005")
        .collect()
}

fn consistent(ws: &Workspace) {
    assert_eq!(normalized(ws), normalized(&cold_rebuild(ws)));
    assert_eq!(
        ws.errors(),
        ws.diagnostics()
            .into_iter()
            .filter(|d| !is_lint(d.code))
            .collect::<Vec<_>>()
    );
}

#[test]
fn repair_preserves_comments_between_import_and_module_name() {
    let src = "module t\nimport // Keep this file-level note.\n  lib\n\nfunction f() -> I64\n{\n  return 2\n}\n";
    let ws = build(&[("lib.rift", LIB), ("t.rift", src)]);
    assert!(ws.errors().is_empty(), "{:?}", ws.errors());
    let found = imports(&ws);
    assert_eq!(found.len(), 1);
    let mut files = vec![
        ("lib.rift".to_owned(), LIB.to_owned()),
        ("t.rift".to_owned(), src.to_owned()),
    ];
    apply(&mut files, &found[0].repairs[0]);
    let fixed = build(
        &files
            .iter()
            .map(|(p, t)| (p.as_str(), t.as_str()))
            .collect::<Vec<_>>(),
    );
    assert!(fixed.errors().is_empty());
    assert!(imports(&fixed).is_empty());
    assert!(
        files[1].1.contains("// Keep this file-level note."),
        "repair deleted a comment:\n{}",
        files[1].1
    );
}

#[test]
fn import_use_follows_all_store_edit_operations() {
    let mut ws = workspace(USED);
    let f = ws.lookup("t", "f").unwrap();
    let file = ws.file_id("t.rift").unwrap();
    for body in [
        UNUSED,
        USED,
        "function f() -> I64\n{\n return missing()\n}\n",
        UNUSED,
    ] {
        ws.replace_def(f, body.into());
        consistent(&ws);
    }
    assert_eq!(imports(&ws).len(), 1);
    let text = "function g(n: lib.Size) -> I64\n{\n return n.value\n}\n";
    let (g, _) = ws.insert_def(file, 0, text.into());
    assert!(imports(&ws).is_empty());
    consistent(&ws);
    ws.remove_def(g);
    assert_eq!(imports(&ws).len(), 1);
    consistent(&ws);
    ws.revive_def(g, file, 0, text.into());
    assert!(imports(&ws).is_empty());
    consistent(&ws);
    ws.remove_def(g);
    ws.add_def(file, text.into());
    assert!(imports(&ws).is_empty());
    consistent(&ws);
}

#[test]
fn import_use_follows_project_commit_rollback_preamble_and_sync() {
    use rift::project::{Op, Project, TxOptions};
    let dir = std::env::temp_dir().join(format!("rift-review-lnt5-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("lib.rift"), LIB).unwrap();
    std::fs::write(
        dir.join("t.rift"),
        format!("module t\nimport lib\n\n{USED}"),
    )
    .unwrap();
    let mut p = Project::load(&dir, 1).unwrap();
    let options = TxOptions {
        reject_new_errors: true,
        ..TxOptions::default()
    };
    for (body, committed, count) in [
        (UNUSED, true, 1),
        ("function f() -> I64\n{\n return missing()\n}\n", false, 1),
        (USED, true, 0),
    ] {
        let op = Op::Replace {
            symbol: "t.f".into(),
            text: body.into(),
            expected: p.revision("t.f").unwrap(),
        };
        assert_eq!(p.transact(vec![op], &options).unwrap().committed, committed);
        assert_eq!(imports(&p.ws).len(), count);
        consistent(&p.ws);
        assert_eq!(
            p.errors(),
            p.diagnostics()
                .into_iter()
                .filter(|d| !is_lint(d.code))
                .collect::<Vec<_>>()
        );
    }
    let op = Op::WriteFile {
        file: "t.rift".into(),
        text: format!("module t\n\n{UNUSED}"),
        expected: p.file_revision("t.rift"),
    };
    assert!(p.transact(vec![op], &options).unwrap().committed);
    assert!(imports(&p.ws).is_empty());
    consistent(&p.ws);
    std::fs::write(
        dir.join("t.rift"),
        format!("module t\nimport lib\n\n{UNUSED}"),
    )
    .unwrap();
    assert!(p.sync().unwrap());
    assert_eq!(imports(&p.ws).len(), 1);
    consistent(&p.ws);
}

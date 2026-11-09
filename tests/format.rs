//! The formatter through transactions and the CLI.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use rift::format::{format_chunk, format_file};
use rift::project::{Op, Project, TxOptions};

fn project_dir(files: &[(&str, &str)]) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "rift-format-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    fs::create_dir_all(&dir).unwrap();
    for (path, text) in files {
        fs::write(dir.join(path), text).unwrap();
    }
    dir
}

fn opts() -> TxOptions {
    TxOptions {
        author: "test".into(),
        ..TxOptions::default()
    }
}

const A: &str = "module a\n\nfunction x() -> I64\n{\n  return 1\n}\n";

#[test]
fn a_transaction_writes_formatted_text() {
    let dir = project_dir(&[("a.rift", A)]);
    let mut p = Project::load(&dir, 1).unwrap();
    let ops = vec![
        Op::Replace {
            symbol: "a.x".into(),
            text: "function x( )->I64\n{\n        return 1+ 2 // sum\n}".into(),
            expected: p.revision("a.x").unwrap(),
        },
        Op::Add {
            file: Some("a.rift".into()),
            module: None,
            after: None,
            text: "function y(n:I64)->I64\n{\nreturn n*2\n}".into(),
        },
    ];
    let r = p.transact(ops, &opts()).unwrap();
    assert!(r.committed && r.errors == 0, "{:?}", r.reason);
    assert_eq!(
        fs::read_to_string(dir.join("a.rift")).unwrap(),
        "module a\n\nfunction x() -> I64\n{\n  return 1 + 2 // sum\n}\n\nfunction y(n: I64) -> I64\n{\n  return n * 2\n}\n"
    );
}

#[test]
fn a_file_write_is_formatted() {
    let dir = project_dir(&[("a.rift", A)]);
    let mut p = Project::load(&dir, 1).unwrap();
    let op = Op::WriteFile {
        file: "b.rift".into(),
        text: "module b\n\n\n\nfunction z()->Text\n{\n    return \"a   b\"\n}\n\n\n".into(),
        expected: None,
    };
    assert!(p.transact(vec![op], &opts()).unwrap().committed);
    assert_eq!(
        fs::read_to_string(dir.join("b.rift")).unwrap(),
        "module b\n\nfunction z() -> Text\n{\n  return \"a   b\"\n}\n"
    );
}

#[test]
fn formatting_is_stable() {
    let src = "module m\n\ntype Pair<A, B> = record {\n  first: A\n  second: B\n}\n\nfunction swap<A, B>(p: Pair<A, B>) -> Pair<B, A>\n{\n  return Pair<B, A> { first: p.second, second: p.first }\n}\n\nfunction neg(x: I64) -> I64\nrequires x > -100\n{\n  const xs = [1, -2, 3]\n  return -x * (x - 1)\n}\n";
    assert_eq!(format_file(src), src);
}

#[test]
fn comments_keep_their_lines() {
    let src = "function f() -> Unit\n{\n// first\n  print(\"x\")   // after\n\n\n  // last\n}";
    assert_eq!(
        format_chunk(src),
        "function f() -> Unit\n{\n  // first\n  print(\"x\") // after\n\n  // last\n}"
    );
}

#[test]
fn the_cli_checks_and_writes() {
    let dir = project_dir(&[(
        "a.rift",
        "module a\n\nfunction x() -> I64\n{\nreturn 1\n}\n",
    )]);
    let rift = env!("CARGO_BIN_EXE_rift");
    let check = std::process::Command::new(rift)
        .args(["fmt", "--check"])
        .arg(&dir)
        .output()
        .unwrap();
    assert_eq!(check.status.code(), Some(1));
    let write = std::process::Command::new(rift)
        .arg("fmt")
        .arg(&dir)
        .output()
        .unwrap();
    assert!(write.status.success());
    assert_eq!(fs::read_to_string(dir.join("a.rift")).unwrap(), A);
    let again = std::process::Command::new(rift)
        .args(["fmt", "--check"])
        .arg(&dir)
        .output()
        .unwrap();
    assert_eq!(again.status.code(), Some(0));
}

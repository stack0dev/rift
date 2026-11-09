//! The programs in `examples/` check clean, are formatted, and give the expected output.

use std::io::Write;
use std::process::{Command, Stdio};

fn rift() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rift"))
}

fn example(name: &str) -> String {
    format!("{}/examples/{name}", env!("CARGO_MANIFEST_DIR"))
}

/// Runs `rift run DIR -- ARGS` with `input` on standard input.
fn run(dir: &str, args: &[&str], input: &str) -> (String, String, Option<i32>) {
    let mut child = rift()
        .arg("run")
        .arg(example(dir))
        .arg("--")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
        out.status.code(),
    )
}

#[test]
fn every_example_checks_clean_and_is_formatted() {
    for dir in ["wordcount", "orders", "calc"] {
        let out = rift().arg("check").arg(example(dir)).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && text.contains("0 error(s), 0 lint(s)"),
            "{dir}: {text}"
        );
        let out = rift()
            .args(["fmt", "--check"])
            .arg(example(dir))
            .output()
            .unwrap();
        assert!(out.status.success(), "{dir} is not formatted");
    }
}

#[test]
fn wordcount_counts_words_in_files() {
    let path = std::env::temp_dir().join(format!("rift-wordcount-{}.txt", std::process::id()));
    std::fs::write(&path, "The cat. the DOG, the cat's toy!\nDog dog").unwrap();
    let (out, _, status) = run("wordcount", &[path.to_str().unwrap(), "--top", "2"], "");
    assert_eq!(status, Some(0));
    assert_eq!(out, "3 the\n3 dog\n");
    let (_, err, status) = run("wordcount", &[], "");
    assert_eq!(status, Some(2));
    assert_eq!(err, "usage: wordcount FILE... [--top N]\n");
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn orders_summarizes_json() {
    let (out, _, status) = run("orders", &[&example("orders/orders.json")], "");
    assert_eq!(status, Some(0));
    assert_eq!(
        out,
        "[{\"customer\":\"bob\",\"orders\":1,\"total\":125.0},{\"customer\":\"ada\",\"orders\":2,\"total\":45.0},{\"customer\":\"cy\",\"orders\":1,\"total\":0.0}]\n"
    );
    let bad = std::env::temp_dir().join(format!("rift-orders-{}.json", std::process::id()));
    std::fs::write(&bad, r#"[{"id": 1, "customer": 5, "items": []}]"#).unwrap();
    let (_, err, status) = run("orders", &[bad.to_str().unwrap()], "");
    assert_eq!(status, Some(1));
    assert_eq!(err, "field `customer` must be text\n");
    std::fs::remove_file(&bad).unwrap();
}

#[test]
fn calc_evaluates_lines() {
    let (out, _, status) = run(
        "calc",
        &[],
        "1 + 2 * 3\n(1 + 2) * -3\n10 / (5 - 5)\n2 *\n7 % 4 - -1\n\nx\n9223372036854775807 + 1\n-(-9223372036854775807 - 1)\n",
    );
    assert_eq!(status, Some(0));
    assert_eq!(
        out,
        "7\n-9\nerror: division by zero\nerror: the expression ends too early\n4\nerror: unexpected character `x`\nerror: the result does not fit in I64\nerror: the result does not fit in I64\n"
    );
}

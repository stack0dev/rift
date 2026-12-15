//! The programs in `examples/` check clean, are formatted, and give the expected output.

mod common;

use std::io::Write;
use std::process::{Command, Stdio};

use common::TestDir;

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
    for dir in [
        "wordcount",
        "config",
        "orders",
        "calc",
        "todo",
        "linecount",
        "kv",
        "kv_fixed",
        "kv_load",
        "studio",
    ] {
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
fn the_benchmark_programs_check_clean_and_are_formatted() {
    for path in ["bench/lang/rift", "bench/lang/run.rift", "bench/harness"] {
        let path = format!("{}/{path}", env!("CARGO_MANIFEST_DIR"));
        let out = rift().arg("check").arg(&path).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && text.contains("0 error(s), 0 lint(s)"),
            "{path}: {text}"
        );
        let out = rift().args(["fmt", "--check"]).arg(&path).output().unwrap();
        assert!(out.status.success(), "{path} is not formatted");
    }
}

#[test]
fn wordcount_counts_words_in_files() {
    let dir = TestDir::new("rift-wordcount");
    let path = dir.join("words.txt");
    std::fs::write(&path, "The cat. the DOG, the cat's toy!\nDog dog").unwrap();
    let (out, _, status) = run("wordcount", &[path.to_str().unwrap(), "--top", "2"], "");
    assert_eq!(status, Some(0));
    assert_eq!(out, "3 the\n3 dog\n");
    let (_, err, status) = run("wordcount", &[], "");
    assert_eq!(status, Some(2));
    assert_eq!(err, "usage: wordcount FILE... [--top N]\n");
}

#[test]
fn linecount_counts_the_lines_of_each_file_in_a_task_of_its_own() {
    let dir = TestDir::new("rift-linecount");
    let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
    std::fs::write(&a, "one\ntwo\n").unwrap();
    std::fs::write(&b, "three").unwrap();
    let missing = dir.join("missing.txt");
    let names = [a, missing.clone(), b].map(|p| p.to_str().unwrap().to_string());
    let args: Vec<&str> = names.iter().map(String::as_str).collect();
    let (out, err, status) = run("linecount", &args, "");
    assert_eq!(status, Some(1));
    assert_eq!(out, format!("2 {}\n1 {}\n3 total\n", names[0], names[2]));
    assert_eq!(
        err,
        format!("cannot read `{}`: No such file or directory\n", names[1])
    );
    let (_, err, status) = run("linecount", &[], "");
    assert_eq!(status, Some(2));
    assert_eq!(err, "usage: linecount FILE...\n");
}

#[test]
fn orders_summarizes_json() {
    let (out, _, status) = run("orders", &[&example("orders/orders.json")], "");
    assert_eq!(status, Some(0));
    assert_eq!(
        out,
        "[{\"customer\":\"bob\",\"orders\":1,\"total\":125.0},{\"customer\":\"ada\",\"orders\":2,\"total\":45.0},{\"customer\":\"cy\",\"orders\":1,\"total\":0.0}]\n"
    );
    let dir = TestDir::new("rift-orders");
    let bad = dir.join("bad.json");
    std::fs::write(&bad, r#"[{"id": 1, "customer": 5, "items": []}]"#).unwrap();
    let (_, err, status) = run("orders", &[bad.to_str().unwrap()], "");
    assert_eq!(status, Some(1));
    assert_eq!(err, "field `customer` must be text\n");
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

#[test]
fn todo_keeps_tasks_in_a_json_file() {
    let dir = TestDir::new("rift-todo");
    let path = dir.join("todo.json");
    let p = path.to_str().unwrap();
    assert_eq!(run("todo", &[p, "list"], "").0, "no tasks\n");
    assert_eq!(run("todo", &[p, "add", "buy", "milk"], "").0, "added 1\n");
    assert_eq!(
        run("todo", &[p, "add", "write", "tests"], "").0,
        "added 2\n"
    );
    assert_eq!(run("todo", &[p, "done", "1"], "").0, "done 1: buy milk\n");
    assert_eq!(
        run("todo", &[p, "list"], "").0,
        "1 [x] buy milk\n2 [ ] write tests\n"
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "[{\"text\":\"buy milk\",\"done\":true},{\"text\":\"write tests\",\"done\":false}]\n"
    );
    let (_, err, status) = run("todo", &[p, "done", "9"], "");
    assert_eq!((err.as_str(), status), ("there is no task 9\n", Some(1)));
    std::fs::write(&path, "{").unwrap();
    let (_, err, status) = run("todo", &[p, "list"], "");
    assert_eq!(status, Some(1));
    assert!(err.starts_with("invalid JSON: "), "{err}");
}

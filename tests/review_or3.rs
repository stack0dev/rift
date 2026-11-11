//! Regression tests for the third review of CLO001 repairs and match limits.
mod common;
use common::*;
use rift::host::LiveHost;
use rift::vm::{self, Limits};

fn main_body(body: &str) -> String {
    format!("module t\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n")
}

fn run(src: &str) -> String {
    let ws = build(&[("test.rift", src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}\n{src}");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    vm::run(
        &ws,
        ws.lookup("t", "main").unwrap(),
        Vec::new(),
        &mut host,
        Limits::default(),
    )
    .unwrap();
    drop(host);
    String::from_utf8(out).unwrap()
}

/// Apply one repair per check. Stop after the expected number of repairs.
/// The bound makes a repair cycle fail instead of running without an end.
fn repair_all(mut src: String, count: usize) -> String {
    for round in 0..=count {
        let found: Vec<_> = diags(&src)
            .into_iter()
            .filter(|d| !rift::diag::is_lint(d.code))
            .collect();
        if found.is_empty() {
            assert_eq!(round, count, "took {round} rounds");
            return src;
        }
        assert_eq!(found[0].code, "CLO001", "{:#?}", found[0]);
        assert_eq!(found[0].repairs.len(), 1, "{:#?}", found[0]);
        let mut files = vec![("test.rift".to_string(), src)];
        apply(&mut files, &found[0].repairs[0]);
        src = files.remove(0).1;
    }
    panic!("errors remain after {count} rounds:\n{src}");
}

#[test]
fn clo_nested_mixed_levels_preserve_values() {
    let src = main_body(
        "  var a = 1\n  var b = 2\n  const outer = fn() -> I64 {\n    var c = 3\n    var d = 4\n    const inner = fn() -> I64 { return a + c + b + d + a + c }\n    c = 30\n    d = 40\n    return inner()\n  }\n  a = 10\n  b = 20\n  print(text_of_int(outer()))",
    );
    for expr in ["a + c + b + d + a + c", "c + a + b + d + a + c"] {
        let case = src.replace("a + c + b + d + a + c", expr);
        assert_eq!(run(&repair_all(case, 2)), "14\n");
    }
}

#[test]
fn long_text_match_obeys_time_budget() {
    // There are 71,994,000 pairs, below the new comparison limit. Comparing two texts by
    // hash first takes the same time however long their common prefix is; comparing
    // their bytes scans the prefix. The scan is in the standard library, where nothing
    // counts it, so the test reads the CPU time of this thread at prefixes of 512 and
    // 2,048 bytes. Parsing and hashing grow with the prefix too, but take a small part
    // of the time.
    let check = |prefix_len: u64| {
        let prefix = "x".repeat(prefix_len as usize);
        let mut src = String::from("module t\nfunction dispatch(x: Text) -> I64 {\n  match x {\n");
        for i in 0..12000 {
            src.push_str(&format!("    \"{prefix}{i:05}\" => return {i}\n"));
        }
        src.push_str("    _ => return -1\n  }\n}\n");
        let (ws, _) = rift::store::Workspace::build(vec![("test.rift".into(), src)], 1);
        let errors: Vec<_> = diags_of(&ws)
            .into_iter()
            .filter(|d| !rift::diag::is_lint(d.code))
            .collect();
        // A fast MAT006 rejection also satisfies the budget.
        assert!(errors.iter().all(|d| d.code == "MAT006"), "{errors:#?}");
    };
    let short = least_cpu_time(|| check(512));
    let long = least_cpu_time(|| check(2048));
    eprintln!("{short:?} at 512 bytes, {long:?} at 2048 bytes");
    assert!(
        long < short * 2,
        "a prefix four times as long took {long:?} instead of {short:?}"
    );
}

#[test]
fn clo_repairs_preserve_values_in_each_control_flow_body() {
    let bodies = [
        ("if true {", "}"),
        ("if false {} else if true {", "}"),
        ("if false {} else {", "}"),
        (
            "match Some(0) {\n    Some(_) => {",
            "}\n    None => {}\n  }",
        ),
        ("for i in [0, 1] {", "}"),
        ("while a < 2 {", "}"),
    ];
    for (open, close) in bodies {
        let src = main_body(&format!(
            "  var a = 0\n  var b = 10\n  {open}\n    a = a + 1\n    b = b + 1\n    const fs = [fn() -> I64 {{ return a + b + a }}, fn() -> I64 {{ return b + a + b }}]\n    const f = fs[0]\n    const g = fs[1]\n    print(text_of_int(f() + g()))\n  {close}"
        ));
        let expected = if open.starts_with("for") || open.starts_with("while") {
            "36\n42\n"
        } else {
            "36\n"
        };
        assert_eq!(run(&repair_all(src, 2)), expected, "{open}");
    }
}

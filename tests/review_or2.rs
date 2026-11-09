//! Regression tests for the second review of CLO001 repairs and match limits.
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

/// Applies the first CLO001 repair, checks again, and repeats until no error is left:
/// the supported way to apply repairs, since each is computed against the current
/// text. `count` is how many rounds it should take.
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
fn clo_repairs_from_one_check_share_a_statement() {
    let src = main_body(
        "  var a = 1\n  var b = 2\n  const f = fn() -> I64 {\n    return a + b\n  }\n  print(text_of_int(f()))",
    );
    // One diagnostic names both variables, and its repair copies both.
    assert_eq!(run(&repair_all(src, 1)), "3\n");
}

#[test]
fn clo_repairs_from_one_check_cover_two_values_on_one_statement() {
    let src = main_body(
        "  var n = 1\n  const fs = [fn() -> I64 {\n    return n\n  }, fn() -> I64 {\n    return n\n  }]\n  const f = fs[0]\n  const g = fs[1]\n  print(text_of_int(f() + g()))",
    );
    assert_eq!(run(&repair_all(src, 2)), "2\n");
}

#[test]
fn clo_repairs_from_one_check_cover_nested_function_values() {
    let src = main_body(
        "  var n = 1\n  const outer = fn() -> I64 {\n    var m = 2\n    const inner = fn() -> I64 {\n      return m\n    }\n    return n + inner()\n  }\n  print(text_of_int(outer()))",
    );
    assert_eq!(run(&repair_all(src, 2)), "3\n");
}

#[test]
fn nested_literal_dispatch_fits_comparison_limit() {
    let mut src = String::from(
        "module t\nfunction dispatch(x: Option<Option<Option<Text>>>) -> I64 {\n  match x {\n",
    );
    for i in 0..6000 {
        src.push_str(&format!(
            "    Some(Some(Some(\"command_{i}\"))) => return {i}\n"
        ));
    }
    src.push_str("    _ => return -1\n  }\n}\n");
    let errors: Vec<_> = diags(&src)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
}

#[test]
fn clo_copy_placement_preserves_values_in_control_flow() {
    let cases = [
        (
            "  var n = 1\n  for i in [1, 2] {\n    n = i\n    const f = fn() -> I64 { return n }\n    print(text_of_int(f()))\n  }",
            "1\n2\n",
        ),
        (
            "  var n = 1\n  for f in [fn() -> I64 { return n }] {\n    n = 2\n    print(text_of_int(f()))\n  }",
            "1\n",
        ),
        (
            "  var n = 1\n  if false { n = 2 } else if list_any<I64>([0], fn(x: I64) -> Bool { return n == 1 }) {\n    print(text_of_int(n))\n  }",
            "1\n",
        ),
        (
            "  var n = 1\n  match Some(2) {\n    Some(i) => {\n      n = i\n      const f = fn() -> I64 { return n }\n      print(text_of_int(f()))\n    }\n    None => {}\n  }",
            "2\n",
        ),
        (
            "  var n = 1\n  const outer = fn() -> I64 {\n    var m = 2\n    m = 3\n    const inner = fn() -> I64 { return m }\n    return inner()\n  }\n  print(text_of_int(outer()))",
            "3\n",
        ),
    ];
    for (body, expected) in cases {
        let src = main_body(body);
        let fixed = repair_fixes(&[("test.rift", &src)], "CLO001");
        assert_eq!(run(&fixed[0].1), expected, "{body}");
    }
}

#[test]
fn clo_copy_is_not_inserted_before_an_assignment_on_the_same_line() {
    let src = main_body(
        "  var n = 1\n  n = 2 const f = fn() -> I64 { return n }\n  print(text_of_int(f()))",
    );
    let found: Vec<_> = diags(&src)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].code, "CLO001");
    assert!(found[0].repairs.is_empty());
}

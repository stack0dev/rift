//! Regression tests for the nested pattern review.
mod common;

use common::*;

#[test]
fn repair_covers_partial_cases_as_well_as_absent_cases() {
    let src = "module t\n\nfunction f(x: Option<Bool>) -> Unit {\n  match x {\n    Some(true) => {}\n  }\n}\n";
    repair_fixes(&[("t.rift", src)], "MAT001");
}

#[test]
fn repair_covers_cases_beyond_the_witness_limit() {
    let mut src = String::from("module t\n\ntype Choice = union {\n");
    for i in 0..18 {
        src.push_str(&format!("  Case{i}\n"));
    }
    src.push_str(
        "}\n\nfunction f(x: Choice) -> Unit {\n  match x {\n    Choice.Case0 => {}\n  }\n}\n",
    );
    repair_fixes(&[("t.rift", &src)], "MAT001");
}

#[test]
fn long_nested_literal_dispatch_fits_the_work_budget() {
    let mut src = String::from("module t\n\nfunction f(x: Option<Text>) -> I64 {\n  match x {\n");
    for i in 0..5000 {
        src.push_str(&format!("    Some(\"cmd{i}\") => return {i}\n"));
    }
    src.push_str("    _ => return -1\n  }\n}\n");
    let errors: Vec<_> = diags(&src)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
}

fn run(src: &str) -> String {
    let ws = build(&[("t.rift", src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let mut out = Vec::new();
    let mut host = rift::host::LiveHost::new(&mut out, false);
    rift::vm::run(
        &ws,
        ws.lookup("t", "main").unwrap(),
        Vec::new(),
        &mut host,
        rift::vm::Limits::default(),
    )
    .unwrap();
    drop(host);
    String::from_utf8(out).unwrap()
}

#[test]
fn literal_boundaries_and_text_escapes_run_correctly() {
    let src = r#"module t

function signed(n: I64) -> Text {
  match n {
    -9223372036854775808 => return "min"
    -1 => return "negative"
    0 => return "zero"
    _ => return "other"
  }
}

function unsigned(n: U64) -> Text {
  match n {
    9223372036854775808 => return "high"
    18446744073709551615 => return "max"
    _ => return "other"
  }
}

function small(n: I32, b: U8) -> Text {
  match n {
    -2147483648 => {
      match b {
        255 => return "limits"
        _ => return "other"
      }
    }
    2147483647 => return "max32"
    _ => return "other"
  }
}

function escaped(s: Text) -> Text {
  match s {
    "a\n\t\"\\" => return "escaped"
    _ => return "other"
  }
}

function main() -> Unit
effects { io }
{
  print(signed(-9223372036854775808))
  print(signed(-1))
  print(signed(0))
  print(unsigned(9223372036854775808))
  print(unsigned(18446744073709551615))
  print(small(-2147483648, 255))
  print(small(2147483647, 0))
  print(escaped("a\n\t\"\\"))
}
"#;
    assert_eq!(
        run(src),
        "min\nnegative\nzero\nhigh\nmax\nlimits\nmax32\nescaped\n"
    );
    for (ty, value) in [
        ("I32", "2147483648"),
        ("I32", "-2147483649"),
        ("U8", "256"),
        ("U8", "-1"),
        ("U64", "-1"),
    ] {
        let src = format!(
            "module t\n\nfunction f(n: {ty}) -> Unit {{\n  match n {{\n    {value} => {{}}\n    _ => {{}}\n  }}\n}}\n"
        );
        assert!(codes(&src).contains(&"TYP010"), "{ty}: {value}");
    }
}

#[test]
fn nested_bindings_keep_values_live_and_check_tags_first() {
    let src = r#"module t

type Node = union {
  End
  Values(List<I64>)
}

function inspect(x: Option<Node>) -> Text {
  match x {
    Some(Node.Values(t)) => return text_of_int(t[0] + t[0])
    Some(Node.End) => return "end"
    None => return "none"
  }
}

function main() -> Unit
effects { io }
{
  const x = Some(Node.Values([7]))
  print(inspect(None))
  print(inspect(Some(Node.End)))
  for _ in [0, 1] {
    match x {
      Some(Node.Values(t)) => print(text_of_int(t[0]))
      Some(t) => print(inspect(Some(t)))
      None => print("none")
    }
  }
  print(inspect(x))
}
"#;
    assert_eq!(run(src), "none\nend\n7\n7\n14\n");
    let src = "module t\n\ntype Pair = union {\n  Both(Option<I64>, I64)\n}\n\nfunction f(x: Pair) -> Unit {\n  match x {\n    Pair.Both(Some(a), a) => {}\n    _ => {}\n  }\n}\n";
    assert!(codes(src).contains(&"NAM006"));
}

#[test]
fn nested_union_edits_match_a_fresh_build() {
    let src = "module t\n\ntype Inner = union {\n  A\n  B\n}\n\nfunction f(x: Option<Inner>) -> Unit {\n  match x {\n    Some(Inner.A) => {}\n    Some(Inner.B) => {}\n    None => {}\n  }\n}\n";
    let mut ws = build(&[("t.rift", src)]);
    let inner = ws.lookup("t", "Inner").unwrap();
    for def in [
        "type Inner = union {\n  B\n  A\n  C\n}\n",
        "type Inner = union {\n  A\n  B\n}\n",
    ] {
        ws.replace_def(inner, def.into());
        assert_eq!(normalized(&ws), normalized(&cold_rebuild(&ws)));
    }
}

#[test]
fn exactly_sixteen_missing_cases_do_not_claim_more_exist() {
    let mut src = String::from("module t\n\ntype Choice = union {\n");
    for i in 0..17 {
        src.push_str(&format!("  Case{i}\n"));
    }
    src.push_str(
        "}\n\nfunction f(x: Choice) -> Unit {\n  match x {\n    Choice.Case0 => {}\n  }\n}\n",
    );
    let found = diags(&src);
    let missing = found.iter().find(|d| d.code == "MAT001").unwrap();
    assert!(
        !missing.message.ends_with(", and more"),
        "{}",
        missing.message
    );
}

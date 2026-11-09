//! Review coverage for branch types, effects, and diagnostic locations.
mod common;

use common::*;

const PRELUDE: &str = r#"
function quiet(text: Text) -> Unit { return () }
function identity<T>(x: T) -> T { return x }
function pure_factory() -> fn(Text) -> Unit { return quiet }
function io_factory() -> fn(Text) -> Unit effects { io } { return print }
function returned_callback(b: Bool) -> fn(Text) -> Unit effects { io } {
  return if b { quiet } else { print }
}
type Holder = record { callback: fn(Text) -> Unit effects { io } }
"#;

fn source(items: &str) -> String {
    format!("module t\n{PRELUDE}\n{items}\n")
}

fn errors(src: &str) -> Vec<rift::store::Located> {
    diags(src)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect()
}

fn checked(items: &str) {
    let src = source(items);
    let found = errors(&src);
    assert!(found.is_empty(), "{src}\n{found:#?}");
}

/// Without a written type, an `if` value takes its type from the first branch. A
/// function value standing alone in the second branch may have more effects, but one
/// inside a list, `Some`, `Ok`, or another `if` is checked against the first branch's
/// type. These are refused (`TYP001`, never an effect escape) and accepted once the
/// variable's type is written. The guide states this rule.
fn refused_then_accepted(unwritten: &str, written: &str) {
    let src = source(unwritten);
    let codes: Vec<&str> = errors(&src).iter().map(|d| d.code).collect();
    assert_eq!(codes, ["TYP001"], "{src}");
    checked(written);
}

#[test]
fn inferred_nested_else_needs_a_written_type_to_widen_effects() {
    refused_then_accepted(
        r#"
function main() -> Unit effects { io } {
  const f = if false { quiet } else { if true { print } else { quiet } }
  f("chosen")
}
"#,
        r#"
function main() -> Unit effects { io } {
  const f: fn(Text) -> Unit effects { io } = if false { quiet } else { if true { print } else { quiet } }
  f("chosen")
}
"#,
    );
}

#[test]
fn inferred_list_else_needs_a_written_type_to_widen_effects() {
    refused_then_accepted(
        r#"
function main() -> Unit effects { io } {
  const fs = if false { [quiet] } else { [print] }
  const f = fs[0]
  f("chosen")
}
"#,
        r#"
function main() -> Unit effects { io } {
  const fs: List<fn(Text) -> Unit effects { io }> = if false { [quiet] } else { [print] }
  const f = fs[0]
  f("chosen")
}
"#,
    );
}

#[test]
fn inferred_some_else_needs_a_written_type_to_widen_effects() {
    refused_then_accepted(
        r#"
function main() -> Unit effects { io } {
  const fs = if false { Some(quiet) } else { Some(print) }
  match fs { Some(f) => f("chosen") None => quiet("unused") }
}
"#,
        r#"
function main() -> Unit effects { io } {
  const fs: Option<fn(Text) -> Unit effects { io }> = if false { Some(quiet) } else { Some(print) }
  match fs { Some(f) => f("chosen") None => quiet("unused") }
}
"#,
    );
}

#[test]
fn inferred_result_else_needs_a_written_type_to_widen_effects() {
    refused_then_accepted(
        r#"
function main() -> Unit effects { io } {
  const pure: Result<fn(Text) -> Unit, Text> = Ok(quiet)
  const fs = if false { pure } else { Ok(print) }
  match fs { Ok(f) => f("chosen") Err(e) => quiet("unused") }
}
"#,
        r#"
function main() -> Unit effects { io } {
  const pure: Result<fn(Text) -> Unit, Text> = Ok(quiet)
  const fs: Result<fn(Text) -> Unit effects { io }, Text> = if false { pure } else { Ok(print) }
  match fs { Ok(f) => f("chosen") Err(e) => quiet("unused") }
}
"#,
    );
}

#[test]
fn expected_types_accept_both_branch_orders() {
    for (ty, left, right) in [
        ("fn(Text) -> Unit effects { io }", "quiet", "print"),
        (
            "List<fn(Text) -> Unit effects { io }>",
            "[quiet]",
            "[print]",
        ),
        (
            "Option<fn(Text) -> Unit effects { io }>",
            "Some(quiet)",
            "Some(print)",
        ),
        (
            "Result<fn(Text) -> Unit effects { io }, Text>",
            "Ok(quiet)",
            "Ok(print)",
        ),
        (
            "Result<Text, fn(Text) -> Unit effects { io }>",
            "Err(quiet)",
            "Err(print)",
        ),
        ("Option<I64>", "None", "Some(1)"),
        ("List<I64>", "[]", "[1]"),
        ("Result<I64, Text>", "Ok(1)", "Err(\"error\")"),
        ("List<Option<I64>>", "[]", "[None, Some(1)]"),
    ] {
        for (a, b) in [(left, right), (right, left)] {
            checked(&format!(
                "function choose(b: Bool) -> {ty} {{ return if b {{ {a} }} else {{ {b} }} }}"
            ));
            checked(&format!(
                "function choose(b: Bool) -> {ty} {{ return identity<{ty}>(if b {{ {a} }} else {{ {b} }}) }}"
            ));
        }
    }
}

#[test]
fn inferred_types_accept_complete_branch_values_in_both_orders() {
    for (ty, left, right) in [
        ("fn(Text) -> Unit effects { io }", "quiet", "print"),
        (
            "fn() -> fn(Text) -> Unit effects { io }",
            "pure_factory",
            "io_factory",
        ),
        (
            "List<fn(Text) -> Unit effects { io }>",
            "[quiet]",
            "[print]",
        ),
        (
            "Option<fn(Text) -> Unit effects { io }>",
            "Some(quiet)",
            "Some(print)",
        ),
        (
            "Result<fn(Text) -> Unit effects { io }, Text>",
            "Ok(quiet)",
            "Ok(print)",
        ),
    ] {
        // Complete variable types do not use contextual constructor checking.
        let narrow = ty.replace(" effects { io }", "");
        for (a, b) in [("pure", "wide"), ("wide", "pure")] {
            checked(&format!(
                r#"
function choose(b: Bool) -> {ty} {{
  const pure: {narrow} = {left}
  const wide: {ty} = {right}
  const selected = if b {{ {a} }} else {{ {b} }}
  return selected
}}
"#
            ));
        }
    }
    checked(
        r#"
function main() -> Unit {
  const a = if true { Some(1) } else { None }
  const b = if true { [1] } else { [] }
  const c: Result<I64, Text> = Ok(1)
  const d = if true { c } else { Err("error") }
  const e = if true { c } else { Ok(2) }
}
"#,
    );
}

#[test]
fn missing_first_branch_context_requires_an_annotation() {
    // These limits are documented and predate this change.
    for expr in [
        "if true { None } else { Some(1) }",
        "if true { [] } else { [1] }",
        "if true { Ok(1) } else { Err(\"error\") }",
        "if true { Err(\"error\") } else { Ok(1) }",
    ] {
        let src = source(&format!("function main() -> Unit {{ const x = {expr} }}"));
        let found = errors(&src);
        assert!(
            found.iter().any(|d| d.code == "TYP007"),
            "{src}\n{found:#?}"
        );
        assert!(
            !found.iter().any(|d| d.code.starts_with("SYN")),
            "{found:#?}"
        );
    }
}

#[test]
fn selected_function_effects_cannot_escape_the_caller() {
    let cases = [
        (
            "identity<Result<fn(Text) -> Unit effects { io }, Text>>(Ok(if false { quiet } else { print }))",
            "match f { Ok(g) => g(\"effect\") Err(e) => quiet(e) }",
        ),
        (
            "identity<Result<Text, fn(Text) -> Unit effects { io }>>(Err(if false { quiet } else { print }))",
            "match f { Err(g) => g(\"effect\") Ok(s) => quiet(s) }",
        ),
        ("returned_callback(false)", "f(\"effect\")"),
        ("if false { quiet } else { print }", "f(\"effect\")"),
        ("if true { print } else { quiet }", "f(\"effect\")"),
        (
            "if true { if true { print } else { quiet } } else { quiet }",
            "f(\"effect\")",
        ),
        (
            "if false { quiet } else { if true { print } else { quiet } }",
            "f(\"effect\")",
        ),
        (
            "[if false { quiet } else { print }]",
            "const g = f[0]\n g(\"effect\")",
        ),
        (
            "Some(if false { quiet } else { print })",
            "match f { Some(g) => g(\"effect\") None => quiet(\"unused\") }",
        ),
        (
            "identity<fn(Text) -> Unit effects { io }>(if false { quiet } else { print })",
            "f(\"effect\")",
        ),
        (
            "Holder { callback: if false { quiet } else { print } }",
            "const g = f.callback\n g(\"effect\")",
        ),
        (
            "if false { pure_factory } else { io_factory }",
            "const g = f()\n g(\"effect\")",
        ),
    ];
    for (expr, call) in cases {
        let src = source(&format!(
            "function main() -> Unit {{ const f = {expr}\n {call} }}"
        ));
        let found = errors(&src);
        assert!(
            found
                .iter()
                .any(|d| d.code == "EFF001" || d.code == "TYP001"),
            "{src}\n{found:#?}"
        );
        assert!(
            found
                .iter()
                .all(|d| d.code == "EFF001" || d.code == "TYP001"),
            "{found:#?}"
        );
    }
    for ty in [
        "fn(Text) -> Unit",
        "List<fn(Text) -> Unit>",
        "Option<fn(Text) -> Unit>",
        "Result<fn(Text) -> Unit, Text>",
        "Result<Text, fn(Text) -> Unit>",
    ] {
        let wrap = |name: &str| match ty {
            t if t.starts_with("List") => format!("[{name}]"),
            t if t.starts_with("Option") => format!("Some({name})"),
            t if t.starts_with("Result<Text") => format!("Err({name})"),
            t if t.starts_with("Result") => format!("Ok({name})"),
            _ => name.to_string(),
        };
        for (a, b) in [("quiet", "print"), ("print", "quiet")] {
            let src = source(&format!(
                "function choose(b: Bool) -> {ty} {{ return if b {{ {} }} else {{ {} }} }}",
                wrap(a),
                wrap(b)
            ));
            let found = errors(&src);
            assert!(
                found.iter().any(|d| d.code == "TYP001"),
                "{src}\n{found:#?}"
            );
        }
    }
}

#[test]
fn branch_type_errors_point_to_the_incompatible_value() {
    for body in [
        "return if true { \"bad\" } else { 1 }",
        "return if true { 1 } else { \"bad\" }",
        "const x = if true { 1 } else { \"bad\" }\n return 1",
        "return if true { 1 } else { if false { \"bad\" } else { 2 } }",
    ] {
        let src = source(&format!("function choose() -> I64 {{ {body} }}"));
        let found = errors(&src);
        assert_eq!(found.len(), 1, "{src}\n{found:#?}");
        let d = &found[0];
        assert_eq!(d.code, "TYP001", "{d:#?}");
        let start = offset(&src, d.at.line, d.at.col);
        let end = offset(&src, d.at.end_line, d.at.end_col);
        assert_eq!(&src[start..end], "\"bad\"", "{d:#?}");
    }
}

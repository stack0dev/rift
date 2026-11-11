//! Checks for the list function review.

mod common;

use common::*;
use rift::host::LiveHost;
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Limits};

fn checked(files: &[(&str, &str)]) -> Workspace {
    let ws = build(files);
    assert!(ws.errors().is_empty(), "{:#?}", normalized(&ws));
    ws
}

fn run(ws: &Workspace) -> Result<Value, String> {
    assert!(ws.errors().is_empty(), "{:#?}", normalized(ws));
    let mut host = LiveHost::new(Vec::new(), false);
    vm::run(
        ws,
        ws.lookup("t", "main").unwrap(),
        vec![],
        &mut host,
        Limits::default(),
    )
    .map_err(|trap| trap.message)
}

fn program(body: &str, ret: &str) -> Workspace {
    checked(&[(
        "t.rift",
        &format!("module t\nfunction main() -> {ret}\n{{\n{body}\n}}\n"),
    )])
}

#[test]
fn negative_nan_sorts_after_infinity_as_documented() {
    let ws = program(
        r#"  match f64_of_text("-NaN") {
    Some(nan) => return list_sort<F64>([1.0 / 0.0, nan, -0.0, 0.0])
    None => return []
  }"#,
        "List<F64>",
    );
    let result = run(&ws).unwrap();
    let items = result.as_list();
    assert_eq!(items.len(), 4);
    assert_eq!(
        items.get(0).unwrap().as_f64().to_bits(),
        (-0.0_f64).to_bits()
    );
    assert_eq!(items.get(1).unwrap().as_f64().to_bits(), 0.0_f64.to_bits());
    assert_eq!(items.get(2).unwrap().as_f64(), f64::INFINITY);
    assert!(items.get(3).unwrap().as_f64().is_nan());
}

#[test]
fn imported_nested_nominal_sort_and_qualified_call() {
    let ws = checked(&[
        (
            "a.rift",
            "module a\ntype Inner = nominal U64\ntype Outer = nominal Inner\n",
        ),
        (
            "t.rift",
            "module t\nimport a\nimport prelude\nfunction main() -> Bool\n{\n const xs = prelude.list_sort<a.Outer>([a.Outer(a.Inner(18446744073709551615)), a.Outer(a.Inner(0))])\n return xs[0] == a.Outer(a.Inner(0))\n}\n",
        ),
    ]);
    assert_eq!(run(&ws).unwrap(), Value::Bool(true));
}

#[test]
fn user_function_named_list_sort_has_no_prelude_bound() {
    let ws = checked(&[(
        "t.rift",
        "module t\nfunction list_sort<T>(items: List<T>) -> List<T> { return items }\nfunction main() -> List<List<I64>> { return t.list_sort<List<I64>>([[2], [1]]) }\n",
    )]);
    assert_eq!(
        run(&ws).unwrap().as_list().get(0).unwrap().as_list().get(0),
        Some(Value::Int(2))
    );
}

#[test]
fn cached_sort_uses_edited_nominal_inner_type() {
    let mut ws = checked(&[(
        "t.rift",
        "module t\ntype Inner = nominal I64\ntype Outer = nominal Inner\nfunction main(xs: List<Outer>) -> List<Outer> { return list_sort<Outer>(xs) }\n",
    )]);
    let main = ws.lookup("t", "main").unwrap();
    let mut host = LiveHost::new(Vec::new(), false);
    let before = vm::run(
        &ws,
        main,
        vec![Value::List(vec![Value::Int(2), Value::Int(1)].into())],
        &mut host,
        Limits::default(),
    )
    .unwrap();
    assert_eq!(before.as_list().get(0), Some(Value::Int(1)));
    ws.replace_def(
        ws.lookup("t", "Inner").unwrap(),
        "type Inner = nominal Text\n".into(),
    );
    assert_eq!(normalized(&ws), normalized(&cold_rebuild(&ws)));
    assert!(ws.errors().is_empty());
    let after = vm::run(
        &ws,
        main,
        vec![Value::List(vec![Value::text("b"), Value::text("a")].into())],
        &mut host,
        Limits::default(),
    )
    .unwrap();
    assert_eq!(after.as_list().get(0), Some(Value::text("a")));
}

#[test]
fn nominal_bound_edits_match_fresh_checks() {
    for function in [
        "list_sort<Outer>(xs)",
        "list_contains<Outer>(xs, xs[0])",
        "list_index_of<Outer>(xs, xs[0])",
    ] {
        let source = format!(
            "module t\ntype Inner = nominal I64\ntype Outer = nominal Inner\nfunction f(xs: List<Outer>) -> Unit {{ const _ = {function} }}\n"
        );
        let mut ws = checked(&[("t.rift", &source)]);
        ws.chunk(ws.lookup("t", "f").unwrap()).unwrap();
        let inner = ws.lookup("t", "Inner").unwrap();
        for definition in [
            "type Inner = nominal Option<I64>\n",
            "type Inner = nominal Text\n",
        ] {
            ws.replace_def(inner, definition.into());
            assert_eq!(
                normalized(&ws),
                normalized(&cold_rebuild(&ws)),
                "{function}: {definition}"
            );
        }
    }
}

#[test]
fn integer_and_text_orders() {
    for (ty, values, expected) in [
        (
            "I32",
            "[2147483647, -2147483648, 0, -1]",
            vec![i32::MIN as i64, -1, 0, i32::MAX as i64],
        ),
        ("U8", "[255, 128, 0, 1]", vec![0, 1, 128, 255]),
        (
            "U64",
            "[18446744073709551615, 9223372036854775808, 0, 1]",
            vec![0, 1, i64::MIN, -1],
        ),
    ] {
        let ws = program(
            &format!("return list_sort<{ty}>({values})"),
            &format!("List<{ty}>"),
        );
        assert_eq!(
            run(&ws).unwrap().as_list().iter().collect::<Vec<_>>(),
            expected.into_iter().map(Value::Int).collect::<Vec<_>>()
        );
    }
    let ws = program(
        "return list_sort<Text>([\"😀\", \"é\", \"é\", \"a\", \"A\", \"\"])",
        "List<Text>",
    );
    assert_eq!(
        run(&ws).unwrap().as_list().iter().collect::<Vec<_>>(),
        ["", "A", "a", "é", "é", "😀"].map(Value::text)
    );
}

#[test]
fn range_extreme_bounds() {
    for (start, end, expected) in [
        (i64::MIN, i64::MIN + 2, vec![i64::MIN, i64::MIN + 1]),
        (i64::MAX - 2, i64::MAX, vec![i64::MAX - 2, i64::MAX - 1]),
        (i64::MAX, i64::MIN, vec![]),
        (i64::MIN, i64::MIN, vec![]),
    ] {
        let ws = program(&format!("return list_range({start}, {end})"), "List<I64>");
        assert_eq!(
            run(&ws).unwrap().as_list().iter().collect::<Vec<_>>(),
            expected.into_iter().map(Value::Int).collect::<Vec<_>>()
        );
    }
    for (start, end) in [(i64::MIN, i64::MAX), (i64::MIN, 0), (0, i64::MAX)] {
        let ws = program(&format!("return list_range({start}, {end})"), "List<I64>");
        assert!(run(&ws).unwrap_err().contains("needs more memory"));
    }
}

#[test]
fn list_edits_preserve_shared_input() {
    for (expression, expected) in [
        ("list_sort<I64>(xs)", vec![1, 2, 3]),
        ("list_reverse<I64>(xs)", vec![2, 1, 3]),
        ("list_insert<I64>(xs, 0, 4)", vec![4, 3, 1, 2]),
        ("list_insert<I64>(xs, 3, 4)", vec![3, 1, 2, 4]),
        ("list_remove<I64>(xs, 0)", vec![1, 2]),
        ("list_remove<I64>(xs, 2)", vec![3, 1]),
    ] {
        let ws = program(
            &format!("const xs = [3, 1, 2]\nconst ys = {expression}\nreturn [xs, ys]"),
            "List<List<I64>>",
        );
        let result = run(&ws).unwrap();
        assert_eq!(
            result
                .as_list()
                .get(0)
                .unwrap()
                .as_list()
                .iter()
                .collect::<Vec<_>>(),
            [Value::Int(3), Value::Int(1), Value::Int(2)]
        );
        assert_eq!(
            result
                .as_list()
                .get(1)
                .unwrap()
                .as_list()
                .iter()
                .collect::<Vec<_>>(),
            expected.into_iter().map(Value::Int).collect::<Vec<_>>()
        );
    }
}

#[test]
fn positions_outside_list_trap() {
    for expression in [
        "list_insert<I64>([], -1, 0)",
        "list_insert<I64>([], 1, 0)",
        "list_insert<I64>([1], 9223372036854775807, 0)",
        "list_remove<I64>([], 0)",
        "list_remove<I64>([1], 1)",
        "list_remove<I64>([1], -9223372036854775808)",
    ] {
        let ws = program(&format!("return {expression}"), "List<I64>");
        assert!(
            run(&ws).unwrap_err().contains("outside the list"),
            "{expression}"
        );
    }
    let ws = program("return list_insert<I64>([], 0, 7)", "List<I64>");
    assert_eq!(
        run(&ws).unwrap().as_list().iter().collect::<Vec<_>>(),
        [Value::Int(7)]
    );
}

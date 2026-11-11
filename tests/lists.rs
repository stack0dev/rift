//! Lists: literals, indexing, `for`, `break`, `continue`, and the list functions in the
//! prelude.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::*;
use rift::host::{LiveHost, decode_value, encode_value};
use rift::value::Value;
use rift::vm::{self, Limits};

fn program(body: &str) -> String {
    format!("module t\n\n{body}")
}

/// Runs `t.main` and returns its output, or the run-time error message.
fn run(src: &str) -> Result<String, String> {
    let ws = build(&[("t.rift", src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "the program has errors: {errors:#?}");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let main = ws.lookup("t", "main").unwrap();
    let r = vm::run(&ws, main, Vec::new(), &mut host, Limits::default());
    let text = String::from_utf8(out).unwrap();
    r.map(|_| text).map_err(|t| t.message)
}

fn main_body(body: &str) -> String {
    program(&format!(
        "function main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n"
    ))
}

#[test]
fn literals_indexing_and_length() {
    let src = main_body(
        "  const items = [10, 20, 30]\n  print(text_of_int(items[1]))\n  print(text_of_int(list_length<I64>(items)))\n  const nested: List<List<Text>> = [[\"a\"], [], [\"b\", \"c\"]]\n  print(nested[2][1])",
    );
    assert_eq!(run(&src).unwrap(), "20\n3\nc\n");
}

#[test]
fn a_list_can_span_lines() {
    let src =
        main_body("  const items = [\n    1,\n    2\n    3\n  ]\n  print(text_of_int(items[2]))");
    assert_eq!(run(&src).unwrap(), "3\n");
}

#[test]
fn for_break_and_continue() {
    let src = main_body(
        "  var total = 0\n  for n in [1, -2, 3, 100, 5] {\n    if n < 0 {\n      continue\n    }\n    if n > 50 {\n      break\n    }\n    total = total + n\n  }\n  print(text_of_int(total))\n  var i = 0\n  while true {\n    i = i + 1\n    if i < 3 {\n      continue\n    }\n    break\n  }\n  print(text_of_int(i))",
    );
    assert_eq!(run(&src).unwrap(), "4\n3\n");
}

#[test]
fn break_leaves_only_the_innermost_loop() {
    let src = main_body(
        "  var count = 0\n  for a in [1, 2, 3] {\n    for b in [1, 2, 3] {\n      if b == 2 {\n        break\n      }\n      count = count + a * 10 + b\n    }\n  }\n  print(text_of_int(count))",
    );
    assert_eq!(run(&src).unwrap(), "63\n");
}

#[test]
fn prelude_list_functions() {
    let src = main_body(
        "  const a = [1, 2, 3]\n  const b = list_push<I64>(a, 4)\n  const c = list_set<I64>(b, 0, 9)\n  const d = list_slice<I64>(c, 1, 3)\n  const e = list_concat<I64>(d, a)\n  for n in e {\n    print(text_of_int(n))\n  }\n  print(text_of_int(list_length<I64>(a)))\n  print(text_of_int(list_length<I64>(list_slice<I64>(a, 3, 3))))",
    );
    assert_eq!(run(&src).unwrap(), "2\n3\n1\n2\n3\n3\n0\n");
}

#[test]
fn a_list_is_a_value_and_never_changes_through_another_name() {
    let src = main_body(
        "  var items = [1, 2]\n  const saved = items\n  items = list_push<I64>(items, 3)\n  items = list_set<I64>(items, 0, 7)\n  print(text_of_int(list_length<I64>(saved)))\n  print(text_of_int(saved[0]))\n  print(text_of_int(items[0]))\n  for n in items {\n    items = list_push<I64>(items, n)\n  }\n  print(text_of_int(list_length<I64>(items)))",
    );
    assert_eq!(run(&src).unwrap(), "2\n1\n7\n6\n");
}

#[test]
fn a_taken_argument_survives_a_callee_that_keeps_its_parameter() {
    let src = program(
        "function grow(items: List<I64>) -> List<I64>\nensures list_length<I64>(result) == list_length<I64>(items) + 1\n{\n  return list_push<I64>(items, list_length<I64>(items))\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  var items: List<I64> = []\n  var i = 0\n  while i < 3 {\n    items = grow(items)\n    i = i + 1\n  }\n  print(text_of_int(items[2]))\n}\n",
    );
    assert_eq!(run(&src).unwrap(), "2\n");
}

#[test]
fn lists_compare_by_value() {
    let src = main_body(
        "  if [1, 2] == list_push<I64>([1], 2) {\n    print(\"same\")\n  }\n  if [[\"a\"]] != [[\"b\"]] {\n    print(\"different\")\n  }",
    );
    assert_eq!(run(&src).unwrap(), "same\ndifferent\n");
}

#[test]
fn out_of_range_access_stops_the_program() {
    let cases = [
        (
            "  const _ = [1, 2][2]",
            "index 2 is outside the list (length 2)",
        ),
        (
            "  const _ = [1, 2][-1]",
            "index -1 is outside the list (length 2)",
        ),
        (
            "  const _ = list_set<I64>([1], 1, 5)",
            "index 1 is outside the list (length 1)",
        ),
        (
            "  const _ = list_slice<I64>([1, 2], 1, 3)",
            "list_slice from 1 to 3 is outside the list (length 2)",
        ),
        (
            "  const _ = list_slice<I64>([1, 2], 2, 1)",
            "list_slice from 2 to 1 is outside the list (length 2)",
        ),
    ];
    for (body, want) in cases {
        assert_eq!(run(&main_body(body)).unwrap_err(), want, "{body}");
    }
}

#[test]
fn a_million_pushes_take_linear_time() {
    // Copying the list on each push allocates it again: the bytes grow with the square
    // of the pushes.
    assert_linear("bytes allocated", 250_000, |n| {
        let src = main_body(&format!(
            "  var items: List<I64> = []\n  var i = 0\n  while i < {n} {{\n    items = list_push<I64>(items, i)\n    i = i + 1\n  }}\n  print(text_of_int(list_length<I64>(items)))"
        ));
        let (out, bytes) = counting::allocated_by(|| run(&src).unwrap());
        assert_eq!(out, format!("{n}\n"));
        bytes
    });
}

#[test]
fn dropping_deeply_nested_lists_does_not_overflow() {
    let src = program(
        "type Tree = union {\n  Leaf\n  Node(List<Tree>)\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  var t = Tree.Leaf\n  var i = 0\n  while i < 300_000 {\n    t = Tree.Node([t])\n    i = i + 1\n  }\n  print(\"built\")\n}\n",
    );
    assert_eq!(run(&src).unwrap(), "built\n");
}

#[test]
fn lists_round_trip_through_traces() {
    let v = Value::List(vec![Value::Int(1), Value::List(vec![Value::text("a")].into())].into());
    assert_eq!(decode_value(&encode_value(&v)).unwrap(), v);
}

#[test]
fn type_errors() {
    let cases = [
        ("  const _ = []", "TYP007"),
        ("  const _ = [1, \"a\"]", "TYP001"),
        ("  const _ = 5[0]", "TYP008"),
        ("  const _ = [1][\"a\"]", "TYP001"),
        ("  for x in 5 {\n    print(text_of_int(x))\n  }", "TYP008"),
        ("  break", "LOP001"),
        ("  if true {\n    continue\n  }", "LOP001"),
        ("  while true {\n    break\n    print(\"x\")\n  }", "RET002"),
        (
            "  const xs: List<I64> = [1]\n  for xs in xs {\n  }",
            "NAM006",
        ),
    ];
    for (body, code) in cases {
        let got = codes(&main_body(body));
        assert!(got.contains(&code), "{body}: {got:?}");
    }
}

#[test]
fn an_unused_loop_variable_becomes_underscore() {
    let src = main_body("  for item in [1, 2] {\n    print(\"x\")\n  }");
    let found: Vec<_> = diags(&src)
        .into_iter()
        .filter(|d| d.code == "LNT001")
        .collect();
    assert_eq!(found.len(), 1, "{found:#?}");
    let mut files = vec![("test.rift".to_string(), src.clone())];
    apply(&mut files, &found[0].repairs[0]);
    assert!(files[0].1.contains("for _ in [1, 2] {"), "{}", files[0].1);
    assert!(codes(&files[0].1).is_empty());
    assert_eq!(run(&files[0].1).unwrap(), "x\nx\n");
}

#[test]
fn edited_list_code_checks_like_a_cold_build() {
    let src = main_body("  const items = [1, 2]\n  print(text_of_int(items[0]))");
    let mut ws = build(&[("t.rift", &src)]);
    let main = ws.lookup("t", "main").unwrap();
    ws.replace_def(
        main,
        "function main() -> Unit\neffects { io }\n{\n  for x in [\"a\"] {\n    print(x)\n  }\n}\n"
            .into(),
    );
    assert_eq!(normalized(&ws), normalized(&cold_rebuild(&ws)));
    assert!(ws.errors().is_empty());
}

#[test]
fn break_and_continue_inside_match_arms_keep_the_loop_working() {
    let src = main_body(
        "  var seen: List<I64> = []\n  for x in [1, 2, 3, 4, 5] {\n    const half: Option<I64> = if_even(x)\n    match half {\n      Some(h) => {\n        if h == 2 {\n          break\n        }\n        seen = list_push<I64>(seen, h)\n      }\n      None => continue\n    }\n    seen = list_push<I64>(seen, 0)\n  }\n  for n in seen {\n    print(text_of_int(n))\n  }",
    )
    .replace(
        "function main()",
        "function if_even(x: I64) -> Option<I64>\n{\n  if x % 2 == 0 {\n    return Some(x / 2)\n  }\n  return None\n}\n\nfunction main()",
    );
    assert_eq!(run(&src).unwrap(), "1\n0\n");
}

#[test]
fn code_after_branches_that_all_jump_is_unreachable_but_a_falling_branch_is_fine() {
    let jumps = main_body(
        "  for x in [1] {\n    if x > 0 {\n      break\n    } else {\n      return\n    }\n    print(\"x\")\n  }",
    );
    assert!(codes(&jumps).contains(&"RET002"), "{:?}", codes(&jumps));
    let falls =
        main_body("  for x in [1] {\n    if x > 0 {\n      break\n    }\n    print(\"x\")\n  }");
    assert!(codes(&falls).is_empty(), "{:?}", codes(&falls));
    // Every path breaks or returns, but not every path returns.
    let src = program(
        "function f(x: I64) -> I64\n{\n  while true {\n    if x > 0 {\n      break\n    } else {\n      return 1\n    }\n  }\n  return 2\n}\n",
    );
    assert!(codes(&src).is_empty(), "{:?}", codes(&src));
}

#[test]
fn a_call_with_too_many_arguments_is_refused_by_the_parser() {
    let args = vec!["1"; 65_536].join(", ");
    let src = main_body(&format!("  print(text_of_int(f({args})))"));
    assert!(codes(&src).contains(&"SYN008"), "{:?}", codes(&src));
}

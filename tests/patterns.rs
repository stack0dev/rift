//! Nested patterns, literal patterns, binding patterns, and match coverage.

mod common;

use common::*;
use rift::host::LiveHost;
use rift::vm::{self, Limits};

fn run(src: &str) -> String {
    let ws = build(&[("t.rift", src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "the program has errors: {errors:#?}");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let main = ws.lookup("t", "main").unwrap();
    vm::run(&ws, main, Vec::new(), &mut host, Limits::default()).unwrap();
    drop(host);
    String::from_utf8(out).unwrap()
}

fn module(items: &str) -> String {
    format!("module t\n\n{items}")
}

/// The error codes and messages for `items`.
fn errors(items: &str) -> Vec<(String, String)> {
    let ws = build(&[("t.rift", &module(items))]);
    diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .map(|d| (d.code.to_string(), d.message.clone()))
        .collect()
}

/// The error codes and messages for `items`, and the exhaustiveness work the check of
/// `t.f` did: the pattern cells visited and the comparisons made.
fn errors_and_work(items: &str) -> (Vec<(String, String)>, u64, u64) {
    let ws = build(&[("t.rift", &module(items))]);
    let errors = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .map(|d| (d.code.to_string(), d.message.clone()))
        .collect();
    let work = ws.match_work(ws.lookup("t", "f").unwrap());
    eprintln!("{} cells, {} comparisons", work.cells(), work.compares());
    (errors, work.cells(), work.compares())
}

const SHAPE: &str = "type Shape = union {\n  Dot\n  Circle(I64)\n  Pair(Shape, Shape)\n}\n\n";

#[test]
fn nested_patterns_bind_inner_values() {
    let src = module(&format!(
        "{SHAPE}function describe(s: Option<Shape>) -> Text {{\n  match s {{\n    Some(Shape.Pair(Shape.Circle(r), Shape.Dot)) => {{\n      return \"circle then dot \" + text_of_int(r)\n    }}\n    Some(Shape.Pair(a, _)) => {{\n      return \"pair starting with \" + describe(Some(a))\n    }}\n    Some(Shape.Circle(0)) => {{\n      return \"point\"\n    }}\n    Some(Shape.Circle(r)) => {{\n      return \"circle \" + text_of_int(r)\n    }}\n    Some(Shape.Dot) => {{\n      return \"dot\"\n    }}\n    None => {{\n      return \"nothing\"\n    }}\n  }}\n}}\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n  print(describe(Some(Shape.Pair(Shape.Circle(3), Shape.Dot))))\n  print(describe(Some(Shape.Pair(Shape.Dot, Shape.Circle(1)))))\n  print(describe(Some(Shape.Circle(0))))\n  print(describe(Some(Shape.Circle(-4))))\n  print(describe(None))\n}}\n"
    ));
    assert_eq!(
        run(&src),
        "circle then dot 3\npair starting with dot\npoint\ncircle -4\nnothing\n"
    );
}

#[test]
fn literal_patterns_on_text_integers_and_bool() {
    let src = module(
        "function command(c: Text) -> I64 {\n  match c {\n    \"add\" => return 1\n    \"remove\" => return 2\n    other => return text_length(other)\n  }\n}\n\nfunction sign(n: I32) -> Text {\n  match n {\n    0 => return \"zero\"\n    -1 => return \"minus one\"\n    _ => return \"other\"\n  }\n}\n\nfunction flag(b: Bool) -> Text {\n  match b {\n    true => return \"yes\"\n    false => return \"no\"\n  }\n}\n\nfunction big(n: U64) -> Bool {\n  match n {\n    18446744073709551615 => return true\n    _ => return false\n  }\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_int(command(\"add\")) + text_of_int(command(\"remove\")) + text_of_int(command(\"other\")))\n  print(sign(0) + \" \" + sign(-1) + \" \" + sign(5))\n  print(flag(true) + flag(false))\n  if big(18446744073709551615) && !big(1) {\n    print(\"max\")\n  }\n}\n",
    );
    assert_eq!(run(&src), "125\nzero minus one other\nyesno\nmax\n");
}

#[test]
fn reading_a_json_field_takes_one_match() {
    let src = module(
        "function main() -> Unit\neffects { io }\n{\n  match json_parse(\"{\\\"n\\\": 41}\") {\n    Ok(Json.Object(fields)) => {\n      match map_get<Text, Json>(fields, \"n\") {\n        Some(Json.Int(n)) => print(text_of_int(n + 1))\n        _ => print(\"no integer n\")\n      }\n    }\n    _ => print(\"not an object\")\n  }\n}\n",
    );
    assert_eq!(run(&src), "42\n");
}

#[test]
fn missing_cases_are_named_with_their_nested_values() {
    let errs = errors(&format!(
        "{SHAPE}function f(s: Option<Shape>) -> Unit {{\n  match s {{\n    Some(Shape.Dot) => {{\n    }}\n    Some(Shape.Pair(_, _)) => {{\n    }}\n    None => {{\n    }}\n  }}\n}}\n"
    ));
    assert_eq!(
        errs,
        [(
            "MAT001".to_string(),
            "`match` does not cover: Some(Shape.Circle(_))".to_string()
        )]
    );
    let errs = errors(
        "function f(r: Result<Bool, Text>) -> Unit {\n  match r {\n    Ok(true) => {\n    }\n    Err(\"x\") => {\n    }\n  }\n}\n",
    );
    assert_eq!(
        errs,
        [(
            "MAT001".to_string(),
            "`match` does not cover: Ok(false), Err(_)".to_string()
        )]
    );
    let errs = errors("function f(n: I64) -> Unit {\n  match n {\n    1 => {\n    }\n  }\n}\n");
    assert_eq!(
        errs,
        [(
            "MAT001".to_string(),
            "`match` does not cover: _".to_string()
        )]
    );
}

#[test]
fn the_missing_case_repair_adds_nested_arms() {
    let src = module(&format!(
        "{SHAPE}function f(s: Option<Shape>) -> Unit\n{{\n  match s {{\n    Some(Shape.Dot) => {{\n    }}\n    None => {{\n    }}\n  }}\n}}\n"
    ));
    let fixed = repair_fixes(&[("test.rift", &src)], "MAT001");
    assert!(
        fixed[0].1.contains(
            "    Some(Shape.Circle(_)) => {\n    }\n    Some(Shape.Pair(_, _)) => {\n    }\n  }"
        ),
        "{}",
        fixed[0].1
    );
}

#[test]
fn arms_that_can_never_run_are_reported() {
    let cases = [
        // A later arm inside an earlier one.
        "function f(o: Option<I64>) -> Unit {\n  match o {\n    Some(_) => {\n    }\n    Some(1) => {\n    }\n    None => {\n    }\n  }\n}\n",
        // A repeated literal.
        "function f(t: Text) -> Unit {\n  match t {\n    \"a\" => {\n    }\n    \"a\" => {\n    }\n    _ => {\n    }\n  }\n}\n",
        // A wildcard after every case.
        "function f(b: Bool) -> Unit {\n  match b {\n    true => {\n    }\n    false => {\n    }\n    _ => {\n    }\n  }\n}\n",
    ];
    for items in cases {
        let codes: Vec<String> = errors(items).into_iter().map(|(c, _)| c).collect();
        assert_eq!(codes, ["MAT003"], "{items}");
    }
}

#[test]
fn pattern_type_errors() {
    let cases = [
        (
            "function f(n: I64) -> Unit {\n  match n {\n    \"a\" => {\n    }\n    _ => {\n    }\n  }\n}\n",
            "MAT002",
        ),
        (
            "function f(n: U8) -> Unit {\n  match n {\n    300 => {\n    }\n    _ => {\n    }\n  }\n}\n",
            "TYP010",
        ),
        (
            "function f(n: U8) -> Unit {\n  match n {\n    -1 => {\n    }\n    _ => {\n    }\n  }\n}\n",
            "TYP010",
        ),
        (
            "function f(o: Option<I64>) -> Unit {\n  match o {\n    Some(1, 2) => {\n    }\n    _ => {\n    }\n  }\n}\n",
            "MAT004",
        ),
        (
            "function f(o: Option<I64>) -> Unit {\n  match o {\n    Some(None) => {\n    }\n    _ => {\n    }\n  }\n}\n",
            "MAT002",
        ),
        (
            "function f(x: F64) -> Unit {\n  match x {\n    _ => {\n    }\n  }\n}\n",
            "MAT002",
        ),
    ];
    for (items, code) in cases {
        let codes: Vec<String> = errors(items).into_iter().map(|(c, _)| c).collect();
        assert_eq!(codes, [code], "{items}");
    }
}

#[test]
fn a_binding_name_can_be_reused_in_later_arms_but_not_twice_in_one_pattern() {
    let ok = module(
        "type Two = union {\n  Both(I64, I64)\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  match Two.Both(1, 2) {\n    Two.Both(a, 1) => print(text_of_int(a))\n    Two.Both(a, b) => print(text_of_int(a + b))\n  }\n}\n",
    );
    assert_eq!(run(&ok), "3\n");
    let codes: Vec<String> = errors(
        "type Two = union {\n  Both(I64, I64)\n}\n\nfunction f(t: Two) -> Unit {\n  match t {\n    Two.Both(a, a) => {\n    }\n  }\n}\n",
    )
    .into_iter()
    .map(|(c, _)| c)
    .collect();
    assert_eq!(codes, ["NAM006"]);
}

#[test]
fn a_large_match_checks_quickly() {
    // 12 Option<Bool> values in nested pairs make a wide space of cases.
    let mut items = String::from(
        "type P = union {\n  P(Option<Bool>, Option<Bool>, Option<Bool>, Option<Bool>, Option<Bool>, Option<Bool>)\n}\n\nfunction f(p: P) -> Unit {\n  match p {\n",
    );
    for i in 0..6 {
        let mut args = ["_"; 6];
        args[i] = "Some(true)";
        items.push_str(&format!("    P.P({}) => {{\n    }}\n", args.join(", ")));
    }
    items.push_str("    _ => {\n    }\n  }\n}\n");
    let (errors, cells, _) = errors_and_work(&items);
    assert!(errors.is_empty(), "{errors:?}");
    // About 800 cells: a column whose rows name only some cases is searched once, for
    // the cases they leave out. Splitting every column into all three cases of
    // `Option<Bool>` visits over 13,000.
    assert!(cells < 10_000, "{cells} cells");
}

#[test]
fn a_long_literal_dispatch_checks_quickly() {
    let mut items = String::from("function f(c: Text) -> I64 {\n  match c {\n");
    for i in 0..5000 {
        items.push_str(&format!("    \"cmd{i}\" => return {i}\n"));
    }
    items.push_str("    _ => return -1\n  }\n}\n");
    let (errors, cells, compares) = errors_and_work(&items);
    assert!(errors.is_empty(), "{errors:?}");
    // Each arm is compared with every earlier one, 12.5 million comparisons, and only the
    // rows that can overlap are copied, about 230,000 cells. Copying every earlier row
    // for each arm visits 25 million cells.
    assert!(cells < 1_000_000, "{cells} cells");
    assert!(compares < 13_000_000, "{compares} comparisons");
}

#[test]
fn a_match_too_complex_to_check_is_reported_not_hung() {
    // Random rows over 100 Bool values: the search for missing cases is exponential.
    let n = 100;
    let mut seed: u64 = 7;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let fields = vec!["Bool"; n].join(", ");
    let mut items = format!(
        "type P = union {{\n  P({fields})\n}}\n\nfunction f(p: P) -> Unit {{\n  match p {{\n"
    );
    for _ in 0..1000 {
        let args: Vec<&str> = (0..n)
            .map(|_| match next() % 6 {
                0 => "true",
                1 => "false",
                _ => "_",
            })
            .collect();
        items.push_str(&format!("    P.P({}) => {{\n    }}\n", args.join(", ")));
    }
    items.push_str("    _ => {\n    }\n  }\n}\n");
    let (errors, cells, compares) = errors_and_work(&items);
    let codes: Vec<String> = errors.into_iter().map(|(c, _)| c).collect();
    assert_eq!(codes, ["MAT006"]);
    // The budget stops the search: one `match` may visit 20 million cells and make 200
    // million comparisons (`TOTAL_LIMIT` and `COMPARE_LIMIT` in `src/exhaust.rs`), and
    // this one passes the limit of one question at about 8.5 million cells.
    assert!(cells < 21_000_000, "{cells} cells");
    assert!(compares < 201_000_000, "{compares} comparisons");
}

#[test]
fn or_patterns_match_any_alternative() {
    let src = module(
        "type Light = union {\n  Red\n  Amber\n  Green\n}\n\nfunction stop(l: Light) -> Bool {\n  match l {\n    Light.Red | Light.Amber => return true\n    Light.Green => return false\n  }\n}\n\nfunction kind(c: Text) -> Text {\n  match c {\n    \" \" | \"\\t\" | \"\\n\" => return \"space\"\n    \"+\" | \"-\" => return \"sign\"\n    _ => return \"other\"\n  }\n}\n\nfunction small(o: Option<I64>) -> Bool {\n  match o {\n    Some(0 | 1 | 2) | None => return true\n    Some(_) => return false\n  }\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  if stop(Light.Red) && stop(Light.Amber) && !stop(Light.Green) {\n    print(\"lights\")\n  }\n  print(kind(\"\\t\") + \" \" + kind(\"-\") + \" \" + kind(\"x\"))\n  if small(Some(2)) && small(None) && !small(Some(3)) {\n    print(\"small\")\n  }\n}\n",
    );
    assert_eq!(run(&src), "lights\nspace sign other\nsmall\n");
}

#[test]
fn or_pattern_coverage_and_errors() {
    // Alternatives together cover every case.
    assert!(errors("function f(b: Option<Bool>) -> Unit {\n  match b {\n    Some(true | false) | None => {\n    }\n  }\n}\n").is_empty());
    // A missing case is still found.
    assert_eq!(
        errors(
            "function f(b: Option<Bool>) -> Unit {\n  match b {\n    Some(true) | None => {\n    }\n  }\n}\n"
        ),
        [(
            "MAT001".to_string(),
            "`match` does not cover: Some(false)".to_string()
        )]
    );
    // An arm whose alternatives are all covered earlier never runs.
    let codes: Vec<String> = errors(
        "function f(t: Text) -> Unit {\n  match t {\n    \"a\" => {\n    }\n    \"b\" => {\n    }\n    \"a\" | \"b\" => {\n    }\n    _ => {\n    }\n  }\n}\n",
    )
    .into_iter()
    .map(|(c, _)| c)
    .collect();
    assert_eq!(codes, ["MAT003"]);
    // Alternatives cannot bind names.
    let codes: Vec<String> = errors(
        "function f(o: Option<I64>) -> Unit {\n  match o {\n    Some(n) | None => {\n    }\n  }\n}\n",
    )
    .into_iter()
    .map(|(c, _)| c)
    .collect();
    assert_eq!(codes, ["MAT007"]);
}

//! Regression tests for or-patterns and CLO001 repairs.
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

fn main_body(body: &str) -> String {
    format!("module t\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n")
}

#[test]
fn clo_repair_avoids_later_local_name() {
    let src = main_body(
        "  var n = 1\n  const f = fn() -> I64 { return n }\n  const n_now = 9\n  print(text_of_int(f() + n_now))",
    );
    let fixed = repair_fixes(&[("t.rift", &src)], "CLO001");
    assert_eq!(run(&fixed[0].1), "10\n");
}

#[test]
fn clo_repair_avoids_function_parameter_name() {
    let src = main_body(
        "  var n = 1\n  const f = fn(n_now: I64) -> I64 { return n + n_now }\n  print(text_of_int(f(9)))",
    );
    let fixed = repair_fixes(&[("t.rift", &src)], "CLO001");
    assert_eq!(run(&fixed[0].1), "10\n");
}

#[test]
fn clo_repair_refreshes_copy_in_while_condition() {
    let src = main_body(
        "  var n = 0\n  while list_any<I64>([0], fn(x: I64) -> Bool { return n < 2 }) {\n    n = n + 1\n    if n == 4 { break }\n  }\n  print(text_of_int(n))",
    );
    // A copy before the loop would not see the loop's changes, so there is no repair.
    let found: Vec<_> = diags(&src)
        .into_iter()
        .filter(|d| d.code == "CLO001")
        .collect();
    assert_eq!(found.len(), 1);
    assert!(found[0].repairs.is_empty());
}

#[test]
fn clo_repair_keeps_copies_for_separate_function_values_distinct() {
    let src = main_body(
        "  var n = 1\n  const f = fn() -> I64 { return n }\n  n = 2\n  const g = fn() -> I64 { return n }\n  print(text_of_int(f() + g()))",
    );
    let found: Vec<_> = diags(&src)
        .into_iter()
        .filter(|d| d.code == "CLO001")
        .collect();
    assert_eq!(found.len(), 2);
    let mut files = vec![("test.rift".to_string(), src)];
    // Apply in reverse source order so both original locations stay valid.
    for d in found.iter().rev() {
        apply(&mut files, &d.repairs[0]);
    }
    assert_eq!(run(&files[0].1), "3\n");
}

#[test]
fn or_disjoint_alternatives_obey_work_budget() {
    let first = (0..5000)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(" | ");
    let second = (5000..10000)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(" | ");
    let src = format!(
        "module t\nfunction f(n: I64) -> I64 {{\n  match n {{\n    {first} => return 1\n    {second} => return 2\n    _ => return 3\n  }}\n}}\n"
    );
    // Comparing these two disjoint alternatives visits 25 million literal pairs,
    // within the comparison limit of 200 million (`COMPARE_LIMIT` in `src/exhaust.rs`).
    let (codes, compares) = codes_and_compares(&src);
    assert!(!codes.contains(&"MAT006"), "{codes:?}");
    assert!(compares < 26_000_000, "{compares} comparisons");
    // Twelve times as many alternatives per arm pass the limit.
    let first = (0..60000)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(" | ");
    let second = (60000..120000)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(" | ");
    let src = format!(
        "module t\nfunction f(n: I64) -> I64 {{\n  match n {{\n    {first} => return 1\n    {second} => return 2\n    _ => return 3\n  }}\n}}\n"
    );
    // The limit stops the comparisons; without it they would be 3.6 billion.
    let (codes, compares) = codes_and_compares(&src);
    assert!(codes.contains(&"MAT006"), "{codes:?}");
    assert!(compares < 201_000_000, "{compares} comparisons");
}

/// The error codes for `src`, and the pattern comparisons the check of `t.f` made.
fn codes_and_compares(src: &str) -> (Vec<&'static str>, u64) {
    let ws = build(&[("t.rift", src)]);
    let codes = diags_of(&ws).iter().map(|d| d.code).collect();
    let compares = ws.match_work(ws.lookup("t", "f").unwrap()).compares();
    eprintln!("{compares} comparisons");
    (codes, compares)
}

#[test]
fn or_coverage_matches_finite_enumeration() {
    use rift::check::Ty;
    use rift::exhaust::{Case, Coverage, Pat};
    // The three values are Some(false), Some(true), and None.
    let patterns = vec![
        (Pat::Any, 7u16),
        (Pat::Ctor(0, vec![Pat::Ctor(0, vec![])]), 1),
        (Pat::Ctor(0, vec![Pat::Ctor(1, vec![])]), 2),
        (Pat::Ctor(1, vec![]), 4),
        (Pat::Ctor(0, vec![Pat::Any]), 3),
        (
            Pat::Ctor(
                0,
                vec![Pat::Or(vec![Pat::Ctor(0, vec![]), Pat::Ctor(1, vec![])])],
            ),
            3,
        ),
        (
            Pat::Or(vec![
                Pat::Ctor(0, vec![Pat::Ctor(0, vec![])]),
                Pat::Ctor(1, vec![]),
            ]),
            5,
        ),
        (
            Pat::Or(vec![
                Pat::Ctor(1, vec![]),
                Pat::Or(vec![
                    Pat::Ctor(0, vec![Pat::Ctor(1, vec![])]),
                    Pat::Ctor(1, vec![]),
                ]),
            ]),
            6,
        ),
        (Pat::Or(vec![Pat::Ctor(1, vec![]), Pat::Any]), 7),
    ];
    let mut seed = 7u64;
    for _ in 0..1000 {
        let mut cases = |ty: &Ty| match ty {
            Ty::Bool => Some(vec![
                Case {
                    name: "false".into(),
                    fields: vec![],
                },
                Case {
                    name: "true".into(),
                    fields: vec![],
                },
            ]),
            Ty::Option(t) => Some(vec![
                Case {
                    name: "Some".into(),
                    fields: vec![*t.clone()],
                },
                Case {
                    name: "None".into(),
                    fields: vec![],
                },
            ]),
            _ => None,
        };
        let mut coverage = Coverage::new(&mut cases);
        let tys = vec![Ty::Option(Box::new(Ty::Bool)); 2];
        let mut rows = Vec::new();
        let mut covered = 0u16;
        for _ in 0..8 {
            let mut next = || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                &patterns[seed as usize % patterns.len()]
            };
            let (a, am) = next();
            let (b, bm) = next();
            let mut mask = 0;
            for i in 0..3 {
                for j in 0..3 {
                    if am & (1 << i) != 0 && bm & (1 << j) != 0 {
                        mask |= 1 << (i * 3 + j);
                    }
                }
            }
            let q = vec![a.clone(), b.clone()];
            assert_eq!(
                coverage.useful(&rows, &q, &tys).ok(),
                Some(mask & !covered != 0),
                "rows={rows:?}, q={q:?}"
            );
            covered |= mask;
            rows.push(q);
            let missing = coverage
                .missing(&rows, &tys, 10)
                .ok()
                .expect("small finite space");
            assert_eq!(missing.is_empty(), covered == 511, "rows={rows:?}");
        }
    }
}

#[test]
fn nested_or_patterns_match_the_correct_values() {
    let src = r#"module t
type Pair = union { P(Option<I64>, Option<I64>) }
function classify(p: Pair) -> I64 {
   match p {
     Pair.P(Some(0 | 1), Some(2 | 3)) | Pair.P(None, Some(4 | 5)) => return 1
     Pair.P(Some(2 | 3 | _), None) => return 2
     _ => return 3
   }
}
function main() -> Unit
effects { io }
{
   const values: List<Option<I64>> = [None, Some(0), Some(1), Some(2), Some(3), Some(4), Some(5), Some(6)]
   for a in values {
     for b in values {
       print(text_of_int(classify(Pair.P(a, b))))
     }
   }
}
 "#;
    let mut expected = String::new();
    for a in -1..7 {
        for b in -1..7 {
            let n = if ((a == 0 || a == 1) && (b == 2 || b == 3)) || (a == -1 && (b == 4 || b == 5))
            {
                1
            } else if a != -1 && b == -1 {
                2
            } else {
                3
            };
            expected.push_str(&format!("{n}\n"));
        }
    }
    assert_eq!(run(src), expected);
}

#[test]
fn nested_alternative_bindings_are_rejected() {
    for pattern in [
        "Some(n | 0)",
        "Some(Some(n) | None) | None",
        "Some(Some(n | 0)) | None",
    ] {
        let ty = if pattern == "Some(n | 0)" {
            "Option<I64>"
        } else {
            "Option<Option<I64>>"
        };
        let src = format!(
            "module t\nfunction f(x: {ty}) -> Unit {{\n  match x {{\n    {pattern} => {{}}\n    _ => {{}}\n  }}\n}}\n"
        );
        assert!(codes(&src).contains(&"MAT007"), "{src}");
    }
}

#[test]
fn checked_integer_helpers_match_rust_at_boundaries() {
    let values = [
        i64::MIN,
        i64::MIN + 1,
        -3,
        -1,
        0,
        1,
        3,
        i64::MAX - 1,
        i64::MAX,
    ];
    let mut body = String::new();
    let mut expected = String::new();
    for a in values {
        for b in values {
            for (name, result) in [
                ("add", a.checked_add(b)),
                ("sub", a.checked_sub(b)),
                ("mul", a.checked_mul(b)),
                ("div", a.checked_div(b)),
                ("rem", a.checked_rem(b)),
            ] {
                body.push_str(&format!("  match int_{name}_checked({a}, {b}) {{\n    Some(n) => print(text_of_int(n))\n    None => print(\"none\")\n  }}\n"));
                expected.push_str(&format!(
                    "{}\n",
                    result.map_or_else(|| "none".into(), |n| n.to_string())
                ));
            }
        }
    }
    assert_eq!(run(&main_body(&body)), expected);
}

#[test]
fn clo_repairs_in_blocks_and_nested_function_values() {
    let call = "print(text_of_int(f()))";
    let declaration = "const f = fn() -> I64 { return n }";
    let cases = [
        format!("  if true {{\n    {declaration}\n    {call}\n  }}"),
        format!("  while n < 2 {{\n    {declaration}\n    {call}\n    n = n + 1\n  }}"),
        format!("  for i in [0] {{\n    {declaration}\n    {call}\n  }}"),
        format!("  match Some(0) {{\n    Some(_) => {{\n      {declaration}\n      {call}\n    }}\n    None => {{}}\n  }}"),
        format!("  if false {{}} else if true {{\n    {declaration}\n    {call}\n  }}"),
        format!("  // Keep this comment.\n  const f =\n    fn() -> I64 {{\n      return n\n    }}\n  {call}"),
        "  const outer = fn() -> fn() -> I64 {\n    return fn() -> I64 { return n }\n  }\n  n = 8\n  const f = outer()\n  print(text_of_int(f()))".into(),
        "  const outer = fn() -> I64 {\n    var m = 1\n    const inner = fn() -> I64 { return m }\n    return inner()\n  }\n  print(text_of_int(outer()))".into(),
    ];
    for body in cases {
        let src = main_body(&format!("  var n = 1\n{body}"));
        let fixed = repair_fixes(&[("t.rift", &src)], "CLO001");
        assert_eq!(run(&fixed[0].1), "1\n", "{body}");
    }
}

#[test]
fn clo_repairs_for_several_vars_in_one_function_value() {
    let src = main_body(
        "  var a = 1\n  var b = 2\n  const f = fn() -> I64 { return a + b + a }\n  print(text_of_int(f()))",
    );
    // One diagnostic names both variables; its repair copies both.
    let found: Vec<_> = diags(&src)
        .into_iter()
        .filter(|d| d.code == "CLO001")
        .collect();
    assert_eq!(found.len(), 1);
    let mut files = vec![("test.rift".to_string(), src)];
    apply(&mut files, &found[0].repairs[0]);
    assert!(!diags(&files[0].1).iter().any(|d| d.code == "CLO001"));
    assert_eq!(run(&files[0].1), "4\n");
}

#[test]
fn clo_repair_avoids_an_existing_enclosing_name() {
    let src = main_body(
        "  const n_now = 9\n  var n = 1\n  if true {\n    const f = fn() -> I64 { return n }\n    print(text_of_int(f() + n_now))\n  }",
    );
    let found: Vec<_> = diags(&src)
        .into_iter()
        .filter(|d| d.code == "CLO001")
        .collect();
    // The repair picks a name the function does not use.
    assert_eq!(found.len(), 1);
    let fixed = repair_fixes(&[("t.rift", &src)], "CLO001");
    assert!(fixed[0].1.contains("const n_now2 = n"), "{}", fixed[0].1);
    assert_eq!(run(&fixed[0].1), "10\n");
}

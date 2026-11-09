//! Tests for the review of match values and float functions.
mod common;

use common::*;
use rift::host::LiveHost;
use rift::vm::{self, Limits};

fn module(items: &str) -> String {
    format!("module t\n{items}\n")
}

fn main_body(body: &str) -> String {
    module(&format!(
        "function main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}"
    ))
}

fn run(src: &str) -> Result<String, String> {
    let ws = build(&[("t.rift", src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "the program has errors: {errors:#?}");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let result = vm::run(
        &ws,
        ws.lookup("t", "main").unwrap(),
        Vec::new(),
        &mut host,
        Limits::default(),
    );
    drop(host);
    result
        .map(|_| String::from_utf8(out).unwrap())
        .map_err(|t| t.message)
}

#[test]
fn match_infers_function_effects_like_if() {
    let body = r#"
  const pure = fn() -> Unit {}
  const noisy = fn() -> Unit effects { io } { print("chosen") }
  const selected = CHOICE
  selected()
"#;
    assert_eq!(
        run(&main_body(
            &body.replace("CHOICE", "if false { pure } else { noisy }")
        ))
        .unwrap(),
        "chosen\n"
    );
    assert_eq!(
        run(&main_body(&body.replace(
            "CHOICE",
            "match false { true => pure, false => noisy }"
        )))
        .unwrap(),
        "chosen\n"
    );
}

#[test]
fn nested_matches_preserve_values_and_lists() {
    let src = main_body(
        r#"
  const xs = [10, 20]
  const ys = list_push<I64>(xs, match Some(30) { Some(n) => match n { 0 | 1 => 0, _ => n }, None => 0 })
  print(text_of_int(100 + match true { true => list_length<I64>(ys), false => 0 }))
  if match Some(xs) { Some(items) => list_length<I64>(items) == 2, None => false } {
    print(text_of_int(list_length<I64>(xs)))
  }
  const zs = if match false { true => false, false => true } {
    match Some(ys) { Some(items) => items, None => [] }
  } else { [] }
  print(text_of_int(list_length<I64>(zs)))
  print(text_of_int(list_length<I64>(ys)))
  const f = match Some(zs) {
    Some(items) => fn() -> I64 { return match Some(items) { Some(values) => list_length<I64>(values), None => 0 } }
    None => fn() -> I64 { return 0 }
  }
  print(text_of_int(f()))
  print(text_of_int(match Some(4) { Some(n) => n, None => 0 } + match Some(5) { Some(n) => n, None => 0 }))
"#,
    );
    assert_eq!(run(&src).unwrap(), "103\n2\n3\n3\n3\n9\n");
}

#[test]
fn match_try_unwinds_pending_operands() {
    let src = module(
        r#"
function pick(ok: Bool) -> Result<I64, Text> {
  const f = fn(b: Bool) -> Result<I64, Text> {
    const r: Result<I64, Text> = if b { Ok(3) } else { Err("stop") }
    return Ok(100 + match Some(7) { Some(n) => n + r?, None => 0 })
  }
  return f(ok)
}
function main() -> Unit effects { io } {
  for b in [true, false] {
    print(match pick(b) { Ok(n) => text_of_int(n), Err(e) => e })
  }
}
"#,
    );
    assert_eq!(run(&src).unwrap(), "110\nstop\n");
}

#[test]
fn statement_and_value_match_diagnostics_agree() {
    for (ty, arms, expected) in [
        ("Bool", "true => BODY", vec!["MAT001"]),
        ("Bool", "_ => BODY, false => BODY", vec!["MAT003"]),
        ("F64", "_ => BODY", vec!["MAT002"]),
        ("List<I64>", "_ => BODY", vec!["MAT002"]),
        ("Bool", "Some(n) => BODY", vec!["MAT002"]),
        ("Option<I64>", "Some(n) | None => BODY", vec!["MAT007"]),
    ] {
        for value in [false, true] {
            let arms = arms.replace("BODY", if value { "0" } else { "const _ = 0" });
            let src = module(&format!(
                "function f(x: {ty}) -> Unit {{ {}match x {{ {arms} }} }}",
                if value { "const _ = " } else { "" }
            ));
            let found: Vec<_> = diags(&src)
                .into_iter()
                .filter(|d| !rift::diag::is_lint(d.code))
                .collect();
            assert_eq!(
                found.iter().map(|d| d.code).collect::<Vec<_>>(),
                expected,
                "{src}\n{found:#?}"
            );
            if expected == ["MAT001"] {
                assert_eq!(found[0].repairs.is_empty(), value);
            }
        }
    }
}

#[test]
fn fixed_float_text_handles_extremes_and_carry() {
    let src = main_body(
        r#"
  const tiny = match f64_of_text("1e-300") { Some(n) => n, None => 0.0 }
  const large = match f64_of_text("1e20") { Some(n) => n, None => 0.0 }
  const huge = match f64_of_text("1e308") { Some(n) => n, None => 0.0 }
  print(text_of_f64_fixed(999.999, 2))
  print(text_of_f64_fixed(-0.0, 17))
  print(text_of_f64_fixed(-tiny, 17))
  print(text_of_f64_fixed(large, 2))
  print(text_of_f64_fixed(f64_sqrt(-1.0), 2))
  print(text_of_f64_fixed(huge * 2.0, 2))
  print(text_of_f64_fixed(-huge * 2.0, 2))
  print(text_of_f64_fixed(0.375, 2))
  print(text_of_f64_fixed(-0.375, 2))
  print(text_of_f64(f64_round(-2.5)))
  print(text_of_f64(f64_floor(-2.5)))
  print(text_of_f64(f64_ceil(-2.5)))
  print(text_of_f64(f64_abs(-2.5)))
"#,
    );
    assert_eq!(
        run(&src).unwrap(),
        "1000.00\n0.00000000000000000\n0.00000000000000000\n100000000000000000000.00\nNaN\ninf\n-inf\n0.38\n-0.38\n-3.0\n-3.0\n-2.0\n2.5\n"
    );
}

#[test]
fn match_values_with_many_arms_run_the_selected_arm() {
    let mut arms = String::new();
    for n in 0..2000 {
        arms.push_str(&format!("{n} => {n} + 1,\n"));
    }
    arms.push_str("_ => -1");
    let src = module(&format!(
        "function pick(n: I64) -> I64 {{ return match n {{ {arms} }} }}\nfunction main() -> Unit effects {{ io }} {{\nprint(text_of_int(pick(0)))\nprint(text_of_int(pick(1999)))\nprint(text_of_int(pick(2000)))\n}}"
    ));
    assert_eq!(run(&src).unwrap(), "1\n2000\n-1\n");
}

#[test]
fn match_patterns_reject_shadowing_but_allow_later_reuse() {
    let src = main_body(
        r#"
  const xs = match Some([1, 2]) { Some(items) => items, None => [] }
  const items = [3, 4, 5]
  print(text_of_int(list_length<I64>(xs) + list_length<I64>(items)))
"#,
    );
    assert_eq!(run(&src).unwrap(), "5\n");
    let src =
        module("function f(n: I64) -> I64 { return match Some(2) { Some(n) => n, None => 0 } }");
    assert_eq!(
        diags(&src)
            .into_iter()
            .filter(|d| !rift::diag::is_lint(d.code))
            .map(|d| d.code)
            .collect::<Vec<_>>(),
        ["NAM006"]
    );
}

#[test]
fn match_value_and_statement_parser_boundaries() {
    let src = main_body(
        r#"
  match match Some(1) { Some(n) => n, None => 0 } {
    1 => print("one")
    _ => print("other")
  }
  const r = match true { true => if true { 2 } else { 3 }, false => 4 }
  print(text_of_int(r))
  print(text_of_int((match true { true => [5], false => [6] })[0]))
"#,
    );
    assert_eq!(run(&src).unwrap(), "one\n2\n5\n");
}

#[test]
fn statement_and_value_matches_share_the_coverage_limit() {
    let mut seed = 7_u64;
    let fields = vec!["Bool"; 100].join(", ");
    let mut arms = String::new();
    for _ in 0..1000 {
        let args: Vec<_> = (0..100)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                match seed % 6 {
                    0 => "true",
                    1 => "false",
                    _ => "_",
                }
            })
            .collect();
        arms.push_str(&format!("P.P({}) => BODY,\n", args.join(", ")));
    }
    arms.push_str("_ => BODY");
    for value in [false, true] {
        let arms = arms.replace("BODY", if value { "0" } else { "const _ = 0" });
        let src = module(&format!(
            "type P = union {{\nP({fields})\n}}\nfunction f(x: P) -> Unit {{ {}match x {{ {arms} }} }}",
            if value { "const _ = " } else { "" }
        ));
        let errors: Vec<_> = diags(&src)
            .into_iter()
            .filter(|d| !rift::diag::is_lint(d.code))
            .map(|d| d.code)
            .collect();
        assert_eq!(errors, ["MAT006"]);
    }
}

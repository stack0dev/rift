//! The text functions in the prelude, text ordering, and number conversions.

mod common;

use common::*;
use rift::host::LiveHost;
use rift::vm::{self, Limits};

/// Runs `t.main` with `body` and returns its output, or the run-time error message.
fn run(body: &str) -> Result<String, String> {
    let src = format!("module t\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n");
    let ws = build(&[("t.rift", &src)]);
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

/// Prints `expr`, a `Text` expression, for each one.
fn prints(exprs: &[&str]) -> String {
    let body: Vec<String> = exprs.iter().map(|e| format!("  print({e})")).collect();
    run(&body.join("\n")).unwrap()
}

fn lines(items: &[&str]) -> String {
    items.iter().map(|l| format!("{l}\n")).collect()
}

#[test]
fn slice_counts_characters() {
    let out = prints(&[
        r#"text_slice("hello", 1, 4)"#,
        r#"text_slice("héllo wörld", 1, 8)"#,
        r#"text_slice("日本語", 2, 3)"#,
        r#"text_slice("abc", 3, 3)"#,
        r#"text_of_int(text_length("héllo"))"#,
    ]);
    assert_eq!(out, lines(&["ell", "éllo wö", "語", "", "5"]));
}

#[test]
fn find_contains_and_affixes() {
    let body = r#"  match text_find("añb añb", "b") {
    Some(i) => print(text_of_int(i))
    None => print("none")
  }
  match text_find("abc", "z") {
    Some(i) => print(text_of_int(i))
    None => print("none")
  }
  if text_contains("rift", "if") && text_starts_with("rift", "ri") && text_ends_with("rift", "ft") {
    print("yes")
  }
  if !text_contains("rift", "x") && !text_starts_with("rift", "if") {
    print("no")
  }"#;
    assert_eq!(run(body).unwrap(), lines(&["2", "none", "yes", "no"]));
}

#[test]
fn text_find_last_counts_characters_and_includes_overlapping_matches() {
    let body = r#"  for part in ["aba", "é", "β", "", "éababa!", "a"] {
    match text_find_last("éababa", part) {
      Some(i) => print(text_of_int(i))
      None => print("none")
    }
  }
  if text_find_last("", "") == Some(0) { print("empty") }
  if text_find_last("é🍎日🍎", "🍎") == Some(3) { print("last") }"#;
    assert_eq!(
        run(body).unwrap(),
        lines(&["3", "0", "none", "6", "none", "5", "empty", "last"])
    );
}

#[test]
fn split_join_trim_replace_and_case() {
    let out = prints(&[
        r#"text_join(text_split("a,b,,c", ","), "|")"#,
        r#"text_join(text_split("", ","), "|")"#,
        r#"text_of_int(list_length<Text>(text_split("a--b", "--")))"#,
        r#"text_join([], ", ")"#,
        r#""[" + text_trim("  \t pad \n ") + "]""#,
        r#"text_replace("one two two", "two", "2")"#,
        r#"text_upper("Straße")"#,
        r#"text_lower("ÀBC")"#,
    ]);
    assert_eq!(
        out,
        lines(&["a|b||c", "", "2", "", "[pad]", "one 2 2", "STRASSE", "àbc"])
    );
}

#[test]
fn chars_and_codes() {
    let out = prints(&[
        r#"text_join(text_chars("aé日"), " ")"#,
        r#"text_of_int(text_codes("aé")[1])"#,
        r#"text_of_codes([104, 105, 233])"#,
        r#"text_of_codes(text_codes("round trip ✓"))"#,
    ]);
    assert_eq!(out, lines(&["a é 日", "233", "hié", "round trip ✓"]));
}

#[test]
fn number_conversions() {
    let body = r#"  for t in ["42", "-7", "+3", "", " 1", "1.5", "99999999999999999999"] {
    match int_of_text(t) {
      Some(n) => print(text_of_int(n))
      None => print("none")
    }
  }
  for t in ["2.5", "1e3", "-0.25", "inf", "abc"] {
    match f64_of_text(t) {
      Some(f) => print(text_of_f64(f))
      None => print("none")
    }
  }
  print(text_of_f64(1.0))
  print(text_of_f64(0.1 + 0.2))
  print(text_of_f64(f64_of_int(3)))
  print(text_of_int(int_of_f64(-2.9)))
  print(text_of_int(int_of_f64(2.9)))"#;
    assert_eq!(
        run(body).unwrap(),
        lines(&[
            "42",
            "-7",
            "3",
            "none",
            "none",
            "none",
            "none",
            "2.5",
            "1000.0",
            "-0.25",
            "inf",
            "none",
            "1.0",
            "0.30000000000000004",
            "3.0",
            "-2",
            "2",
        ])
    );
}

#[test]
fn text_orders_by_code_point() {
    let body = r#"  if "apple" < "banana" && "b" > "a" && "a" <= "a" && "ab" >= "a" && "Z" < "a" && "z" < "é" {
    print("ordered")
  }
  if "b" < "a" || "a" > "a" {
    print("wrong")
  }"#;
    assert_eq!(run(body).unwrap(), "ordered\n");
}

#[test]
fn ascii_flag_follows_the_contents() {
    // Each result goes through a slice, which uses the flag to find byte positions.
    let out = prints(&[
        r#"text_slice("é" + "ab", 1, 3)"#,
        r#"text_slice(text_lower("ÀB"), 1, 2)"#,
        r#"text_slice(text_replace("aéb", "é", "e"), 1, 3)"#,
        r#"text_slice(text_join(["é", "x"], ""), 1, 2)"#,
        r#"text_slice(text_split("é,xy", ",")[1], 1, 2)"#,
        r#"text_slice(text_trim(" éa "), 1, 2)"#,
        r#"text_slice(text_of_codes([233, 97]), 1, 2)"#,
    ]);
    assert_eq!(out, lines(&["ab", "b", "eb", "x", "y", "a", "a"]));
}

#[test]
fn bad_arguments_stop_the_program() {
    let cases = [
        (
            r#"  const _ = text_slice("abc", 1, 4)"#,
            "text_slice from 1 to 4 is outside the text (length 3)",
        ),
        (
            r#"  const _ = text_slice("é", -1, 1)"#,
            "text_slice from -1 to 1 is outside the text (length 1)",
        ),
        (
            r#"  const _ = text_slice("éa", 2, 1)"#,
            "text_slice from 2 to 1 is outside the text (length 2)",
        ),
        (
            r#"  const _ = text_split("abc", "")"#,
            "text_split needs a separator that is not empty",
        ),
        (
            r#"  const _ = text_replace("abc", "", "x")"#,
            "text_replace needs a text to replace that is not empty",
        ),
        (
            "  const _ = text_of_codes([55296])",
            "55296 is not a Unicode character code",
        ),
        (
            "  const _ = text_of_codes([-1])",
            "-1 is not a Unicode character code",
        ),
        (
            "  const _ = int_of_f64(10000000000000000000.0)",
            "int_of_f64: 1e19 does not fit in I64",
        ),
        (
            "  const _ = int_of_f64(0.0 / 0.0)",
            "int_of_f64: NaN does not fit in I64",
        ),
    ];
    for (body, want) in cases {
        assert_eq!(run(body).unwrap_err(), want, "{body}");
    }
}

#[test]
fn ordering_needs_two_texts_or_two_numbers() {
    let ws = build(&[(
        "t.rift",
        "module t\n\nfunction f() -> Bool {\n  return \"a\" < 1\n}\n\nfunction g() -> Bool {\n  return true < false\n}\n",
    )]);
    let codes: Vec<_> = diags_of(&ws).iter().map(|d| d.code).collect();
    assert_eq!(codes, ["TYP008", "TYP008"]);
}

#[test]
fn scanning_ascii_text_by_position_is_fast() {
    // `n` one-character slices of an `n`-character text. Without the ASCII flag each
    // slice would scan from the start, so four times the length would take 16 times as
    // long. The scan is in the standard library, where nothing counts it, so the test
    // reads the CPU time of this thread.
    assert_cpu_linear("CPU time", 50_000, 8, |n| {
        let body = format!(
            r#"  var parts: List<Text> = []
  var i = 0
  while i < {n} {{
    parts = list_push<Text>(parts, "x")
    i = i + 1
  }}
  const big = text_join(parts, "")
  var count = 0
  var j = 0
  while j < text_length(big) {{
    if text_slice(big, j, j + 1) == "x" {{
      count = count + 1
    }}
    j = j + 1
  }}
  print(text_of_int(count))"#
        );
        assert_eq!(run(&body).unwrap(), format!("{n}\n"));
    });
}

#[test]
fn float_rounding_math_and_fixed_text() {
    let out = prints(&[
        r#"text_of_f64(f64_round(2.5)) + " " + text_of_f64(f64_round(-2.5)) + " " + text_of_f64(f64_floor(-1.5)) + " " + text_of_f64(f64_ceil(1.2))"#,
        r#"text_of_f64(f64_abs(-3.0)) + " " + text_of_f64(f64_sqrt(16.0)) + " " + text_of_f64(f64_sqrt(-1.0))"#,
        r#"text_of_f64_fixed(2.0 / 3.0, 2) + " " + text_of_f64_fixed(0.125, 2) + " " + text_of_f64_fixed(1.005, 2) + " " + text_of_f64_fixed(1234.5, 0)"#,
        r#"text_of_f64_fixed(-0.4, 0) + " " + text_of_f64_fixed(-0.001, 2) + " " + text_of_f64_fixed(-1.25, 1) + " " + text_of_f64_fixed(3.0, 3)"#,
    ]);
    assert_eq!(
        out,
        lines(&[
            "3.0 -3.0 -2.0 2.0",
            "3.0 4.0 NaN",
            "0.67 0.12 1.00 1234",
            "0 0.00 -1.2 3.000",
        ])
    );
    assert_eq!(
        run("  const _ = text_of_f64_fixed(1.0, 18)").unwrap_err(),
        "text_of_f64_fixed needs 0 to 17 decimals, but got 18"
    );
}

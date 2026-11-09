//! `x?`: the value inside `Ok` or `Some`, or an early return of the `Err` or `None`.

mod common;

use common::*;
use rift::host::LiveHost;
use rift::vm::{self, Limits};

fn module(items: &str) -> String {
    format!("module t\n\n{items}")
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
    let main = ws.lookup("t", "main").unwrap();
    let r = vm::run(&ws, main, Vec::new(), &mut host, Limits::default());
    drop(host);
    let text = String::from_utf8(out).unwrap();
    r.map(|_| text).map_err(|t| t.message)
}

fn errors(items: &str) -> Vec<(String, String)> {
    let ws = build(&[("t.rift", &module(items))]);
    diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .map(|d| (d.code.to_string(), d.message.clone()))
        .collect()
}

const HELPERS: &str = "function half(n: I64) -> Result<I64, Text> {\n  if n % 2 != 0 {\n    return Err(text_of_int(n) + \" is odd\")\n  }\n  return Ok(n / 2)\n}\n\nfunction show(r: Result<I64, Text>) -> Text {\n  match r {\n    Ok(n) => return text_of_int(n)\n    Err(m) => return \"error: \" + m\n  }\n}\n\n";

#[test]
fn results_propagate_errors() {
    let src = module(&format!(
        "{HELPERS}function quarter(n: I64) -> Result<I64, Text> {{\n  return Ok(half(half(n)?)?)\n}}\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n  print(show(quarter(12)))\n  print(show(quarter(6)))\n  print(show(quarter(7)))\n}}\n"
    ));
    assert_eq!(run(&src).unwrap(), "3\nerror: 3 is odd\nerror: 7 is odd\n");
}

#[test]
fn options_propagate_none() {
    let src = module(
        "function first_char(t: Text) -> Option<Text> {\n  if text_length(t) == 0 {\n    return None\n  }\n  return Some(text_slice(t, 0, 1))\n}\n\nfunction initials(a: Text, b: Text) -> Option<Text> {\n  return Some(first_char(a)? + first_char(b)?)\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  match initials(\"ada\", \"lovelace\") {\n    Some(t) => print(t)\n    None => print(\"none\")\n  }\n  match initials(\"ada\", \"\") {\n    Some(t) => print(t)\n    None => print(\"none\")\n  }\n}\n",
    );
    assert_eq!(run(&src).unwrap(), "al\nnone\n");
}

#[test]
fn an_early_return_inside_loops_and_matches_leaves_cleanly() {
    let src = module(&format!(
        "{HELPERS}function sum_halves(xs: List<I64>) -> Result<I64, Text> {{\n  var total = 0\n  for x in xs {{\n    match Some(x) {{\n      Some(v) => total = total + half(v)?\n      None => {{\n      }}\n    }}\n  }}\n  return Ok(total)\n}}\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n  print(show(sum_halves([2, 4, 6])))\n  print(show(sum_halves([2, 3, 6])))\n  var i = 0\n  while i < 1000 {{\n    const _ = sum_halves([1])\n    i = i + 1\n  }}\n  print(\"done\")\n}}\n"
    ));
    assert_eq!(run(&src).unwrap(), "6\nerror: 3 is odd\ndone\n");
}

#[test]
fn ensures_runs_on_an_early_return() {
    let src = module(&format!(
        "{HELPERS}function checked(n: I64) -> Result<I64, Text>\nensures n > 0\n{{\n  return Ok(half(n)?)\n}}\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n  print(show(checked(3)))\n  print(show(checked(-2)))\n}}\n"
    ));
    let err = run(&src).unwrap_err();
    assert_eq!(err, "`ensures n > 0` failed");
}

#[test]
fn inside_a_function_value_it_returns_from_that_value() {
    let src = module(&format!(
        "{HELPERS}function main() -> Unit\neffects {{ io }}\n{{\n  const both = fn(a: I64, b: I64) -> Result<I64, Text> {{\n    return Ok(half(a)? + half(b)?)\n  }}\n  print(show(both(2, 4)))\n  print(show(both(2, 5)))\n}}\n"
    ));
    assert_eq!(run(&src).unwrap(), "3\nerror: 5 is odd\n");
}

#[test]
fn type_errors() {
    let cases = [
        // The error types differ.
        (
            "function f() -> Result<I64, Text> {\n  const r: Result<I64, I64> = Ok(1)\n  return Ok(r?)\n}\n",
            "`?` would return `Err` of type `I64` from `f`, which returns errors of type `Text`",
        ),
        // The function does not return a Result.
        (
            "function f() -> I64 {\n  const r: Result<I64, Text> = Ok(1)\n  return r?\n}\n",
            "`?` on a `Result` needs `f` to return a `Result`, but it returns `I64`",
        ),
        // Option in a Result function.
        (
            "function f() -> Result<I64, Text> {\n  const o: Option<I64> = None\n  return Ok(o?)\n}\n",
            "`?` on an `Option` needs `f` to return an `Option`, but it returns `Result<I64, Text>`",
        ),
        // Not a Result or Option.
        (
            "function f() -> Option<I64> {\n  return Some(1?)\n}\n",
            "`?` applies to a `Result` or an `Option`, not `I64`",
        ),
        // In a contract.
        (
            "function f(o: Option<I64>) -> Option<I64>\nrequires o? > 0\n{\n  return o\n}\n",
            "`?` cannot be used in `requires` or `ensures`; it would return from the function",
        ),
        // A function value returns its own type.
        (
            "function f() -> Result<I64, Text> {\n  const g = fn() -> I64 {\n    const r: Result<I64, Text> = Ok(1)\n    return r?\n  }\n  return Ok(g())\n}\n",
            "`?` on a `Result` needs this function value to return a `Result`, but it returns `I64`",
        ),
    ];
    for (items, want) in cases {
        let errs = errors(items);
        assert_eq!(errs.len(), 1, "{items}: {errs:?}");
        assert_eq!(errs[0].0, "TYP015", "{items}");
        assert_eq!(errs[0].1, want, "{items}");
    }
}

#[test]
fn the_formatter_writes_no_space_before_the_question_mark() {
    let dir = std::env::temp_dir().join(format!("rift-try-fmt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.rift");
    std::fs::write(
        &path,
        "module t\n\nfunction f(r: Result<I64, Text>) -> Result<I64, Text> {\n  return Ok(r ? + 1)\n}\n",
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("fmt")
        .arg(&path)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("return Ok(r? + 1)")
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_call_with_question_mark_can_stand_alone() {
    let src = module(
        "function check(n: I64) -> Result<Unit, Text> {\n  if n < 0 {\n    return Err(\"negative\")\n  }\n  return Ok(())\n}\n\nfunction both(a: I64, b: I64) -> Result<Unit, Text> {\n  check(a)?\n  check(b)?\n  return Ok(())\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  match both(1, -2) {\n    Ok(_) => print(\"ok\")\n    Err(m) => print(m)\n  }\n}\n",
    );
    assert_eq!(run(&src).unwrap(), "negative\n");
    // A value that is not Unit still has to be used.
    let errs = errors(
        "function f(r: Result<I64, Text>) -> Result<I64, Text> {\n  r?\n  return Ok(1)\n}\n",
    );
    assert_eq!(errs[0].0, "TYP011");
    let errs = errors(
        "function g() -> Result<I64, Text> {\n  return Ok(1)\n}\n\nfunction f() -> Result<I64, Text> {\n  g()?\n  return Ok(1)\n}\n",
    );
    assert_eq!(errs[0].0, "TYP011");
}

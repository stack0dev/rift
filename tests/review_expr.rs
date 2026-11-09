//! Review coverage for expression values and record updates.
mod common;

use common::*;
use rift::host::LiveHost;
use rift::vm::{self, Limits};

fn checked(items: &str) -> rift::store::Workspace {
    let src = format!("module t\n\n{items}");
    let ws = build(&[("t.rift", &src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "the program has errors: {errors:#?}");
    ws
}

fn run(items: &str) -> String {
    let ws = checked(items);
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let main = ws.lookup("t", "main").unwrap();
    vm::run(&ws, main, Vec::new(), &mut host, Limits::default()).unwrap();
    drop(host);
    String::from_utf8(out).unwrap()
}

#[test]
fn nested_if_values_and_branch_reads() {
    assert_eq!(
        run(r#"
function pick(b: Bool) -> Text {
  const xs = ["a", "b"]
  const ys = if b { xs } else { [xs[1], xs[0]] }
  return text_join(ys, "") + text_join(xs, "")
}
function main() -> Unit effects { io } {
  print(pick(true) + pick(false))
  print(text_of_int(10 + (if if true { false } else { true } { 2 } else { 3 }) * 2))
  if if false { true } else { true } { print("yes") }
  const f = if true { fn() -> Text { return "first" } } else { fn() -> Text { return "second" } }
  print(f())
}
"#),
        "ababbaab\n16\nyes\nfirst\n"
    );
}

#[test]
fn if_branches_receive_expected_types() {
    checked(
        r#"
function a(b: Bool) -> Option<I32> { return if b { None } else { Some(2) } }
function b(c: Bool) -> Result<List<I32>, Text> { return if c { Err("x") } else { Ok([]) } }
function c(b: Bool) -> List<Option<I32>> { return if b { [] } else { [None, Some(2)] } }
function d(b: Bool) -> Result<Unit, Text> { return if b { Ok(()) } else { Err("x") } }
"#,
    );
}

#[test]
fn try_in_if_branch_and_unit_call_statement() {
    assert_eq!(
        run(r#"
function fail() -> Result<Unit, Text> { return Err("stop") }
function value(b: Bool) -> Result<I64, Text> {
  const f = fn() -> Result<I64, Text> { return Err("inner") }
  return Ok(100 + (if b { f()? } else { 2 }))
}
function stop() -> Result<Unit, Text> {
  fail()?
  return Ok(())
}
function main() -> Unit effects { io } {
  match value(true) { Ok(n) => print(text_of_int(n)) Err(e) => print(e) }
  match value(false) { Ok(n) => print(text_of_int(n)) Err(e) => print(e) }
  match stop() { Ok(u) => print("wrong") Err(e) => print(e) }
}
"#),
        "inner\n102\nstop\n"
    );
}

#[test]
fn record_updates_calls_captures_generics_and_aliases() {
    assert_eq!(
        run(r#"
type Box<T> = record { value: T, extra: I64 }
type Outer = record { inner: Box<List<I64>>, name: Text }
function base() -> Box<List<I64>> { return Box<List<I64>> { value: [1], extra: 3 } }
function update<T>(b: Box<T>, x: T) -> Box<T> { return Box<T> { ..b, value: x } }
function main() -> Unit effects { io } {
  const b = base()
  const f = fn() -> Box<List<I64>> { return Box<List<I64>> { ..b, extra: 4 } }
  const c = Box<List<I64>> { ..f(), value: list_push<I64>(b.value, 2) }
  const d = Outer { inner: Box<List<I64>> { ..base(), extra: 5 }, name: "d" }
  const e = Outer { ..d, inner: Box<List<I64>> { ..d.inner, value: [6] } }
  const z = update<List<I64>>(c, [7])
  print(text_of_int(z.value[0]) + text_of_int(z.extra))
  print(text_of_int(b.value[0]) + text_of_int(e.inner.value[0]) + text_of_int(d.inner.value[0]))
}
"#),
        "74\n161\n"
    );
}

#[test]
fn formatting_new_values_is_stable() {
    let src = "function f(b: Bool, x: Item) -> Result<Unit, Text> {\n  const y = Item { ..x, value: if b { () } else { () } }\n  save(y)?\n  return Ok(())\n}";
    assert_eq!(rift::format::format_chunk(src), src);
}

#[test]
fn if_function_branches_use_the_declared_effects() {
    // Both functions fit the declared type when the I/O branch comes first.
    checked(
        r#"
function quiet(text: Text) -> Unit { return () }
function choose(b: Bool) -> fn(Text) -> Unit effects { io } {
  return if b { print } else { quiet }
}
"#,
    );
    assert_eq!(
        run(r#"
function quiet(text: Text) -> Unit { return () }
function choose(b: Bool) -> fn(Text) -> Unit effects { io } {
  return if b { quiet } else { print }
}
function main() -> Unit effects { io } {
  const out = choose(false)
  out("chosen")
}
"#),
        "chosen\n"
    );
}

#[test]
fn invalid_record_update_types_are_rejected() {
    for items in [
        "function f() -> I64 { return I64 { ..1 } }",
        "type U = union { A }\nfunction f(x: U) -> U { return U { ..x } }",
        "type N = nominal I64\nfunction f(x: N) -> N { return N { ..x } }",
        "type R<T> = record { value: T }\nfunction f(x: R<Text>) -> R<I64> { return R<I64> { ..x } }",
        "type R<T> = record { value: T }\nfunction f(x: R<I64>) -> R<I64> { return R<I64> { ..x, value: \"bad\" } }",
    ] {
        let src = format!("module t\n{items}\n");
        let ws = build(&[("t.rift", &src)]);
        let errors: Vec<_> = diags_of(&ws)
            .into_iter()
            .filter(|d| !rift::diag::is_lint(d.code))
            .collect();
        assert!(
            errors
                .iter()
                .any(|d| d.code == "TYP004" || d.code == "TYP001"),
            "{errors:#?}"
        );
        assert!(
            !errors.iter().any(|d| d.code.starts_with("SYN")),
            "{errors:#?}"
        );
    }
}

#[test]
fn if_and_record_values_in_conditions_and_loops() {
    assert_eq!(
        run(r#"
type R = record { ok: Bool, xs: List<I64> }
function main() -> Unit effects { io } {
  var r = R { ok: true, xs: [1] }
  var i = 0
  while if i < 3 { r.ok } else { false } {
    const xs = if i == 1 { [r.xs[0] + 1] } else { r.xs }
    r = R { ..r, xs: list_push<I64>(xs, i) }
    i = i + 1
  }
  if (R { ..r, ok: false }).ok { print("wrong") } else { print(text_of_int(r.xs[0])) }
  const f = fn(b: Bool) -> List<I64> { return if b { rift_list() } else { [9] } }
  print(text_of_int(f(false)[0]))
  print(text_of_int((if true { [3] } else { [4] })[0]))
  const unit = if true { () } else { () }
  if unit == () { print("unit") }
}
function rift_list() -> List<I64> { return [8] }
"#),
        "2\n9\n3\nunit\n"
    );
}

#[test]
fn try_in_record_base_and_if_condition_returns_early() {
    assert_eq!(
        run(r#"
type R = record { value: I64 }
function base() -> Option<R> { return None }
function condition() -> Option<Bool> { return None }
function a() -> Option<I64> {
  const r = R { ..base()?, value: 1 / 0 }
  return Some(r.value)
}
function b() -> Option<I64> { return Some(10 + (if condition()? { 2 } else { 3 })) }
function main() -> Unit effects { io } {
  match a() { None => print("a") Some(n) => print(text_of_int(n)) }
  match b() { None => print("b") Some(n) => print(text_of_int(n)) }
}
"#),
        "a\nb\n"
    );
}

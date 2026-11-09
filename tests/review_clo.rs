//! Regression tests found during the function-value review.
mod common;

use common::*;
use rift::host::LiveHost;
use rift::vm::{self, Limits};

fn run(items: &str) -> String {
    let src = format!("module t\n\n{items}\n");
    let ws = build(&[("t.rift", &src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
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

#[test]
fn lambda_parameters_are_exempt_from_unused_lints() {
    let src = "module t\nfunction make() -> fn(I64) -> I64 {\n  return fn(unused: I64) -> I64 { return 7 }\n}\n";
    let found = diags(src);
    assert!(
        found.is_empty(),
        "parameters must not receive LNT001: {found:#?}"
    );
}

#[test]
fn format_function_types_inside_type_arguments() {
    let src = "function make() -> List<fn() -> Unit> {\n  return []\n}\n";
    assert_eq!(rift::format::format_def(src), src);
}

#[test]
fn capture_runtime_matrix() {
    assert_eq!(
        run(r#"
function make(n: I64) -> fn() -> I64 {
  const xs = [n, 20]
  const z = 3
  const outer = fn(a: I64) -> fn() -> fn() -> I64 {
    return fn() -> fn() -> I64 {
      return fn() -> I64 { return z + xs[0] + a }
    }
  }
  const mid = outer(4)
  return mid()
}
function main() -> Unit
effects { io }
{
  const f = make(5)
  print(text_of_int(f()))
  const opt: Option<List<I64>> = Some([10, 11])
  match opt {
    Some(xs) => {
      const g = fn() -> I64 { return xs[1] }
      print(text_of_int(g()))
    }
    None => print("bad")
  }
}
"#),
        "12\n11\n"
    );
}

#[test]
fn generic_record_cannot_widen_a_callback_input() {
    let src = r#"module t

type Consumer<T> = record { accept: fn(T) -> Unit }

function main() -> Unit {
  const narrow = Consumer<fn() -> Unit> {
    accept: fn(callback: fn() -> Unit) -> Unit { callback() }
  }
  const wide: Consumer<fn() -> Unit effects { io }> = narrow
  const accept = wide.accept
  accept(fn() -> Unit effects { io } { print("undeclared I/O") })
}
"#;
    let ws = build(&[("t.rift", src)]);
    let found = diags_of(&ws);
    assert!(
        found.iter().any(|d| d.code == "TYP001"),
        "unsafe conversion must fail: {found:#?}"
    );
}

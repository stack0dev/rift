//! Review checks for the postfix `?` operator.
mod common;

use common::*;
use rift::host::LiveHost;
use rift::value::Value;
use rift::vm::{self, Limits};

fn errors(src: &str) -> Vec<rift::store::Located> {
    diags(src)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect()
}

fn run(items: &str) -> Result<Value, String> {
    let src = format!("module t\n{items}");
    let ws = build(&[("test.rift", &src)]);
    let found: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(found.is_empty(), "{src}\n{found:#?}");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    vm::run(
        &ws,
        ws.lookup("t", "main").unwrap(),
        Vec::new(),
        &mut host,
        Limits::default(),
    )
    .map_err(|t| t.message)
}

#[test]
fn early_returns_clear_pending_values_and_keep_ensures_inputs() {
    let contexts = [
        "return Some(10 + stop()?)",
        "return Some(add(10, add(20, stop()?)))",
        "const call = fn(a: I64, b: I64) -> I64 { return a + b }\nreturn Some(call(10, stop()?))",
        "const pending = [10, 20, stop()?]\nreturn Some(pending[0])",
        "const p = Pair { b: 10, a: stop()? }\nreturn Some(p.a)",
        "return Some([10, 20][stop()?])",
        "for x in [1, 2] {\nfor y in [3, 4] {\nmatch Some(x + y) {\nSome(z) => return Some(z + stop()?)\nNone => {}\n}\n}\n}\nreturn Some(0)",
        "match stop()? {\n0 => return Some(1)\n_ => return Some(2)\n}",
        "const before = list_length<I64>(xs)\nconst _ = stop()?\nreturn Some(before)",
        "if yes()? && stop_bool()? { return Some(1) }\nreturn Some(2)",
        "if no()? || stop_bool()? { return Some(1) }\nreturn Some(2)",
        "if stop_bool()? && yes()? { return Some(1) }\nreturn Some(2)",
        "if stop_bool()? || no()? { return Some(1) }\nreturn Some(2)",
    ];
    for body in contexts {
        for contract in ["", "ensures list_length<I64>(xs) == 3 && is_none(result)"] {
            let src = format!(
                r#"
function is_none(r: Option<I64>) -> Bool {{ match r {{ Some(_) => return false
None => return true }} }}
type Pair = record {{ a: I64, b: I64 }}
function stop() -> Option<I64> {{ return None }}
function stop_bool() -> Option<Bool> {{ return None }}
function yes() -> Option<Bool> {{ return Some(true) }}
function no() -> Option<Bool> {{ return Some(false) }}
function add(a: I64, b: I64) -> I64 {{ return a + b }}
function f(xs: List<I64>) -> Option<I64>
{contract}
{{
{body}
}}
function main() -> Option<I64> {{ return f([1, 2, 3]) }}
 "#
            );
            assert_eq!(run(&src).unwrap(), Value::variant(1, vec![]), "{body}");
        }
    }
}

#[test]
fn early_return_preserves_result_error_with_different_success_type() {
    let src = r#"
type Error = union { Bad(Text) }
function stop<A, E>(r: Result<A, E>) -> Result<List<A>, E> {
  return Ok([r?])
}
function main() -> Text {
  const r: Result<I64, Error> = Err(Error.Bad("kept"))
  match stop<I64, Error>(r) {
    Ok(_) => return "wrong"
    Err(Error.Bad(message)) => return message
  }
}
"#;
    assert_eq!(run(src).unwrap(), Value::text("kept"));
}

#[test]
fn functions_in_contracts_can_use_try_and_keep_captures() {
    let src = r#"
function good(f: fn() -> Option<I64>) -> Bool { match f() { Some(_) => return false
None => return true } }
function f(xs: List<I64>) -> Option<I64>
requires good(fn() -> Option<I64> { const n: Option<I64> = None
return Some(list_length<I64>(xs) + n?) })
ensures good(fn() -> Option<I64> { const n: Option<I64> = None
return Some(list_length<I64>(xs) + n?) })
{
  const n: Option<I64> = None
  return Some(list_length<I64>(xs) + n?)
}
function main() -> Option<I64> { return f([1, 2, 3]) }
"#;
    assert_eq!(run(src).unwrap(), Value::variant(1, vec![]));
}

#[test]
fn short_circuit_skips_try_and_lambda_return_stays_local() {
    let src = r#"
function is_none(r: Option<Bool>) -> Bool { match r { Some(_) => return false
None => return true } }
function stop() -> Option<Bool> { return None }
function f() -> Option<Bool> {
  const a = false && stop()?
  const b = true || stop()?
  const g = fn() -> Option<Bool> { return Some(true && stop()?) }
  return Some(!a && b && is_none(g()))
}
function main() -> Option<Bool> { return f() }
"#;
    assert_eq!(
        run(src).unwrap(),
        Value::variant(0, vec![Value::Bool(true)])
    );
}

#[test]
fn formatter_keeps_binary_minus_spacing_after_try() {
    let src = "function f(r: Option<I64>) -> Option<I64> {\n  return Some(r? - 1)\n}\n";
    assert!(errors(&format!("module t\n{src}")).is_empty());
    assert_eq!(rift::format::format_def(src), src);
}

#[test]
fn formatter_keeps_index_attached_after_try() {
    for src in ["function f(r: Option<List<I64>>) -> Option<I64> {\n  return Some(r?[0])\n}\n"] {
        assert!(errors(&format!("module t\n{src}")).is_empty());
        assert_eq!(rift::format::format_def(src), src);
    }
}

#[test]
fn rejects_wrong_return_types_and_direct_contract_returns() {
    for (declarations, input, ret, body) in [
        ("", "Result<I64, Text>", "Option<I64>", "return Some(r?)"),
        ("", "Option<I64>", "Result<I64, Text>", "return Ok(r?)"),
        ("", "Result<I64, I64>", "Result<I64, Text>", "return Ok(r?)"),
        (
            "type Wrapped = nominal Option<I64>",
            "Option<I64>",
            "Wrapped",
            "return Wrapped(Some(r?))",
        ),
        (
            "type Wrapped = nominal Option<I64>",
            "Wrapped",
            "Option<I64>",
            "return Some(r?)",
        ),
        ("", "I64", "Option<I64>", "return Some(r?)"),
    ] {
        let src =
            format!("module t\n{declarations}\nfunction f(r: {input}) -> {ret} {{\n{body}\n}}\n");
        let found = errors(&src);
        assert!(
            found.iter().any(|d| d.code == "TYP015"),
            "{src}\n{found:#?}"
        );
    }
    for contract in ["requires", "ensures"] {
        let src = format!(
            "module t\nfunction f(r: Option<I64>) -> Option<I64>\n{contract} r? > 0\n{{ return r }}\n"
        );
        let found = errors(&src);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].code, "TYP015");
    }
    let found = errors(
        "module t\nfunction f<T>(r: Option<I64>, fallback: T) -> T {\nconst _ = r?\nreturn fallback\n}\n",
    );
    assert!(found.iter().any(|d| d.code == "TYP015"), "{found:#?}");
    let found = errors("module t\nfunction f() -> Option<I64> { return Some(missing?) }\n");
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_ne!(found[0].code, "TYP015");
}

#[test]
fn ensures_failure_is_not_skipped_by_try() {
    let src = r#"
function f(xs: List<I64>) -> Option<I64>
ensures list_length<I64>(xs) == 0
{
  const r: Option<I64> = None
  return Some(list_length<I64>(xs) + r?)
}
function main() -> Option<I64> { return f([1, 2]) }
"#;
    assert_eq!(
        run(src).unwrap_err(),
        "`ensures list_length<I64>(xs) == 0` failed"
    );
}

#[test]
fn formatter_keeps_other_try_positions() {
    for src in [
        "function f(r: Option<I64>) -> Option<I64> {\n  return Some(-r? + r? * r?)\n}\n",
        "function f(r: Option<Option<I64>>) -> Option<I64> {\n  return Some(r??)\n}\n",
        "function f(r: Option<I64>) -> Option<I64> {\n  return Some([r?, (r?)][0]) // comment\n}\n",
        "function f(r: Option<Bool>) -> Option<Bool> {\n  return Some(!r? && r? || r?)\n}\n",
        "function f(r: Option<I64>) -> Option<Bool> {\n  return Some(r? < 3 && r? > 0)\n}\n",
        "function f(r: Option<I64>) -> Option<I64> {\n  const n = r? // comment\n  return Some(n)\n}\n",
    ] {
        let found = errors(&format!("module t\n{src}"));
        assert!(found.is_empty(), "{found:#?}");
        assert_eq!(rift::format::format_def(src), src);
    }
}

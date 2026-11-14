//! `==` and `!=` by structure (plan 092): `Option`, `Result`, records, unions, lists, maps,
//! `Bytes`, and nesting of these, in every mode. A type that holds a function value, a
//! handle, or a type parameter has no `==`, and the error says which part.

mod common;

use common::modes::*;
use common::{build, diags_of};
use rift::vm::{self, Native};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

/// What `main` of `body` prints, the same in every mode.
fn output(body: &str) -> String {
    let ws = workspace(&[("t.rift", &program(body))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let (first, _) = run_entry(&ws, main, Vec::new(), Native::Off, None);
    for mode in MODES {
        let (o, _) = run_entry(&ws, main, Vec::new(), mode, None);
        assert_eq!(o, first, "{mode:?}");
    }
    assert_eq!(first.result, Ok("Unit".into()), "{}", first.output);
    first.output
}

const TYPES: &str = "type Shape = union {
  Dot
  Circle(F64)
  Named(Text, List<I64>)
}

type Point = record {
  x: I64
  y: I64
  tag: Option<Text>
}

type Pair<A, B> = record {
  first: A
  second: B
}

type Id = nominal Point

type Chain = union {
  End
  Link(I64, Chain)
}

function parse(t: Text) -> Option<I64> {
  return int_of_text(t)
}

function chain(n: I64, last: I64) -> Chain {
  var c = Chain.End
  for i in list_range(0, n) {
    c = Chain.Link(i, c)
  }
  return Chain.Link(last, c)
}

function show(b: Bool) -> Text {
  return if b { \"t\" } else { \"f\" }
}
";

#[test]
fn every_kind_of_value_compares_by_structure_in_every_mode() {
    let body = format!(
        "{TYPES}
function main() -> Unit
effects {{ io }}
{{
  const p = Point {{ x: 1, y: 2, tag: Some(\"a\") }}
  var line = \"\"
  line = line + show(parse(\"3\") == Some(3)) + show(parse(\"x\") == None) + show(parse(\"3\") != Some(4))
  const r: Result<I64, Text> = Ok(3)
  line = line + show(r == Ok(3)) + show(r != Err(\"3\"))
  line = line + show(Shape.Circle(1.5) == Shape.Circle(1.5)) + show(Shape.Dot != Shape.Circle(0.0))
  line = line + show(Shape.Named(\"a\", [1, 2]) == Shape.Named(\"a\", [1, 2])) + show(Shape.Named(\"a\", [1]) == Shape.Named(\"a\", [1, 2]))
  line = line + show(p == Point {{ ..p, tag: Some(\"a\") }}) + show(p == Point {{ ..p, tag: None }})
  line = line + show(Id(p) == Id(p)) + show(Pair<I64, Text> {{ first: 1, second: \"a\" }} == Pair<I64, Text> {{ first: 1, second: \"b\" }})
  line = line + show([Some(1), None] == [Some(1), None]) + show([p, p] == [p])
  line = line + show(Some(bytes_of_text(\"ab\")) == bytes_of_hex(\"6162\")) + show(Some(bytes_empty()) == None)
  var a = map_empty<Text, Option<Point>>()
  var b = map_empty<Text, Option<Point>>()
  a = map_set<Text, Option<Point>>(a, \"x\", Some(p))
  a = map_set<Text, Option<Point>>(a, \"y\", None)
  b = map_set<Text, Option<Point>>(b, \"y\", None)
  b = map_set<Text, Option<Point>>(b, \"x\", Some(p))
  line = line + show(a == b) + show(a != map_remove<Text, Option<Point>>(b, \"y\"))
  line = line + show(list_contains<Shape>([Shape.Dot, Shape.Circle(2.0)], Shape.Circle(2.0)))
  const nan = 0.0 / 0.0
  line = line + show(Shape.Circle(nan) == Shape.Circle(nan))
  line = line + show(chain(1000000, 7) == chain(1000000, 7)) + show(chain(1000000, 7) == chain(1000000, 8))
  print(line)
}}
"
    );
    assert_eq!(output(&body), "ttttttttftftftftftttftf\n");
}

/// The code and the notes of each error of `body`.
fn errors(body: &str) -> Vec<(String, String, Vec<String>)> {
    let ws = build(&[("t.rift", &program(body))]);
    diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .map(|d| (d.code.to_string(), d.message.clone(), d.notes.clone()))
        .collect()
}

#[test]
fn a_type_that_holds_a_function_a_handle_or_a_type_parameter_has_no_equality() {
    let cases = [
        (
            "type R = record {\n  f: fn(I64) -> I64\n}\n\nfunction f(a: R, b: R) -> Bool {\n  return a == b\n}\n",
            "TYP008",
            "values of type `R` cannot be compared with `==`",
            "it holds a function value, and function values have no `==`",
        ),
        (
            "function f(a: Option<Channel<I64>>, b: Option<Channel<I64>>) -> Bool {\n  return a != b\n}\n",
            "TYP008",
            "values of type `Option<Channel<I64>>` cannot be compared with `!=`",
            "it holds a channel, and a task, a channel, a listener, and a connection have no `==`",
        ),
        (
            "type U = union {\n  C(Conn)\n  Nothing\n}\n\nfunction f(a: U) -> Bool {\n  return a == U.Nothing\n}\n",
            "TYP008",
            "values of type `U` cannot be compared with `==`",
            "it holds a connection, and a task, a channel, a listener, and a connection have no `==`",
        ),
        (
            "function f<T>(a: List<T>, b: List<T>) -> Bool {\n  return a == b\n}\n",
            "TYP008",
            "values of type `List<T>` cannot be compared with `==`",
            "it holds a type parameter, which does not say what its values support; this needs a concrete type",
        ),
        (
            "type P<A> = record {\n  a: A\n}\n\nfunction f(a: List<P<Task<I64>>>, t: P<Task<I64>>) -> Bool {\n  return list_contains<P<Task<I64>>>(a, t)\n}\n",
            "TYP014",
            "values of type `P<Task<I64>>` cannot be compared with `==`",
            "it holds a task, and a task, a channel, a listener, and a connection have no `==`",
        ),
    ];
    for (body, code, message, note) in cases {
        let found = errors(body);
        assert_eq!(found.len(), 1, "{body}: {found:?}");
        let (c, m, notes) = &found[0];
        assert_eq!((c.as_str(), m.as_str()), (code, message), "{body}");
        assert_eq!(notes, &[note.to_string()], "{body}");
    }
    // A type that holds itself compares, and so does a generic record of comparable
    // arguments.
    let fine = format!(
        "{TYPES}\nfunction f(a: Chain, b: Pair<Chain, Map<Text, Shape>>) -> Bool {{\n  return a == b.first && b == b\n}}\n"
    );
    assert_eq!(errors(&fine), Vec::new());
}

#[test]
fn examples_and_laws_compare_options_records_and_maps_built_in_two_orders() {
    let src = program(&format!(
        "{TYPES}
function twice(o: Option<I64>) -> Option<I64>
example twice(Some(2)) == Some(4)
example twice(None) == None
example twice(parse(\"x\")) == None
{{
  return match o {{
    Some(n) => Some(n * 2)
    None => None
  }}
}}
"
    ));
    let laws = "module laws
import t

law an_option_equals_itself(o: Option<I64>, r: Result<Text, I64>) {
  return o == o && r == r
}

law a_record_and_a_union_equal_themselves(p: t.Point, s: t.Shape, q: t.Pair<t.Shape, List<t.Point>>) {
  return p == p && s == s && q == q && !(p != p)
}

law lists_maps_and_bytes_equal_themselves(l: List<Option<t.Point>>, m: Map<Text, List<t.Shape>>, b: Bytes) {
  return l == l && m == m && b == b
}

law two_maps_built_in_different_orders_are_equal(m: Map<I64, Option<Text>>) {
  const keys = map_keys<I64, Option<Text>>(m)
  var back = map_empty<I64, Option<Text>>()
  for i in list_range(0, list_length<I64>(keys)) {
    const k = keys[list_length<I64>(keys) - 1 - i]
    back = map_set<I64, Option<Text>>(back, k, map_get_or<I64, Option<Text>>(m, k, None))
  }
  return back == m && map_keys<I64, Option<Text>>(back) == list_reverse<I64>(keys)
}

law a_changed_value_makes_maps_differ(m: Map<I64, I64>, k: I64)
requires map_size<I64, I64>(m) > 0
{
  const keys = map_keys<I64, I64>(m)
  const key = keys[int_abs(k % list_length<I64>(keys))]
  const v = map_get_or<I64, I64>(m, key, 0)
  const changed = if v == 0 { 1 } else { 0 }
  return map_set<I64, I64>(m, key, changed) != m
}

law not_every_option_is_none(o: Option<I64>) {
  return o == None
}
";
    let mut ws = build(&[("t.rift", &src), ("laws.rift", laws)]);
    ws.run_examples();
    // The laws ran: the one that is false for `Some` fails, and only it.
    let found: Vec<_> = diags_of(&ws)
        .into_iter()
        .map(|d| (d.code, d.message.clone()))
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, "LAW001");
    assert!(found[0].1.contains("not_every_option_is_none"), "{found:?}");
}

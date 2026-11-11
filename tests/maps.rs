//! Maps: the `Map<K, V>` type and the map functions in the prelude.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::*;
use rift::host::{LiveHost, decode_value, encode_value};
use rift::value::Value;
use rift::vm::{self, Limits};

fn run_src(src: &str) -> Result<String, String> {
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

fn main_src(body: &str) -> String {
    format!("module t\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n")
}

fn run(body: &str) -> String {
    run_src(&main_src(body)).unwrap()
}

fn codes_of(src: &str) -> Vec<&'static str> {
    let ws = build(&[("t.rift", src)]);
    diags_of(&ws).iter().map(|d| d.code).collect()
}

#[test]
fn set_get_has_remove_and_size() {
    let out = run(r#"  var ages = map_empty<Text, I64>()
  ages = map_set<Text, I64>(ages, "ada", 36)
  ages = map_set<Text, I64>(ages, "alan", 41)
  ages = map_set<Text, I64>(ages, "ada", 37)
  print(text_of_int(map_size<Text, I64>(ages)))
  match map_get<Text, I64>(ages, "ada") {
    Some(n) => print(text_of_int(n))
    None => print("none")
  }
  match map_get<Text, I64>(ages, "grace") {
    Some(n) => print(text_of_int(n))
    None => print("none")
  }
  ages = map_remove<Text, I64>(ages, "alan")
  ages = map_remove<Text, I64>(ages, "nobody")
  if !map_has<Text, I64>(ages, "alan") && map_has<Text, I64>(ages, "ada") {
    print("removed")
  }
  print(text_of_int(map_size<Text, I64>(ages)))"#);
    assert_eq!(out, "2\n37\nnone\nremoved\n1\n");
}

#[test]
fn keys_and_values_keep_insertion_order() {
    let out = run(r#"  var m = map_empty<I64, Text>()
  for k in [30, 10, 20, 40] {
    m = map_set<I64, Text>(m, k, text_of_int(k * 2))
  }
  m = map_set<I64, Text>(m, 10, "ten")
  m = map_remove<I64, Text>(m, 20)
  m = map_set<I64, Text>(m, 20, "back")
  for k in map_keys<I64, Text>(m) {
    print(text_of_int(k))
  }
  print(text_join(map_values<I64, Text>(m), ","))"#);
    assert_eq!(out, "30\n10\n40\n20\n60,ten,80,back\n");
}

#[test]
fn many_removals_keep_order_and_lookups() {
    // Removing most entries compacts the storage; order and lookups must survive it.
    let out = run(r#"  var m = map_empty<I64, I64>()
  var i = 0
  while i < 1000 {
    m = map_set<I64, I64>(m, i, i * i)
    i = i + 1
  }
  i = 0
  while i < 1000 {
    if i % 10 != 7 {
      m = map_remove<I64, I64>(m, i)
    }
    i = i + 1
  }
  print(text_of_int(map_size<I64, I64>(m)))
  const keys = map_keys<I64, I64>(m)
  print(text_of_int(keys[0]) + " " + text_of_int(keys[99]))
  match map_get<I64, I64>(m, 997) {
    Some(v) => print(text_of_int(v))
    None => print("none")
  }
  m = map_set<I64, I64>(m, 5, 0)
  const after = map_keys<I64, I64>(m)
  print(text_of_int(after[100]))"#);
    assert_eq!(out, "100\n7 997\n994009\n5\n");
}

#[test]
fn a_map_is_a_value() {
    let out = run(
        r#"  var m = map_set<Text, I64>(map_empty<Text, I64>(), "a", 1)
  const saved = m
  m = map_set<Text, I64>(m, "a", 2)
  m = map_set<Text, I64>(m, "b", 3)
  print(text_of_int(map_size<Text, I64>(saved)))
  match map_get<Text, I64>(saved, "a") {
    Some(n) => print(text_of_int(n))
    None => print("none")
  }"#,
    );
    assert_eq!(out, "1\n1\n");
}

#[test]
fn maps_compare_by_contents_not_order() {
    let out = run(
        r#"  const a = map_set<Text, I64>(map_set<Text, I64>(map_empty<Text, I64>(), "x", 1), "y", 2)
  const b = map_set<Text, I64>(map_set<Text, I64>(map_empty<Text, I64>(), "y", 2), "x", 1)
  const c = map_set<Text, I64>(b, "x", 5)
  if a == b && a != c {
    print("equal")
  }"#,
    );
    assert_eq!(out, "equal\n");
}

#[test]
fn nominal_and_integer_keys() {
    let src = "module t\n\ntype UserId = nominal Text\n\nfunction main() -> Unit\neffects { io }\n{\n  var m = map_empty<UserId, Bool>()\n  m = map_set<UserId, Bool>(m, UserId(\"u1\"), true)\n  if map_has<UserId, Bool>(m, UserId(\"u1\")) {\n    print(\"found\")\n  }\n  var big = map_empty<U64, I64>()\n  big = map_set<U64, I64>(big, 18446744073709551615, 1)\n  print(text_of_int(map_size<U64, I64>(big)))\n}\n";
    assert_eq!(run_src(src).unwrap(), "found\n1\n");
}

#[test]
fn a_generic_function_can_take_a_map() {
    let src = "module t\n\nfunction count<K, V>(m: Map<K, V>) -> I64 {\n  return map_size<K, V>(m)\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  const m = map_set<Text, I64>(map_empty<Text, I64>(), \"a\", 1)\n  print(text_of_int(count<Text, I64>(m)))\n}\n";
    assert_eq!(run_src(src).unwrap(), "1\n");
}

#[test]
fn key_types_are_checked() {
    let cases = [
        // Written in a signature.
        "function f(m: Map<F64, I64>) -> Unit {\n}\n",
        "function f(m: Map<List<I64>, I64>) -> Unit {\n}\n",
        // A record key, found where the map is created.
        "type P = record {\n  x: I64\n}\n\nfunction f() -> Unit {\n  const _ = map_empty<P, I64>()\n}\n",
        // A nominal type over F64.
        "type Score = nominal F64\n\nfunction f() -> Unit {\n  const _ = map_empty<Score, I64>()\n}\n",
        // A type parameter, where the map is created.
        "function f<K>() -> Map<K, I64> {\n  return map_empty<K, I64>()\n}\n",
    ];
    for body in cases {
        let src = format!("module t\n\n{body}");
        assert_eq!(codes_of(&src), ["TYP013"], "{body}");
    }
    let src = "module t\n\nfunction f(m: Map<Text, I64>) -> I64 {\n  return map_get<Text, I64>(m, 1)\n}\n";
    assert!(codes_of(src).contains(&"TYP001"));
}

#[test]
fn a_million_sets_take_linear_time() {
    // A copy of the map on each set allocates it again: the bytes grow with the square
    // of the sets.
    assert_linear("bytes allocated", 250_000, |n| {
        let body = format!(
            "  var m = map_empty<I64, I64>()\n  var i = 0\n  while i < {n} {{\n    m = map_set<I64, I64>(m, i, i)\n    i = i + 1\n  }}\n  print(text_of_int(map_size<I64, I64>(m)))"
        );
        let (out, bytes) = counting::allocated_by(|| run(&body));
        assert_eq!(out, format!("{n}\n"));
        bytes
    });
}

#[test]
fn dropping_deeply_nested_maps_does_not_overflow() {
    let src = "module t\n\ntype Tree = union {\n  Leaf\n  Node(Map<I64, Tree>)\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  var t = Tree.Leaf\n  var i = 0\n  while i < 300_000 {\n    t = Tree.Node(map_set<I64, Tree>(map_empty<I64, Tree>(), i, t))\n    i = i + 1\n  }\n  print(\"built\")\n}\n";
    assert_eq!(run_src(src).unwrap(), "built\n");
}

#[test]
fn maps_round_trip_through_traces() {
    let src = main_src(r#"  const _ = map_set<Text, I64>(map_empty<Text, I64>(), "é", 1)"#);
    run_src(&src).unwrap();
    let mut m = rift::value::Map::default();
    m.make_mut()
        .insert(rift::value::Key(Value::text("é")), Value::Int(1));
    m.make_mut()
        .insert(rift::value::Key(Value::Int(2)), Value::List(vec![].into()));
    let v = Value::Map(m);
    assert_eq!(decode_value(&encode_value(&v)).unwrap(), v);
    for bad in [
        r#"{"map":[[1.5,1]]}"#,
        r#"{"map":[[1,1],[1,2]]}"#,
        r#"{"map":[[{"list":[]},1]]}"#,
        r#"{"map":[[1]]}"#,
    ] {
        let j = rift::json::parse(bad).unwrap();
        assert!(decode_value(&j).is_err(), "{bad}");
    }
}

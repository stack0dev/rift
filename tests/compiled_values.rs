//! `==`, drops, and JSON text of nested and of very deep values in compiled programs.

mod common;
#[path = "common/compiled.rs"]
mod compiled;

use compiled::{agree_with_bytecode, compile, has_cc};

fn agree(name: &str, source: &str) {
    if has_cc() {
        let dir = common::TestDir::new(name);
        compile(&dir, source);
        agree_with_bytecode(&dir, source);
    }
}

/// Values whose parts come from few choices, so that many are equal, in another order of
/// keys and with NaN and both zeros. The program prints which pairs are equal.
const PAIRS: &str = r#"module main

type Shape = union {
  Empty
  Size(F64)
  Named(Text, List<Shape>)
}

type Item = record {
  weight: F64
  tags: Map<Text, List<F64>>
  shape: Shape
  data: Bytes
}

function number(n: I64, zero: F64) -> F64 {
  match n % 5 {
    0 => return zero
    1 => return zero * -1.0
    2 => return zero / zero
    _ => return 1.5
  }
}

function tags(n: I64, zero: F64) -> Map<Text, List<F64>> {
  var m: Map<Text, List<F64>> = map_empty()
  const keys = if n % 2 == 0 { ["a", "b", "c"] } else { ["c", "a", "b"] }
  for k in keys {
    m = map_set(m, k, [number(n / 2, zero), 2.0])
  }
  if n % 3 == 0 { m = map_remove(m, "b") }
  return m
}

function shape(n: I64, zero: F64) -> Shape {
  match n % 4 {
    0 => return Shape.Empty
    1 => return Shape.Size(number(n / 4, zero))
    _ => return Shape.Named("s", [shape(n / 4, zero), Shape.Empty])
  }
}

function item(n: I64, zero: F64) -> Item {
  return Item {
    weight: if n % 7 == 0 { number(n / 7, zero) } else { 1.0 },
    tags: tags(n / 3, zero),
    shape: shape(n / 5, zero),
    data: bytes_of_text(if n % 11 == 0 { "x" } else { "y" }),
  }
}

function digit(b: Bool) -> Text {
  return if b { "1" } else { "0" }
}

function main() -> Unit effects { io } {
  const zero = f64_of_int(text_length(""))
  const items = list_map(list_range(0, 60), fn(n: I64) -> Item { return item(n * 13, zero) })
  for a in items {
    var line = ""
    for b in items {
      line += digit(a == b) + digit(a.tags == b.tags) + digit(a.shape == b.shape)
      line += digit([a.weight] == [b.weight]) + digit(Some(a.tags) == Some(b.tags))
    }
    print(line + digit(list_contains(items, a)))
  }
  const none: Map<Text, I64> = map_empty()
  print(digit(none == map_remove(map_set(none, "a", 1), "a")))
}
"#;

#[test]
fn compiled_programs_find_the_same_values_equal_as_bytecode() {
    agree("compiled_equality", PAIRS);
}

/// Each chain is far deeper than a stack has room for.
const DEEP: &str = r#"module main

type Chain = union {
  End
  Link(I64, Chain)
}

type Row = record { n: I64, next: Option<Row> }

type Mail = union {
  Last
  Next(Channel<Mail>)
}

function chain(n: I64) -> Chain {
  var c = Chain.End
  for i in list_range(0, n) { c = Chain.Link(i, c) }
  return c
}

function rows(n: I64) -> Row {
  var r = Row { n: 0, next: None }
  for i in list_range(0, n) { r = Row { n: i, next: Some(r) } }
  return r
}

function lists(n: I64) -> Json {
  var j = Json.Null
  for _ in list_range(0, n) { j = Json.Array([j]) }
  return j
}

function maps(n: I64) -> Json {
  var j = Json.Array([])
  for _ in list_range(0, n) { j = Json.Object(map_set(map_empty(), "k", j)) }
  return j
}

function channels(n: I64) -> Mail {
  var m = Mail.Last
  for _ in list_range(0, n) {
    const c = channel<Mail>(1)
    send(c, m)
    m = Mail.Next(c)
  }
  return m
}

function in_task(n: I64) -> Bool {
  return chain(n) == chain(n)
}

function show(b: Bool) -> Unit effects { io } {
  print(if b { "true" } else { "false" })
}

function main() -> Unit effects { io } {
  const n = 400000
  show(chain(n) == chain(n))
  show(chain(n) == chain(n + 1))
  show(rows(n) == rows(n))
  show(lists(n) == lists(n))
  show(maps(n) == maps(n))
  print(text_of_int(text_length(json_text(lists(n)))))
  print(text_of_int(text_length(json_text(maps(n)))))
  show(wait(spawn in_task(n)))
  match channels(n) {
    Mail.Last => print("last")
    Mail.Next(_) => print("next")
  }
}
"#;

#[test]
fn compiled_programs_drop_and_compare_and_write_values_of_any_depth() {
    agree("compiled_deep", DEEP);
}

const JSON: &str = r#"module main

function nested(n: I64) -> Text {
  var open = ""
  var close = ""
  for _ in list_range(0, n) {
    open += "["
    close += "]"
  }
  return open + close
}

function main() -> Unit effects { io } {
  for n in [511, 512, 513] {
    match json_parse(nested(n)) {
      Ok(j) => print(text_of_int(text_length(json_text(j))))
      Err(e) => print(e)
    }
  }
  for t in ["[]", "{}", "[{},[],null]", "{\"a\":{},\"b\":[1,{\"c\":[]}],\"d\":\"\"}"] {
    match json_parse(t) {
      Ok(j) => print(json_text(j))
      Err(e) => print(e)
    }
  }
}
"#;

#[test]
fn compiled_programs_read_and_write_nested_json_as_bytecode_does() {
    agree("compiled_nested_json", JSON);
}

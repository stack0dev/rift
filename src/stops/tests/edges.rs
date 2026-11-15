//! The edges by hand.

use super::*;

#[test]
fn explore() {
    let p = Program::new(
        r#"module t

function get(items: List<I64>, i: I64) -> I64 {
  return items[i]
}

function guarded(items: List<I64>, i: I64) -> I64 {
  if i >= 0 && i < list_length<I64>(items) {
    return items[i]
  }
  return 0
}

function sum(items: List<I64>) -> I64 {
  var total = 0
  var i = 0
  while i < list_length<I64>(items) {
    total = total + items[i]
    i = i + 1
  }
  return total
}

function ranged(items: List<I64>) -> I64 {
  var total = 0
  for i in list_range(0, list_length<I64>(items)) {
    total = total + items[i]
  }
  return total
}

function first(items: List<I64>) -> I64
requires list_length<I64>(items) > 0
ensures result == items[0]
{
  return items[0]
}

function caller(items: List<I64>) -> I64 {
  if list_length<I64>(items) == 0 {
    return 0
  }
  return first(items)
}

function bad() -> I64 {
  return 1 / 0
}

function half(x: I64) -> I64
ensures result <= x || x < 0
{
  return x / 2
}

function find(b: Bytes) -> I64 {
  return match bytes_find(b, b"\r\n", 0) {
    Some(i) => int_of_u8(b[i]) + int_of_u8(b[i + 1])
    None => -1
  }
}
"#,
    );
    for f in [
        "get", "guarded", "sum", "ranged", "first", "caller", "bad", "half", "find",
    ] {
        println!("{f}:");
        for line in p.shown(f) {
            println!("  {line}");
        }
    }
}

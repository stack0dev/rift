//! Each rule of the engine made wrong, one at a time (`mutant(n)` in `engine.rs`), and
//! a program that stops at a site the wrong rule proves. Without the mutation the same
//! program stops at a site that is `open` or `fails`.
//!
//! Many programs end in `[1][5]` behind a test: the read always stops, so it shows a
//! wrong fact by standing in code the engine believes is never reached.

use super::*;

/// The number of the mutation, what it makes wrong, and the program that shows it. Each
/// program runs its functions named `t...`.
const MUTANTS: &[(u32, &str, &str)] = &[
    (
        1,
        "an index may equal the length",
        "function at(xs: List<I64>, i: I64) -> I64 {
  if i >= 0 && i <= list_length<I64>(xs) {
    return xs[i]
  }
  return 0
}
function t1() -> I64 {
  return at([1, 2], 2)
}",
    ),
    (
        2,
        "an index may be below 0",
        "function at(xs: List<I64>, i: I64) -> I64 {
  if i < list_length<I64>(xs) {
    return xs[i]
  }
  return 0
}
function t1() -> I64 {
  return at([1, 2], -1)
}",
    ),
    (
        3,
        "`+` is not checked against the largest number",
        "function f(a: I64) -> I64 {
  if a >= 0 {
    return a + 1
  }
  return 0
}
function t1() -> I64 {
  return f(9223372036854775807)
}",
    ),
    (
        4,
        "`-` is not checked against the smallest number",
        "function f(a: I64) -> I64 {
  if a <= 0 {
    return a - 1
  }
  return 0
}
function t1() -> I64 {
  return f(-9223372036854775808)
}",
    ),
    (
        5,
        "`*` never overflows",
        "function f(a: I64) -> I64 {
  return a * a
}
function t1() -> I64 {
  return f(4294967296)
}",
    ),
    (
        6,
        "`/` of the smallest number by -1 does not overflow",
        "function f(a: I64, b: I64) -> I64 {
  if b < 0 {
    return a / b
  }
  return 0
}
function t1() -> I64 {
  return f(-9223372036854775808, -1)
}",
    ),
    (
        7,
        "`%` of the smallest number by -1 does not overflow",
        "function f(a: I64, b: I64) -> I64 {
  if b < 0 {
    return a % b
  }
  return 0
}
function t1() -> I64 {
  return f(-9223372036854775808, -1)
}",
    ),
    (
        8,
        "a divisor that is 0 or more is not zero",
        "function f(a: I64, b: I64) -> I64 {
  if b >= 0 {
    return a / b
  }
  return 0
}
function t1() -> I64 {
  return f(1, 0)
}",
    ),
    (
        9,
        "`-x` never overflows",
        "function f(a: I64) -> I64 {
  return -a
}
function t1() -> I64 {
  return f(-9223372036854775808)
}",
    ),
    (
        10,
        "a shift count may equal the width",
        "function f(a: I64, n: I64) -> I64 {
  if n >= 0 && n <= 64 {
    return a << n
  }
  return 0
}
function t1() -> I64 {
  return f(1, 64)
}",
    ),
    (
        11,
        "a shift count may be below 0",
        "function f(a: I64, n: I64) -> I64 {
  if n < 64 {
    return a >> n
  }
  return 0
}
function t1() -> I64 {
  return f(1, -1)
}",
    ),
    (
        12,
        "`a < b` gives `a + 2 <= b`",
        "function f(xs: List<I64>, i: I64) -> I64 {
  if i >= 0 && i < list_length<I64>(xs) + 1 {
    return xs[i]
  }
  return 0
}
function t1() -> I64 {
  return f([1], 1)
}",
    ),
    (
        13,
        "a false `a < b` gives `a > b`",
        "function f(xs: List<I64>, i: I64) -> I64 {
  if i < -1 {
    return 0
  }
  if i < list_length<I64>(xs) {
    return xs[i]
  }
  return 0
}
function t1() -> I64 {
  return f([1], -1)
}",
    ),
    (
        14,
        "`!` does not swap the two states",
        "function f(xs: List<I64>, i: I64) -> I64 {
  if !(i >= 0 && i < list_length<I64>(xs)) {
    return xs[i]
  }
  return 0
}
function t1() -> I64 {
  return f([1], 5)
}",
    ),
    (
        15,
        "a false `a && b` means a false `a`",
        "function f(xs: List<I64>, i: I64) -> I64 {
  if i < 0 {
    return 0
  }
  if i >= list_length<I64>(xs) && i > 100 {
    return 0
  }
  return xs[i]
}
function t1() -> I64 {
  return f([1], 5)
}",
    ),
    (
        16,
        "a true `a || b` means a true `a`",
        "function f(xs: List<I64>, i: I64) -> I64 {
  if i < 0 {
    return 0
  }
  if i < list_length<I64>(xs) || i < 100 {
    return xs[i]
  }
  return 0
}
function t1() -> I64 {
  return f([1], 5)
}",
    ),
    (
        17,
        "`a != b` gives `a < b`",
        "function f(xs: List<I64>, i: I64) -> I64 {
  if i < 0 {
    return 0
  }
  if i != list_length<I64>(xs) {
    return xs[i]
  }
  return 0
}
function t1() -> I64 {
  return f([1], 5)
}",
    ),
    (
        18,
        "after an `if`, only the first branch's facts are kept",
        "function f(xs: List<I64>, c: I64) -> I64 {
  if list_length<I64>(xs) != 1 {
    return 0
  }
  var j = 0
  if c > 0 {
    j = 0
  } else {
    j = 3
  }
  return xs[j]
}
function t1() -> I64 {
  return f([7], 0)
}",
    ),
    (
        19,
        "a loop's body is decided from the state before the loop",
        "function f(xs: List<I64>) -> I64 {
  if list_length<I64>(xs) != 1 {
    return 0
  }
  var acc = 0
  var i = 0
  while i < 10 {
    acc = xs[i]
    i = i + 1
  }
  return acc
}
function t1() -> I64 {
  return f([7])
}",
    ),
    (
        20,
        "the state after a loop leaves out its `break`s",
        "function f(xs: List<I64>, c: I64) -> I64 {
  if list_length<I64>(xs) != 1 {
    return 0
  }
  var j = 0
  var i = 0
  while i < 3 {
    if c > 0 {
      j = 5
      break
    }
    i = i + 1
  }
  return xs[j]
}
function t1() -> I64 {
  return f([7], 1)
}",
    ),
    (
        21,
        "the next pass of a loop leaves out its `continue`s",
        "function f(xs: List<I64>, c: I64) -> I64 {
  if list_length<I64>(xs) != 1 {
    return 0
  }
  var j = 0
  var i = 0
  while i < 3 {
    i = i + 1
    if c > 0 {
      j = 5
      continue
    }
  }
  return xs[j]
}
function t1() -> I64 {
  return f([7], 1)
}",
    ),
    (
        22,
        "the elements of `list_range(a, b)` are below `b - 1`",
        "function f(xs: List<I64>) -> I64 {
  var acc = 0
  for i in list_range(0, list_length<I64>(xs) + 1) {
    acc = xs[i]
  }
  return acc
}
function t1() -> I64 {
  return f([7])
}",
    ),
    (
        23,
        "`list_range(a, b)` has length `b - a` also when `b < a`",
        "function f(n: I64) -> I64 {
  const r = list_range(5, n)
  if n < 5 {
    return [1][3]
  }
  return list_length<I64>(r)
}
function t1() -> I64 {
  return f(0)
}",
    ),
    (
        24,
        "`x = x + 1` leaves what was known about `x`",
        "function f(xs: List<I64>) -> I64 {
  if list_length<I64>(xs) != 1 {
    return 0
  }
  var i = 0
  i = i + 1
  return xs[i]
}
function t1() -> I64 {
  return f([7])
}",
    ),
    (
        25,
        "an assignment keeps the facts of the old number",
        "function f(xs: List<I64>) -> I64 {
  if list_length<I64>(xs) != 1 {
    return 0
  }
  var i = 0
  i = 5
  return xs[i]
}
function t1() -> I64 {
  return f([7])
}",
    ),
    (
        26,
        "a `requires` at a call is proved without a look",
        "function need(i: I64) -> I64
requires i > 0
{
  return i
}
function call(i: I64) -> I64 {
  return need(i)
}
function t1() -> I64 {
  return call(0)
}",
    ),
    (
        27,
        "an `ensures` is proved without a look",
        "function e(i: I64) -> I64
ensures result > 0
{
  return i
}
function t1() -> I64 {
  return e(0)
}",
    ),
    (
        28,
        "the return of `?` is not a return for `ensures`",
        "function e(o: Option<I64>, n: I64) -> Option<I64>
ensures n > 0
{
  const v = o?
  if n <= 0 {
    return Some(v / 0)
  }
  return Some(v)
}
function t1() -> I64 {
  return match e(None, 0) {
    Some(v) => v
    None => 0
  }
}",
    ),
    (
        29,
        "the arms after a number pattern learn that the number is that one",
        "function f(xs: List<I64>, i: I64) -> I64 {
  if list_length<I64>(xs) == 0 {
    return 0
  }
  match i {
    0 => {
      return 0
    }
    _ => {
      return xs[i]
    }
  }
}
function t1() -> I64 {
  return f([7], 5)
}",
    ),
    (
        30,
        "a conversion keeps a number that does not fit",
        "function f(n: I64) -> I64 {
  if n >= 256 && n < 300 {
    const w = int_of_u8(u8_wrap(n))
    if w < 256 {
      return [1][5]
    }
  }
  return 0
}
function t1() -> I64 {
  return f(256)
}",
    ),
    (
        31,
        "`int_sub_checked` gives the sum",
        "function f(a: I64, b: I64) -> I64 {
  if a >= 0 && a <= 10 && b >= 0 && b <= 10 {
    match int_sub_checked(a, b) {
      Some(v) => {
        if v < 0 {
          return [1][5]
        }
      }
      None => {
        return 0
      }
    }
  }
  return 0
}
function t1() -> I64 {
  return f(0, 5)
}",
    ),
    (
        32,
        "`int_min` and `int_max` are swapped",
        "function f(n: I64) -> I64 {
  const k = int_min(n, 0)
  if k < 0 {
    return [1][5]
  }
  return 0
}
function t1() -> I64 {
  return f(-3)
}",
    ),
    (
        33,
        "`int_abs` gives its argument",
        "function f(n: I64) -> I64 {
  if n >= -5 && n <= -1 {
    const k = int_abs(n)
    if k > 0 {
      return [1][5]
    }
  }
  return 0
}
function t1() -> I64 {
  return f(-2)
}",
    ),
    (
        37,
        "`a + b` on texts has the length of `a`",
        "function f(t: Text) -> I64 {
  const s = \"ab\" + t
  if text_length(s) > 2 {
    return [1][5]
  }
  return 0
}
function t1() -> I64 {
  return f(\"x\")
}",
    ),
    (
        38,
        "the smallest quotient is by the smallest divisor",
        "function f(a: I64, b: I64) -> I64 {
  if a >= 10 && a <= 20 && b >= 2 && b <= 5 {
    const q = a / b
    if q < 5 {
      return [1][5]
    }
  }
  return 0
}
function t1() -> I64 {
  return f(10, 5)
}",
    ),
    (
        39,
        "a remainder is at most the divisor less 2",
        "function f(a: I64, b: I64) -> I64 {
  if a >= 0 && b >= 1 && b <= 5 {
    const r = a % b
    if r > 3 {
      return [1][5]
    }
  }
  return 0
}
function t1() -> I64 {
  return f(4, 5)
}",
    ),
    (
        40,
        "`<<` never loses a bit",
        "function f(a: I64) -> I64 {
  if a >= 0 {
    const r = a << 1
    if r < 0 {
      return [1][5]
    }
  }
  return 0
}
function t1() -> I64 {
  return f(4611686018427387904)
}",
    ),
    (
        41,
        "`x & m` is below `m`",
        "function f(a: I64) -> I64 {
  const r = a & 255
  if r > 254 {
    return [1][5]
  }
  return 0
}
function t1() -> I64 {
  return f(255)
}",
    ),
    (
        45,
        "the parameters of a function value are 0",
        "function t1() -> I64 {
  const xs = [7]
  const g = fn(i: I64) -> I64 {
    return xs[i]
  }
  return g(3)
}",
    ),
    (
        46,
        "a `for` loop runs at least once",
        "function f(xs: List<I64>) -> I64 {
  var j = 5
  for x in xs {
    j = 0 * x
  }
  return [1][j]
}
function t1() -> I64 {
  return f([])
}",
    ),
    (
        47,
        "after a `while`, its condition is true",
        "function t1() -> I64 {
  var i = 0
  while i < 3 {
    i = i + 1
  }
  if i < 3 {
    return 0
  }
  return [1][i]
}",
    ),
    (
        50,
        "after an `if` value, only the first branch's facts are kept",
        "function f(c: I64) -> I64 {
  const j = if c > 0 { 0 } else { 5 }
  if c <= 0 {
    return [1][j]
  }
  return j
}
function t1() -> I64 {
  return f(0)
}",
    ),
    (
        51,
        "the largest `U8` is 254",
        "function f(x: U8) -> I64 {
  if x > 254 {
    return [1][5]
  }
  return 0
}
function t1() -> I64 {
  return f(255)
}",
    ),
    (
        52,
        "the largest `I32` is one less",
        "function f(x: I32) -> I64 {
  if x > 2147483646 {
    return [1][5]
  }
  return 0
}
function t1() -> I64 {
  return f(2147483647)
}",
    ),
    (
        53,
        "the largest `U32` is one less",
        "function f(x: U32) -> I64 {
  if x > 4294967294 {
    return [1][5]
  }
  return 0
}
function t1() -> I64 {
  return f(4294967295)
}",
    ),
    (
        54,
        "the largest `U64` is one less",
        "function f(x: U64) -> I64 {
  if x > 18446744073709551614 {
    return [1][5]
  }
  return 0
}
function t1() -> I64 {
  return f(18446744073709551615)
}",
    ),
    (
        55,
        "the largest `I64` is one less",
        "function f(x: I64) -> I64 {
  if x > 9223372036854775806 {
    return [1][5]
  }
  return 0
}
function t1() -> I64 {
  return f(9223372036854775807)
}",
    ),
    (
        56,
        "the smallest `I32` is one more",
        "function f(x: I32) -> I64 {
  if x < -2147483647 {
    return [1][5]
  }
  return 0
}
function t1() -> I64 {
  return f(-2147483648)
}",
    ),
    (
        57,
        "the smallest `I64` is one more",
        "function f(x: I64) -> I64 {
  if x < -9223372036854775807 {
    return [1][5]
  }
  return 0
}
function t1() -> I64 {
  return f(-9223372036854775808)
}",
    ),
    (
        58,
        "a loop whose head does not settle keeps the state before the loop",
        "function t1() -> I64 {
  var a = 0
  var b = 0
  var c = 0
  var d = 0
  var e = 0
  var g = 0
  var h = 0
  var k = 0
  var l = 0
  var m = 0
  var i = 0
  var acc = 0
  while i < 30 {
    acc = [1][a]
    a = b
    b = c
    c = d
    d = e
    e = g
    g = h
    h = k
    k = l
    l = m
    m = 1
    i = i + 1
  }
  return acc
}",
    ),
    (
        59,
        "a product's range is between the products of the two low and the two high ends",
        "function f(a: I64, b: I64) -> I64 {
  if a >= -3 && a <= 2 && b >= -3 && b <= 2 {
    const p = a * b
    if p < 4 {
      return [1][5]
    }
  }
  return 0
}
function t1() -> I64 {
  return f(-3, 2)
}",
    ),
    (
        60,
        "the largest sum is the largest plus the smallest",
        "function f(a: I64, b: I64) -> I64 {
  if a >= 0 && a <= 5 && b >= 0 && b <= 5 {
    const s = a + b
    if s > 5 {
      return [1][5]
    }
  }
  return 0
}
function t1() -> I64 {
  return f(5, 5)
}",
    ),
    (
        61,
        "the smallest difference is the smallest less the smallest",
        "function f(a: I64, b: I64) -> I64 {
  if a >= 0 && a <= 5 && b >= 0 && b <= 5 {
    const d = a - b
    if d < 0 {
      return [1][5]
    }
  }
  return 0
}
function t1() -> I64 {
  return f(0, 5)
}",
    ),
    (
        62,
        "`a - b` is bounded by what is known of `b - a`",
        "function f(a: I64, b: I64) -> I64 {
  if a >= 0 && a <= 100 && b >= 0 && b <= 100 && a <= b + 3 {
    const d = b - a
    if d > 3 {
      return [1][5]
    }
  }
  return 0
}
function t1() -> I64 {
  return f(0, 10)
}",
    ),
    (
        63,
        "`-x` has the range of `x`",
        "function f(a: I64) -> I64 {
  if a >= 1 && a <= 5 {
    const m = -a
    if m < 0 {
      return [1][5]
    }
  }
  return 0
}
function t1() -> I64 {
  return f(1)
}",
    ),
    (
        64,
        "`a | b` is below half the power of two above both",
        "function f(a: I64, b: I64) -> I64 {
  if a >= 0 && a <= 5 && b >= 0 && b <= 5 {
    const r = a | b
    if r > 3 {
      return [1][5]
    }
  }
  return 0
}
function t1() -> I64 {
  return f(4, 1)
}",
    ),
    (
        65,
        "the largest `a >> n` is by the largest count",
        "function f(a: I64, n: I64) -> I64 {
  if a >= 0 && a <= 100 && n >= 0 && n <= 3 {
    const r = a >> n
    if r > 12 {
      return [1][5]
    }
  }
  return 0
}
function t1() -> I64 {
  return f(100, 0)
}",
    ),
    (
        66,
        "a text's length is its bytes",
        "function t1() -> I64 {
  const s = \"\u{e9}\"
  if text_length(s) < 2 {
    return [1][5]
  }
  return 0
}",
    ),
    (
        67,
        "a list written out is one longer",
        "function t1() -> I64 {
  return [1, 2][2]
}",
    ),
    (
        68,
        "`Some(x)` is never `Some`",
        "function f(n: I64) -> I64 {
  match Some(n) {
    Some(v) => {
      return [1][5] + v
    }
    None => {
      return 0
    }
  }
}
function t1() -> I64 {
  return f(1)
}",
    ),
    (
        69,
        "`?` always returns",
        "function f(o: Option<I64>) -> Option<I64> {
  const v = o?
  return Some([1][5] + v)
}
function t1() -> I64 {
  return match f(Some(1)) {
    Some(v) => v
    None => 0
  }
}",
    ),
    (
        70,
        "an upper bound from an `ensures` is read as a lower bound",
        "function pick(n: I64, xs: List<I64>) -> I64
ensures result >= 0
ensures result <= list_length<I64>(xs)
{
  return int_min(int_max(n, 0), list_length<I64>(xs))
}
function f(n: I64, xs: List<I64>) -> I64 {
  const k = pick(n, xs)
  if k < list_length<I64>(xs) {
    return [1][5]
  }
  return 0
}
function t1() -> I64 {
  return f(0, [1, 2])
}",
    ),
    (
        71,
        "a negative number pattern is read without its sign",
        "function f(n: I64) -> I64 {
  if n < 0 {
    match n {
      -1 => {
        return [1][5]
      }
      _ => {
        return 0
      }
    }
  }
  return 0
}
function t1() -> I64 {
  return f(-1)
}",
    ),
    (
        72,
        "the elements of a list written out are like its first",
        "function t1() -> I64 {
  const xs = [0, 7]
  const j = xs[1]
  return [1][j]
}",
    ),
    (
        73,
        "`list_push` adds no new element range",
        "function t1() -> I64 {
  var l = [0]
  l = list_push<I64>(l, 9)
  const j = l[1]
  return [1][j]
}",
    ),
    (
        74,
        "`list_concat` has the elements of its first list",
        "function t1() -> I64 {
  const l = list_concat<I64>([0], [9])
  const j = l[1]
  return [1][j]
}",
    ),
    (
        75,
        "`x != 0` is kept after `x` is assigned",
        "function f(a: I64, b: I64) -> I64 {
  var d = b
  if d != 0 {
    d = d - d
    return a / d
  }
  return 0
}
function t1() -> I64 {
  return f(1, 1)
}",
    ),
    (
        76,
        "the smaller of two numbers is at least what either is",
        "function f(i: I64, n: I64) -> I64 {
  const k = int_min(i, n)
  if k < n {
    return [1][5]
  }
  return 0
}
function t1() -> I64 {
  return f(0, 5)
}",
    ),
    (
        77,
        "the value of an `if` is below what either branch is below",
        "function f(xs: List<I64>, i: I64, c: I64) -> I64 {
  const n = list_length<I64>(xs)
  if i >= 0 && i < n {
    const j = if c > 0 { i } else { n }
    return xs[j]
  }
  return 0
}
function t1() -> I64 {
  return f([7], 0, 0)
}",
    ),
    (
        78,
        "a value that leaves a scope is one below what it was below",
        "function f(n: I64) -> I64 {
  const j = match Some(n) {
    Some(v) => v
    None => {
      return 0
    }
  }
  if j >= n {
    return [1][5]
  }
  return 0
}
function t1() -> I64 {
  return f(3)
}",
    ),
    (
        81,
        "a function that stops on some arguments is passed as a value without a site",
        "function third(i: I64) -> I64
requires i >= 0
requires i < 3
{
  return [1, 2, 3][i]
}
function t1() -> I64 {
  return list_length<I64>(list_map<I64, I64>([0, 7], third))
}",
    ),
    (
        82,
        "an or-pattern keeps only its first alternative",
        "function f(x: I64) -> I64 {
  match x {
    1 | 2 => {
      if x == 2 {
        return [1][5]
      }
      return 0
    }
    _ => {
      return 0
    }
  }
}
function t1() -> I64 {
  return f(2)
}",
    ),
    (
        83,
        "assigning a record local keeps the old field bounds",
        "type Box = record {
  n: I64
}
function f(x: I64) -> I64 {
  var b = Box { n: 1 }
  b = Box { n: x }
  return 10 / b.n
}
function t1() -> I64 {
  return f(0)
}",
    ),
    (
        87,
        "a return matches the equation even with a different operator",
        "function f(a: I64, b: I64) -> I64
ensures result == a + b
{ return a - b }
function t1() -> I64 { return f(9, 4) }",
    ),
    (
        88,
        "the first pass of a loop reads a bound on a value the loop assigns",
        "function same(x: I64) -> I64 {
  return x
}
function f(s: I64) -> I64 {
  var last = int_max(5, same(s)) / 1
  var out = 1
  for k in list_range(0, 3) {
    out = 10 / last
    var j = same(s) / 1
    const o = Some(j)
    while true {
      match o {
        Some(v) => {
          if v >= 5 && j < 1 {
            break
          }
        }
        None => {}
      }
      j = same(0) / 1
    }
    last = j
  }
  return out
}
function t1() -> I64 {
  return f(7)
}",
    ),
];

fn program(src: &str) -> Program {
    Program::new(&format!("module t\n{src}\n"))
}

#[test]
fn every_wrong_rule_proves_a_site_that_its_program_stops_at() {
    let mut missed = Vec::new();
    for &(n, what, src) in MUTANTS {
        let right = program(src).wrong();
        assert_eq!(
            right, None,
            "mutation {n} ({what}): the engine is wrong unchanged"
        );
        let wrong = with_mutant(n, || program(src).wrong());
        match wrong {
            Some(w) if w.starts_with("stopped at a proved site") => {}
            other => missed.push(format!("{n} ({what}): {other:?}")),
        }
    }
    assert!(missed.is_empty(), "mutations not caught: {missed:#?}");
}

#[test]
fn the_numbers_of_the_mutations_are_all_different() {
    let mut seen = std::collections::BTreeSet::new();
    for &(n, what, _) in MUTANTS {
        assert!(seen.insert(n), "mutation {n} ({what}) is listed twice");
    }
}

/// Which mutations the short fuzz finds by itself. It must find most of them: a fuzz
/// that passes on a wrong engine shows nothing.
#[test]
fn the_fuzz_finds_most_of_the_wrong_rules() {
    let mut found = Vec::new();
    let mut not_found = Vec::new();
    for &(n, what, _) in MUTANTS {
        match with_mutant(n, || fuzz::fuzz(1, 150, 8)) {
            Err(_) => found.push(n),
            Ok(_) => not_found.push(format!("{n} ({what})")),
        }
    }
    println!(
        "the fuzz found {} of {} mutations; not found: {not_found:#?}",
        found.len(),
        MUTANTS.len()
    );
    assert!(found.len() * 2 > MUTANTS.len(), "the fuzz found {found:?}");
}

/// The list for the report: `cargo test --release --lib stops::tests::mutations::print
/// -- --ignored --nocapture`.
#[test]
#[ignore = "prints the list of mutations"]
fn print_the_mutations() {
    for &(n, what, _) in MUTANTS {
        println!("{n}: {what}");
    }
}

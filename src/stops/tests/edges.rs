//! The edges by hand: each test names the verdicts it expects and runs the code in the
//! interpreter on the inputs at the edge.

use super::*;
use crate::items::{Bytes, Items};

fn program(src: &str) -> Program {
    Program::new(&format!("module t\n{src}\n"))
}

fn ints(xs: &[i64]) -> Value {
    Value::List(Items::from_ints(xs))
}

/// Runs `name` on each of `inputs` and fails for a stop the engine has wrong. Returns
/// how many runs stopped.
fn run_all(p: &Program, name: &str, inputs: Vec<Vec<Value>>) -> usize {
    let id = p.id(name);
    let mut stops = 0;
    for args in inputs {
        let shown = format!("{args:?}");
        if let Err(trap) = p.run(id, args, 100_000) {
            stops += 1;
            let judged = p.judge(&trap);
            assert!(judged == Judged::Fine, "{name}{shown}: {judged:?}");
        }
    }
    stops
}

fn verdicts(p: &Program, name: &str) -> Vec<String> {
    p.sites_of(name)
        .iter()
        .map(|s| format!("{} {} {}", s.kind.name(), s.what, s.verdict.name()))
        .collect()
}

/// The edge values of an integer type, as the interpreter holds them, and each as
/// source.
fn edge_values(ty: &str) -> Vec<(i64, String)> {
    let plain = |xs: &[i64]| xs.iter().map(|&x| (x, x.to_string())).collect::<Vec<_>>();
    match ty {
        "I64" => plain(&[
            i64::MIN,
            i64::MIN + 1,
            -2,
            -1,
            0,
            1,
            2,
            63,
            64,
            i64::MAX - 1,
            i64::MAX,
        ]),
        "I32" => plain(&[
            i32::MIN as i64,
            i32::MIN as i64 + 1,
            -2,
            -1,
            0,
            1,
            2,
            31,
            32,
            i32::MAX as i64 - 1,
            i32::MAX as i64,
        ]),
        "U8" => plain(&[0, 1, 2, 7, 8, 127, 128, 254, 255]),
        "U32" => plain(&[0, 1, 2, 31, 32, u32::MAX as i64 - 1, u32::MAX as i64]),
        _ => [
            0u64,
            1,
            2,
            63,
            64,
            i64::MAX as u64,
            1 << 63,
            u64::MAX - 1,
            u64::MAX,
        ]
        .iter()
        .map(|&x| (x as i64, x.to_string()))
        .collect(),
    }
}

#[test]
fn every_operator_of_every_integer_type_is_right_at_the_ends_of_its_range() {
    let mut runs = 0;
    let mut stops = 0;
    for ty in ["I64", "I32", "U8", "U32", "U64"] {
        let signed = ty.starts_with('I');
        let values = edge_values(ty);
        let mut src = String::new();
        let mut names = Vec::new();
        for (name, op) in [
            ("add", "+"),
            ("sub", "-"),
            ("mul", "*"),
            ("div", "/"),
            ("rem", "%"),
            ("and", "&"),
            ("or", "|"),
            ("xor", "^"),
        ] {
            // Plain, and behind each guard an agent would write.
            src.push_str(&format!(
                "function {name}(a: {ty}, b: {ty}) -> {ty} {{\n  return a {op} b\n}}\n"
            ));
            src.push_str(&format!(
                "function {name}_g(a: {ty}, b: {ty}) -> {ty} {{\n  if b != 0 {{\n    return a {op} b\n  }}\n  return a\n}}\n"
            ));
            src.push_str(&format!(
                "function {name}_h(a: {ty}, b: {ty}) -> {ty} {{\n  if a >= 1 && a <= 9 && b >= 1 && b <= 9 {{\n    return a {op} b\n  }}\n  return a\n}}\n"
            ));
            names.extend([name.to_string(), format!("{name}_g"), format!("{name}_h")]);
            // Each edge value written into the code, on either side.
            for (i, (_, text)) in values.iter().enumerate() {
                src.push_str(&format!(
                    "function {name}_l{i}(a: {ty}, b: {ty}) -> {ty} {{\n  const k: {ty} = {text}\n  if b == b {{\n    return k {op} a\n  }}\n  return a\n}}\n"
                ));
                src.push_str(&format!(
                    "function {name}_r{i}(a: {ty}, b: {ty}) -> {ty} {{\n  const k: {ty} = {text}\n  if b == b {{\n    return a {op} k\n  }}\n  return a\n}}\n"
                ));
                names.extend([format!("{name}_l{i}"), format!("{name}_r{i}")]);
            }
        }
        for (name, op) in [("shl", "<<"), ("shr", ">>")] {
            src.push_str(&format!(
                "function {name}(a: {ty}, n: I64) -> {ty} {{\n  return a {op} n\n}}\n"
            ));
            src.push_str(&format!(
                "function {name}_g(a: {ty}, n: I64) -> {ty} {{\n  if n >= 0 && n < 64 {{\n    return a {op} n\n  }}\n  return a\n}}\n"
            ));
            src.push_str(&format!(
                "function {name}_h(a: {ty}, n: I64) -> {ty} {{\n  if n >= 0 && n <= 8 {{\n    return (a {op} n) {op} 7\n  }}\n  return a\n}}\n"
            ));
        }
        src.push_str(&format!(
            "function not(a: {ty}, b: {ty}) -> {ty} {{\n  if b == b {{\n    return ~a\n  }}\n  return a\n}}\n"
        ));
        names.push("not".to_string());
        if signed {
            src.push_str(&format!(
                "function neg(a: {ty}, b: {ty}) -> {ty} {{\n  if b == b {{\n    return -a\n  }}\n  return a\n}}\n"
            ));
            src.push_str(&format!(
                "function neg_g(a: {ty}, b: {ty}) -> {ty} {{\n  if a > b {{\n    return -a\n  }}\n  return a\n}}\n"
            ));
            names.extend(["neg".to_string(), "neg_g".to_string()]);
        }
        let p = program(&src);
        for name in &names {
            let mut inputs = Vec::new();
            for (a, _) in &values {
                for (b, _) in &values {
                    inputs.push(vec![Value::Int(*a), Value::Int(*b)]);
                }
            }
            runs += inputs.len();
            stops += run_all(&p, name, inputs);
        }
        for name in ["shl", "shl_g", "shl_h", "shr", "shr_g", "shr_h"] {
            let mut inputs = Vec::new();
            for (a, _) in &values {
                for n in [i64::MIN, -1, 0, 1, 7, 8, 31, 32, 33, 63, 64, 65, i64::MAX] {
                    inputs.push(vec![Value::Int(*a), Value::Int(n)]);
                }
            }
            runs += inputs.len();
            stops += run_all(&p, name, inputs);
        }
        // The guards prove what they should.
        assert_eq!(
            verdicts(&p, "div_g")
                .iter()
                .filter(|v| v.starts_with("zero_division"))
                .collect::<Vec<_>>(),
            ["zero_division / proved"],
            "{ty}"
        );
        assert!(
            verdicts(&p, "add_h").iter().all(|v| v.ends_with("proved")),
            "{ty}: {:?}",
            verdicts(&p, "add_h")
        );
        assert!(
            verdicts(&p, "shl_g")
                .iter()
                .all(|v| v.ends_with(if ty.ends_with("64") { "proved" } else { "open" })),
            "{ty}: {:?}",
            verdicts(&p, "shl_g")
        );
    }
    assert!(
        stops > 1000 && runs > 10 * stops / 9,
        "{runs} runs, {stops} stops"
    );
}

#[test]
fn the_smallest_number_by_minus_one_is_an_overflow_of_division_and_remainder() {
    let p = program(
        "function d(a: I64, b: I64) -> I64 {
  if b != 0 {
    return a / b
  }
  return 0
}
function r(a: I32, b: I32) -> I32 {
  if b != 0 {
    return a % b
  }
  return 0
}
function safe(a: I64, b: I64) -> I64 {
  if b != 0 && b != -1 {
    return a / b + a % b
  }
  return 0
}
function also(a: I64, b: I64) -> I64 {
  if b < 0 && a > -9223372036854775808 {
    return a / b
  }
  return 0
}
function fails() -> I64 {
  const a = -9223372036854775807 - 1
  return a / -1
}",
    );
    assert_eq!(
        verdicts(&p, "d"),
        ["overflow / open", "zero_division / proved"]
    );
    assert_eq!(
        verdicts(&p, "r"),
        ["overflow % open", "zero_division % proved"]
    );
    assert!(
        verdicts(&p, "safe")
            .iter()
            .filter(|v| v.contains(" / ") || v.contains(" % "))
            .all(|v| v.ends_with("proved")),
        "{:?}",
        verdicts(&p, "safe")
    );
    assert!(verdicts(&p, "also").iter().all(|v| v.ends_with("proved")));
    assert!(verdicts(&p, "fails").contains(&"overflow / fails".to_string()));
    let edge = |min: i64| {
        vec![
            vec![Value::Int(min), Value::Int(-1)],
            vec![Value::Int(min), Value::Int(1)],
            vec![Value::Int(min + 1), Value::Int(-1)],
            vec![Value::Int(-1), Value::Int(min)],
        ]
    };
    assert_eq!(run_all(&p, "d", edge(i64::MIN)), 1);
    assert_eq!(run_all(&p, "r", edge(i32::MIN as i64)), 1);
    assert_eq!(run_all(&p, "safe", edge(i64::MIN)), 0);
    assert_eq!(run_all(&p, "also", edge(i64::MIN)), 0);
    assert_eq!(run_all(&p, "fails", vec![vec![]]), 1);
}

#[test]
fn an_empty_list_has_no_element_and_a_range_that_runs_backwards_is_empty() {
    let p = program(
        "function first(xs: List<I64>) -> I64 {
  return xs[0]
}
function guarded(xs: List<I64>) -> I64 {
  if list_length<I64>(xs) > 0 {
    return xs[0] + xs[list_length<I64>(xs) - 1]
  }
  return 0
}
function last(xs: List<I64>) -> I64 {
  return xs[list_length<I64>(xs) - 1]
}
function none() -> I64 {
  const xs: List<I64> = []
  return xs[0]
}
function back(a: I64, b: I64) -> I64 {
  const r = list_range(a, b)
  if b < a {
    return list_length<I64>(r)
  }
  if b > a {
    return r[0] + r[b - a - 1]
  }
  return 0
}
function from_zero(b: I64) -> I64 {
  const r = list_range(0, b)
  if b > 0 {
    return r[0] + r[b - 1]
  }
  return list_length<I64>(r)
}
function wrong(a: I64, b: I64) -> I64 {
  const r = list_range(a, b)
  return r[b - a - 1]
}
function each(a: I64, b: I64, xs: List<I64>) -> I64 {
  var n = 0
  for i in list_range(a, b) {
    if a >= 0 && b <= list_length<I64>(xs) {
      n = xs[i]
    }
  }
  return n
}",
    );
    assert_eq!(verdicts(&p, "first"), ["index [] open"]);
    assert_eq!(
        verdicts(&p, "guarded"),
        [
            "index [] proved",
            "overflow + open",
            "index [] proved",
            "overflow - proved"
        ]
    );
    assert_eq!(verdicts(&p, "last"), ["index [] open", "overflow - proved"]);
    assert_eq!(verdicts(&p, "none"), ["index [] fails"]);
    // The length of `list_range(a, b)` is `b - a`, which is not a difference of two
    // terms when both are names: these two reads stay open. With a number for `a`
    // they are proved.
    assert_eq!(
        verdicts(&p, "back")
            .iter()
            .filter(|v| v.starts_with("index"))
            .collect::<Vec<_>>(),
        ["index [] open", "index [] open"]
    );
    assert_eq!(
        verdicts(&p, "from_zero")
            .iter()
            .filter(|v| v.starts_with("index"))
            .collect::<Vec<_>>(),
        ["index [] proved", "index [] proved"]
    );
    assert!(verdicts(&p, "wrong").contains(&"index [] open".to_string()));
    assert!(verdicts(&p, "each").contains(&"index [] proved".to_string()));
    let lists = || vec![vec![ints(&[])], vec![ints(&[4])], vec![ints(&[4, 5, 6])]];
    assert_eq!(run_all(&p, "first", lists()), 1);
    assert_eq!(run_all(&p, "guarded", lists()), 0);
    assert_eq!(run_all(&p, "last", lists()), 1);
    assert_eq!(run_all(&p, "none", vec![vec![]]), 1);
    let mut pairs = Vec::new();
    for a in [i64::MIN, -3, 0, 2, 5, i64::MAX] {
        for b in [i64::MIN, -3, 0, 2, 5, i64::MAX] {
            // No range of more than a few elements: a long one only uses memory.
            if b.saturating_sub(a) <= 10 {
                pairs.push((a, b));
            }
        }
    }
    let two = |pairs: &[(i64, i64)]| -> Vec<Vec<Value>> {
        pairs
            .iter()
            .map(|&(a, b)| vec![Value::Int(a), Value::Int(b)])
            .collect()
    };
    assert_eq!(run_all(&p, "back", two(&pairs)), 0);
    let ends = [i64::MIN, -3, 0, 1, 2, 9]
        .iter()
        .map(|&b| vec![Value::Int(b)])
        .collect();
    assert_eq!(run_all(&p, "from_zero", ends), 0);
    assert!(run_all(&p, "wrong", two(&pairs)) > 0);
    let three: Vec<Vec<Value>> = pairs
        .iter()
        .map(|&(a, b)| vec![Value::Int(a), Value::Int(b), ints(&[1, 2, 3])])
        .collect();
    assert_eq!(run_all(&p, "each", three), 0);
}

#[test]
fn a_length_may_be_near_the_largest_i64_and_a_length_plus_a_small_number_fits() {
    // No test can make such a list. What the engine may assume is `MAX_LEN`, whose
    // comment gives the reason: a length plus 8 fits, a length plus 9 may not, and
    // twice a length may not.
    let p = program(
        "function a(xs: List<I64>) -> I64 {
  return list_length<I64>(xs) + 8
}
function b(xs: List<I64>) -> I64 {
  return list_length<I64>(xs) + 9
}
function c(xs: List<I64>, b: Bytes) -> I64 {
  return list_length<I64>(xs) + bytes_length(b)
}
function d(xs: List<I64>, i: I64) -> I64 {
  if i < list_length<I64>(xs) {
    return i + 9
  }
  return 0
}
function e(t: Text) -> I64 {
  return 0 - text_length(t) - 1
}",
    );
    assert_eq!(verdicts(&p, "a"), ["overflow + proved"]);
    assert_eq!(verdicts(&p, "b"), ["overflow + open"]);
    assert_eq!(verdicts(&p, "c"), ["overflow + open"]);
    assert_eq!(verdicts(&p, "d"), ["overflow + proved"]);
    assert_eq!(
        verdicts(&p, "e"),
        ["overflow - proved", "overflow - proved"]
    );
    assert_eq!(engine_max_len(), i64::MAX as i128 - 8);
}

fn engine_max_len() -> i128 {
    crate::stops::engine::MAX_LEN
}

#[test]
fn a_loop_whose_counter_overflows_has_an_open_site() {
    let p = program(
        "function up(n: I64) -> I64 {
  var i = 9223372036854775800
  var steps = 0
  while steps < n {
    i = i + 1
    steps = steps + 1
  }
  return i
}
function bounded(n: I64) -> I64 {
  var i = 0
  while i < n {
    i = i + 1
  }
  return i
}
function by_two(xs: List<I64>) -> I64 {
  var i = 0
  var total = 0
  while i < list_length<I64>(xs) {
    total = xs[i]
    i = i + 2
  }
  return total
}
function down(n: I64) -> I64 {
  var i = n
  while i > 0 {
    i = i - 1
  }
  return i
}
function never_ends_well() -> I64 {
  var i: I32 = 2147483000
  while true {
    i = i + 1
  }
  return 0
}",
    );
    assert_eq!(verdicts(&p, "up"), ["overflow + open", "overflow + proved"]);
    assert_eq!(verdicts(&p, "bounded"), ["overflow + proved"]);
    assert_eq!(
        verdicts(&p, "by_two"),
        ["index [] proved", "overflow + proved"]
    );
    assert_eq!(verdicts(&p, "down"), ["overflow - proved"]);
    assert_eq!(verdicts(&p, "never_ends_well"), ["overflow + open"]);
    let ns = || {
        vec![
            vec![Value::Int(-1)],
            vec![Value::Int(0)],
            vec![Value::Int(7)],
            vec![Value::Int(8)],
            vec![Value::Int(500)],
        ]
    };
    assert_eq!(run_all(&p, "up", ns()), 2);
    assert_eq!(run_all(&p, "bounded", ns()), 0);
    assert_eq!(run_all(&p, "down", ns()), 0);
    assert_eq!(
        run_all(
            &p,
            "by_two",
            vec![
                vec![ints(&[])],
                vec![ints(&[1])],
                vec![ints(&[1, 2])],
                vec![ints(&[1, 2, 3])]
            ]
        ),
        0
    );
    assert_eq!(run_all(&p, "never_ends_well", vec![vec![]]), 1);
}

#[test]
fn a_name_cannot_be_shadowed_and_a_name_used_again_after_its_block_is_a_new_one() {
    // Rift has no shadowing (`NAM006`), so the engine never sees one name for two
    // live values. The two branches of an `if` may each declare the same name, and a
    // name may be declared again after its block ends.
    let ws = Workspace::build(
        vec![(
            "t.rift".to_string(),
            "module t\nfunction f(i: I64) -> I64 {\n  const j = 1\n  if i > 0 {\n    const j = 2\n    return j\n  }\n  return j\n}\n"
                .to_string(),
        )],
        1,
    )
    .0;
    assert!(ws.errors().iter().any(|d| d.code == "NAM006"));
    let p = program(
        "function f(xs: List<I64>, c: I64) -> I64 {
  if list_length<I64>(xs) != 2 {
    return 0
  }
  var total = 0
  if c > 0 {
    const j = 1
    total = xs[j]
  } else {
    const j = 2
    total = xs[j]
  }
  if c > 5 {
    const k = 0
    total = total + xs[k]
  }
  if c < 5 {
    const k = c
    total = xs[k]
  }
  for j in list_range(0, 2) {
    total = xs[j]
  }
  for j in list_range(0, 3) {
    total = xs[j]
  }
  return total
}",
    );
    let v = verdicts(&p, "f");
    let index: Vec<&String> = v.iter().filter(|v| v.starts_with("index")).collect();
    assert_eq!(
        index,
        [
            "index [] proved",
            "index [] fails",
            "index [] proved",
            "index [] open",
            "index [] proved",
            "index [] open"
        ]
    );
    let inputs = [-3, 0, 1, 4, 5, 6]
        .iter()
        .map(|&c| vec![ints(&[7, 8]), Value::Int(c)])
        .collect();
    assert_eq!(run_all(&p, "f", inputs), 6);
}

#[test]
fn a_name_assigned_in_one_branch_has_the_facts_of_both_after_it() {
    let p = program(
        "function f(xs: List<I64>, c: I64) -> I64 {
  if list_length<I64>(xs) != 3 {
    return 0
  }
  var i = 0
  if c > 0 {
    i = 2
  }
  const a = xs[i]
  if c > 1 {
    i = 3
  }
  const b = xs[i]
  var j = 1
  if c > 2 {
    j = j + 1
  } else if c < -2 {
    j = j - 1
  }
  return a + b + xs[j]
}
function g(c: I64, d: I64) -> I64 {
  var z = 0
  if c > 0 {
    z = d
  }
  if z != 0 {
    return 10 / z
  }
  return 10 / (z + 1)
}",
    );
    let v = verdicts(&p, "f");
    let index: Vec<&String> = v.iter().filter(|v| v.starts_with("index")).collect();
    assert_eq!(
        index,
        ["index [] proved", "index [] open", "index [] proved"]
    );
    let inputs: Vec<Vec<Value>> = (-4..5)
        .map(|c| vec![ints(&[7, 8, 9]), Value::Int(c)])
        .collect();
    assert_eq!(run_all(&p, "f", inputs), 3);
    assert_eq!(
        verdicts(&p, "g")
            .iter()
            .filter(|v| v.starts_with("zero"))
            .collect::<Vec<_>>(),
        ["zero_division / proved", "zero_division / proved"]
    );
    let mut inputs = Vec::new();
    for c in [-1, 0, 1] {
        for d in [i64::MIN, -1, 0, 1, i64::MAX] {
            inputs.push(vec![Value::Int(c), Value::Int(d)]);
        }
    }
    assert_eq!(run_all(&p, "g", inputs), 0);
}

#[test]
fn break_continue_and_an_early_return_carry_their_facts_to_where_they_go() {
    let p = program(
        "function find(xs: List<I64>, want: I64) -> I64 {
  var at = -1
  var i = 0
  while i < list_length<I64>(xs) {
    if xs[i] == want {
      at = i
      break
    }
    i = i + 1
  }
  if at >= 0 {
    return xs[at]
  }
  return xs[i]
}
function skip(xs: List<I64>) -> I64 {
  var total = 0
  var i = 0
  var last = 0
  while i < list_length<I64>(xs) {
    i = i + 1
    if xs[i - 1] < 0 {
      last = i
      continue
    }
    total = xs[i - 1]
    last = i - 1
  }
  if list_length<I64>(xs) > 0 {
    return total + xs[last]
  }
  return total
}
function early(xs: List<I64>, i: I64) -> I64 {
  if i < 0 {
    return -1
  }
  if i >= list_length<I64>(xs) {
    return -2
  }
  return xs[i]
}
function late(xs: List<I64>, i: I64) -> I64 {
  if i < 0 {
    return -1
  }
  if i > list_length<I64>(xs) {
    return -2
  }
  return xs[i]
}
function nested(xs: List<I64>) -> I64 {
  var total = 0
  for i in list_range(0, list_length<I64>(xs)) {
    var j = i
    while true {
      if j >= list_length<I64>(xs) {
        break
      }
      total = xs[j]
      j = j + 1
    }
    total = xs[i] + xs[j - 1]
  }
  return total
}",
    );
    let index = |name: &str| -> Vec<String> {
        verdicts(&p, name)
            .into_iter()
            .filter(|v| v.starts_with("index"))
            .collect()
    };
    assert_eq!(
        index("find"),
        ["index [] proved", "index [] proved", "index [] open"]
    );
    assert_eq!(
        index("skip"),
        ["index [] proved", "index [] proved", "index [] open"]
    );
    assert_eq!(index("early"), ["index [] proved"]);
    assert_eq!(index("late"), ["index [] open"]);
    assert_eq!(
        index("nested"),
        ["index [] proved", "index [] proved", "index [] proved"]
    );
    let lists = [vec![], vec![5], vec![-1], vec![1, -2, 3], vec![3, 2, -1]];
    let mut with_want = Vec::new();
    let mut with_index = Vec::new();
    let mut alone = Vec::new();
    for l in &lists {
        alone.push(vec![ints(l)]);
        for w in [-2, -1, 0, 1, 2, 3, 5] {
            with_want.push(vec![ints(l), Value::Int(w)]);
            with_index.push(vec![ints(l), Value::Int(w)]);
        }
    }
    assert!(run_all(&p, "find", with_want) > 0);
    assert!(run_all(&p, "skip", alone.clone()) > 0);
    assert_eq!(run_all(&p, "early", with_index.clone()), 0);
    assert!(run_all(&p, "late", with_index) > 0);
    assert_eq!(run_all(&p, "nested", alone), 0);
}

#[test]
fn a_while_whose_condition_has_an_effect_or_a_site_is_read_on_every_pass() {
    let p = program(
        "function lines() -> I64
effects { io }
{
  var n = 0
  while read_line() != None {
    n = n + 1
  }
  return n
}
function walk(xs: List<I64>) -> I64 {
  var i = 0
  while xs[i] != 0 {
    i = i + 1
  }
  return i
}
function walk_guarded(xs: List<I64>) -> I64 {
  var i = 0
  while i < list_length<I64>(xs) && xs[i] != 0 {
    i = i + 1
  }
  return i
}
function divide(n: I64) -> I64 {
  var d = n
  var total = 0
  while 100 / d > 1 {
    d = d + 1
    total = total + 1
  }
  return total
}
",
    );
    assert_eq!(verdicts(&p, "lines"), ["overflow + open"]);
    assert_eq!(verdicts(&p, "walk"), ["index [] open", "overflow + proved"]);
    assert_eq!(
        verdicts(&p, "walk_guarded"),
        ["index [] proved", "overflow + proved"]
    );
    assert!(verdicts(&p, "divide").contains(&"zero_division / open".to_string()));
    let lists = || -> Vec<Vec<Value>> {
        [vec![], vec![0], vec![1, 0], vec![1, 2], vec![3, 0, 1]]
            .iter()
            .map(|l| vec![ints(l)])
            .collect()
    };
    assert_eq!(run_all(&p, "walk", lists()), 2);
    assert_eq!(run_all(&p, "walk_guarded", lists()), 0);
    let ns: Vec<Vec<Value>> = [-200, -5, -1, 0, 1, 50, 100, 101]
        .iter()
        .map(|&n| vec![Value::Int(n)])
        .collect();
    assert!(run_all(&p, "divide", ns) > 0);
}

#[test]
fn a_requires_is_a_site_at_the_call_and_an_ensures_a_fact_about_the_result() {
    let p = program(
        "function at(xs: List<I64>, i: I64) -> I64
requires i >= 0
requires i < list_length<I64>(xs)
{
  return xs[i]
}
function clamp(n: I64, xs: List<I64>) -> I64
ensures result >= 0
ensures result <= list_length<I64>(xs)
{
  return int_min(int_max(n, 0), list_length<I64>(xs))
}
function lies(n: I64) -> I64
ensures result > n
{
  return n
}
function good(xs: List<I64>, n: I64) -> I64 {
  const k = clamp(n, xs)
  if k < list_length<I64>(xs) {
    return at(xs, k)
  }
  return 0
}
function bad(xs: List<I64>, n: I64) -> I64 {
  return at(xs, n)
}
function half(xs: List<I64>, n: I64) -> I64 {
  if n >= 0 {
    return at(xs, n)
  }
  return 0
}
function trusts(n: I64) -> I64 {
  const m = lies(n)
  if m > n {
    return 1
  }
  return [1][5]
}
function by_value(xs: List<I64>, n: I64) -> I64 {
  const f = at
  const g = fn(i: I64) -> I64 {
    return i + 1
  }
  if n >= 0 && n < list_length<I64>(xs) {
    return f(xs, n) + g(1)
  }
  return f(xs, n)
}
function unknown(f: fn(I64) -> I64, n: I64) -> I64 {
  return f(n)
}
function rec(n: I64) -> I64
requires n >= 0
ensures result >= 0
{
  if n == 0 {
    return 0
  }
  return rec(n - 1) + 1
}",
    );
    assert_eq!(verdicts(&p, "at"), ["index [] proved"]);
    assert_eq!(
        verdicts(&p, "clamp"),
        ["ensures ensures proved", "ensures ensures proved"]
    );
    assert_eq!(verdicts(&p, "lies"), ["ensures ensures fails"]);
    assert_eq!(
        verdicts(&p, "good"),
        ["requires at proved", "requires at proved"]
    );
    assert_eq!(
        verdicts(&p, "bad"),
        ["requires at open", "requires at open"]
    );
    assert_eq!(
        verdicts(&p, "half"),
        ["requires at proved", "requires at open"]
    );
    assert_eq!(
        verdicts(&p, "by_value"),
        [
            // `at` as a value: whoever holds it may call it with any arguments.
            "requires at open",
            "overflow + open",
            "requires at proved",
            "requires at proved",
            "overflow + open",
            "requires at open",
            "requires at open"
        ]
    );
    assert_eq!(verdicts(&p, "unknown"), ["requires a function value open"]);
    assert_eq!(
        verdicts(&p, "rec"),
        [
            "ensures ensures proved",
            "requires rec proved",
            "overflow + open",
            "overflow - proved"
        ]
    );
    // The condition of an open `requires` is the line with the arguments written in.
    let open: Vec<String> = p
        .sites_of("bad")
        .iter()
        .filter_map(|s| match &s.verdict {
            Verdict::Open(c) => Some(c.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(open, ["n >= 0", "n < list_length<I64>(xs)"]);
    let mut inputs = Vec::new();
    for l in [vec![], vec![1], vec![1, 2, 3]] {
        for n in [i64::MIN, -1, 0, 1, 2, 3, i64::MAX] {
            inputs.push(vec![ints(&l), Value::Int(n)]);
        }
    }
    assert_eq!(run_all(&p, "good", inputs.clone()), 0);
    assert!(run_all(&p, "bad", inputs.clone()) > 0);
    assert!(run_all(&p, "half", inputs.clone()) > 0);
    assert!(run_all(&p, "by_value", inputs) > 0);
    // `trusts` never reaches its read: `lies` stops first, at its `ensures`.
    assert_eq!(run_all(&p, "trusts", vec![vec![Value::Int(1)]]), 1);
    assert_eq!(run_all(&p, "lies", vec![vec![Value::Int(1)]]), 1);
    assert_eq!(
        run_all(
            &p,
            "rec",
            vec![
                vec![Value::Int(-1)],
                vec![Value::Int(0)],
                vec![Value::Int(50)]
            ]
        ),
        // -1 fails the `requires` of `rec` itself, which no site stands for.
        1
    );
}

#[test]
fn a_spawned_call_gives_no_fact_to_the_function_that_spawned_it() {
    let p = program(
        "function need(i: I64) -> I64
requires i > 0
{
  return i
}
function t1() -> I64 {
  const i = 0
  const task = spawn need(i)
  if i > 0 {
    return wait<I64>(task)
  }
  return [1][5]
}
function t2() -> I64 {
  const task = spawn need(0)
  return wait<I64>(task)
}",
    );
    assert_eq!(
        verdicts(&p, "t1"),
        ["requires need fails", "index [] fails"]
    );
    assert_eq!(p.wrong(), None);
    let wrong = with_mutant(79, || {
        let p = program(
            "function need(i: I64) -> I64
requires i > 0
{
  return i
}
function f(i: I64) -> I64 {
  const task = spawn need(i)
  if i > 0 {
    return wait<I64>(task)
  }
  return [1][5]
}
function t1() -> I64 {
  return f(0)
}",
        );
        p.wrong()
    });
    assert!(wrong.is_some_and(|w| w.starts_with("stopped at a proved site")));
}

#[test]
fn a_site_in_a_function_value_is_decided_with_what_was_known_where_it_was_written() {
    let p = program(
        "function f(xs: List<I64>, n: I64) -> List<I64> {
  if list_length<I64>(xs) == 0 {
    return xs
  }
  const first = fn(i: I64) -> I64 {
    return xs[0] + i
  }
  const any = fn(i: I64) -> I64 {
    return xs[i]
  }
  var out = list_update<I64>(xs, 0, first)
  out = list_update<I64>(out, 0, fn(v: I64) -> I64 {
    return v / n
  })
  return list_map<I64, I64>(out, any)
}",
    );
    assert_eq!(
        verdicts(&p, "f"),
        [
            "index [] proved",
            "overflow + open",
            "index [] open",
            "index list_update proved",
            "index list_update proved",
            "overflow / open",
            "zero_division / open"
        ]
    );
    let mut inputs = Vec::new();
    for l in [vec![], vec![0], vec![1, 0], vec![5, 1, 2]] {
        for n in [-1, 0, 1] {
            inputs.push(vec![ints(&l), Value::Int(n)]);
        }
    }
    assert!(run_all(&p, "f", inputs) > 0);
}

#[test]
fn bytes_and_text_sites_follow_searches_slices_and_reads() {
    let p = program(
        "function line(b: Bytes) -> Bytes {
  return match bytes_find(b, b\"\\r\\n\", 0) {
    Some(i) => bytes_slice(b, 0, i)
    None => b
  }
}
function rest(b: Bytes) -> Bytes {
  return match bytes_find(b, b\"\\r\\n\", 0) {
    Some(i) => bytes_slice(b, i + 2, bytes_length(b))
    None => b
  }
}
function past(b: Bytes) -> Bytes {
  return match bytes_find(b, b\"\\r\\n\", 0) {
    Some(i) => bytes_slice(b, i + 3, bytes_length(b))
    None => b
  }
}
function word(b: Bytes, at: I64) -> I64 {
  if at >= 0 && at + 2 <= bytes_length(b) {
    return bytes_u16_le(b, at)
  }
  return bytes_u16_be(b, at)
}
function cut(t: Text, n: I64) -> Text {
  if n >= 0 && n <= text_length(t) {
    return text_slice(t, 0, n) + text_slice(t, n, text_length(t))
  }
  return text_slice(t, n, n)
}
function split(t: Text, sep: Text) -> I64 {
  if text_length(sep) > 0 {
    return list_length<Text>(text_split(t, sep))
  }
  return list_length<Text>(text_split(t, \",\")) + list_length<Text>(text_split(t, sep))
}",
    );
    assert_eq!(
        verdicts(&p, "line"),
        ["range bytes_find proved", "range bytes_slice proved"]
    );
    assert_eq!(
        verdicts(&p, "rest"),
        [
            "range bytes_find proved",
            "range bytes_slice proved",
            "overflow + proved"
        ]
    );
    assert_eq!(
        verdicts(&p, "past"),
        [
            "range bytes_find proved",
            "range bytes_slice open",
            "overflow + proved"
        ]
    );
    assert_eq!(
        verdicts(&p, "word"),
        [
            "overflow + open",
            "index bytes_u16_le proved",
            "index bytes_u16_be open"
        ]
    );
    assert_eq!(
        verdicts(&p, "cut"),
        [
            "range text_slice proved",
            "range text_slice proved",
            "range text_slice open"
        ]
    );
    assert_eq!(
        verdicts(&p, "split"),
        [
            "separator text_split proved",
            "overflow + proved",
            "separator text_split proved",
            "separator text_split fails"
        ]
    );
    let bytes = |b: &[u8]| Value::Bytes(Bytes::from_slice(b));
    let all: Vec<&[u8]> = vec![b"", b"\r\n", b"a\r\n", b"a\r\nb", b"ab", b"\r"];
    let one = || all.iter().map(|b| vec![bytes(b)]).collect::<Vec<_>>();
    assert_eq!(run_all(&p, "line", one()), 0);
    assert_eq!(run_all(&p, "rest", one()), 0);
    assert!(run_all(&p, "past", one()) > 0);
    let mut at = Vec::new();
    let mut texts = Vec::new();
    let mut seps = Vec::new();
    for n in [i64::MIN, -1, 0, 1, 2, 3, 4, i64::MAX - 1, i64::MAX] {
        for b in &all {
            at.push(vec![bytes(b), Value::Int(n)]);
        }
        for t in ["", "a", "h\u{e9}llo"] {
            texts.push(vec![Value::text(t), Value::Int(n)]);
        }
    }
    for t in ["", "a,b", "h\u{e9},"] {
        for s in ["", ",", "\u{e9}"] {
            seps.push(vec![Value::text(t), Value::text(s)]);
        }
    }
    assert!(run_all(&p, "word", at) > 0);
    assert!(run_all(&p, "cut", texts) > 0);
    assert_eq!(run_all(&p, "split", seps), 3);
}

#[test]
fn the_arguments_that_functions_with_effects_stop_on_are_sites() {
    let p = program(
        "function roll(n: I64) -> I64
effects { random }
{
  if n >= 1 {
    return random_below(n)
  }
  return random_below(n)
}
function leave(n: I64) -> Unit
effects { io }
{
  if n >= 0 && n <= 255 {
    set_exit_status(n)
  } else {
    set_exit_status(n)
  }
}
function read(c: Conn, n: I64) -> Result<Bytes, Text>
effects { net }
{
  if n > 0 {
    return net_read(c, n)
  }
  return net_read(c, n)
}
function make(n: I64) -> Channel<I64> {
  if n < 0 {
    return channel<I64>(n)
  }
  return channel<I64>(n)
}
function fixed(x: F64, n: I64) -> Text {
  return text_of_f64_fixed(x, n) + text_of_f64_fixed(x, 17)
}
function whole(x: F64) -> I64 {
  return int_of_f64(x)
}
function trusted(n: I64) -> I64
effects { random }
{
  const r = random_below(10)
  return [1, 2, 3][r]
}",
    );
    assert_eq!(
        verdicts(&p, "roll"),
        [
            "argument random_below proved",
            "argument random_below fails"
        ]
    );
    assert_eq!(
        verdicts(&p, "leave"),
        [
            "argument set_exit_status proved",
            "argument set_exit_status open"
        ]
    );
    assert_eq!(
        verdicts(&p, "read"),
        ["argument net_read proved", "argument net_read fails"]
    );
    assert_eq!(
        verdicts(&p, "make"),
        ["argument channel fails", "argument channel proved"]
    );
    assert_eq!(
        verdicts(&p, "fixed"),
        [
            "argument text_of_f64_fixed open",
            "argument text_of_f64_fixed proved"
        ]
    );
    assert_eq!(verdicts(&p, "whole"), ["argument int_of_f64 open"]);
    // The result of an effect may be anything of its type: a replay reads it from the
    // trace.
    assert_eq!(
        verdicts(&p, "trusted"),
        ["argument random_below proved", "index [] open"]
    );
    let ns = || -> Vec<Vec<Value>> {
        [i64::MIN, -1, 0, 1, 255, 256, i64::MAX]
            .iter()
            .map(|&n| vec![Value::Int(n)])
            .collect()
    };
    assert_eq!(run_all(&p, "roll", ns()), 3);
    assert_eq!(run_all(&p, "leave", ns()), 4);
    let fx: Vec<Vec<Value>> = [-1, 0, 17, 18]
        .iter()
        .map(|&n| vec![Value::F64(1.5), Value::Int(n)])
        .collect();
    assert_eq!(run_all(&p, "fixed", fx), 2);
    let xs: Vec<Vec<Value>> = [0.5, f64::NAN, 1e300, -1e300]
        .iter()
        .map(|&x| vec![Value::F64(x)])
        .collect();
    assert_eq!(run_all(&p, "whole", xs), 3);
}

#[test]
fn the_engine_gives_up_past_its_bound_on_work_and_proves_nothing_after_it() {
    // Loops nested ten deep: each level runs its body up to the bound on passes.
    let mut src = String::from("function deep(xs: List<I64>) -> I64 {\n  var total = 0\n");
    for d in 0..10 {
        src.push_str(&format!(
            "  var i{d} = 0\n  while i{d} < list_length<I64>(xs) {{\n"
        ));
    }
    src.push_str("  total = xs[i9]\n");
    for d in (0..10).rev() {
        src.push_str(&format!("  i{d} = i{d} + 1\n  }}\n"));
    }
    src.push_str("  return total\n}\nfunction small(xs: List<I64>) -> I64 {\n  var i = 0\n  var total = 0\n  while i < list_length<I64>(xs) {\n    total = xs[i]\n    i = i + 1\n  }\n  return total\n}\n");
    let p = program(&src);
    let sites = p.sites_of("deep");
    assert!(sites.iter().any(|s| s.gave_up), "the bound was not reached");
    assert!(
        sites
            .iter()
            .filter(|s| s.gave_up)
            .all(|s| matches!(s.verdict, Verdict::Open(_)))
    );
    assert!(
        p.sites_of("small")
            .iter()
            .all(|s| s.verdict == Verdict::Proved)
    );
    assert_eq!(
        run_all(
            &p,
            "deep",
            vec![vec![ints(&[])], vec![ints(&[1])], vec![ints(&[1, 2])]]
        ),
        0
    );
}

#[test]
fn a_function_with_more_names_than_terms_is_decided_from_ranges() {
    // 60 integer names: past `MAX_TERMS`, a name has only the range it was given.
    let mut src = String::from("function many(xs: List<I64>, n: I64) -> I64 {\n");
    for i in 0..60 {
        src.push_str(&format!("  const c{i} = n + {i}\n"));
    }
    src.push_str(
        "  const k = 1\n  if list_length<I64>(xs) > 1 {\n    return xs[k]\n  }\n  if n >= 0 && n < list_length<I64>(xs) {\n    return xs[n] + c59\n  }\n  return 0\n}\n",
    );
    let p = program(&src);
    let index: Vec<String> = verdicts(&p, "many")
        .into_iter()
        .filter(|v| v.starts_with("index"))
        .collect();
    assert_eq!(index, ["index [] proved", "index [] proved"]);
    let mut inputs = Vec::new();
    for l in [vec![], vec![1], vec![1, 2]] {
        for n in [-70, -1, 0, 1, 2, i64::MAX - 60, i64::MAX - 59, i64::MAX] {
            inputs.push(vec![ints(&l), Value::Int(n)]);
        }
    }
    assert!(run_all(&p, "many", inputs) > 0);
}

/// The rule of the review of plan 096: a program without an open site and without a
/// site that fails does not stop with an error of an analysed kind, wherever the error
/// is raised. Each test below is a way a stop got past the sites before.
fn open_and_fails(p: &Program, name: &str) -> usize {
    p.sites_of(name)
        .iter()
        .filter(|s| s.verdict != Verdict::Proved)
        .count()
}

#[test]
fn a_prelude_function_called_through_a_name_has_the_sites_of_a_direct_call() {
    let src = "function k(n: I64) -> I64 {
  return n
}
function t1() -> Text {
  const cut = text_slice
  return cut(\"abc\", k(2), k(1))
}
function fine() -> Text {
  const cut = text_slice
  return cut(\"abc\", 1, 2)
}
function unknown(f: fn(Text, I64, I64) -> Text) -> Text {
  return f(\"abc\", 2, 1)
}
function t2() -> Text {
  return unknown(text_slice)
}";
    let p = program(src);
    // The name `text_slice` used as a value is itself an open site: the function
    // stops on some arguments, and the value may be called with any.
    assert_eq!(
        verdicts(&p, "t1"),
        ["requires text_slice open", "range text_slice fails"]
    );
    assert_eq!(
        verdicts(&p, "fine"),
        ["requires text_slice open", "range text_slice proved"]
    );
    // A value that is not known may be a prelude function with a check: open.
    assert_eq!(verdicts(&p, "unknown"), ["requires a function value open"]);
    assert_eq!(verdicts(&p, "t2"), ["requires text_slice open"]);
    assert_eq!(p.wrong(), None);
    // With the call through the name read as a call of a function without a
    // contract, `t1` stops where there is no site.
    let wrong = with_mutant(80, || program(src).wrong());
    assert!(wrong.is_some(), "{wrong:?}");
}

#[test]
fn a_prelude_function_written_in_rift_gives_its_caller_a_site_for_each_stop_inside_it() {
    let p = program(
        "function k(n: I64) -> I64 {
  return n
}
function t1() -> I64 {
  return int_abs(k(-9223372036854775807 - 1))
}
function guarded(n: I64) -> I64 {
  if n > -9223372036854775807 - 1 {
    return int_abs(n)
  }
  return 0
}
function t2() -> I64 {
  return guarded(-9223372036854775807 - 1) + guarded(-5)
}
function sorted(xs: List<I64>) -> List<I64> {
  return list_sort_by<I64>(xs, fn(a: I64, b: I64) -> Bool {
    return a < b
  })
}
function found(xs: List<I64>) -> Option<I64> {
  return list_index_by<I64>(xs, fn(x: I64) -> Bool {
    return x > 0
  })
}
function mapped(xs: List<I64>) -> I64 {
  const ys = list_map<I64, I64>(xs, fn(x: I64) -> I64 {
    return x % 10
  })
  if list_length<I64>(xs) > 0 {
    return ys[list_length<I64>(xs) - 1]
  }
  return 0
}",
    );
    assert_eq!(verdicts(&p, "t1")[0], "argument int_abs fails");
    assert!(
        verdicts(&p, "guarded").contains(&"argument int_abs proved".to_string()),
        "{:?}",
        verdicts(&p, "guarded")
    );
    assert_eq!(p.wrong(), None);
    // Every call of these two is an open site: their own code has sites the checker
    // has not proved.
    assert_eq!(verdicts(&p, "sorted"), ["argument list_sort_by open"]);
    assert_eq!(verdicts(&p, "found"), ["argument list_index_by open"]);
    // `list_map` with a function value written in place has no open site, and its
    // result is as long as its list.
    assert_eq!(
        open_and_fails(&p, "mapped"),
        0,
        "{:?}",
        verdicts(&p, "mapped")
    );
}

#[test]
fn a_function_with_a_requires_passed_as_a_value_is_an_open_site_where_it_is_passed() {
    let src = "function third(i: I64) -> I64
requires i >= 0
requires i < 3
{
  return [1, 2, 3][i]
}
function plain(i: I64) -> I64 {
  return i % 3
}
function apply(f: fn(I64) -> I64, x: I64) -> I64 {
  return f(x)
}
function t1() -> I64 {
  const ys = list_map<I64, I64>([0, 1, 7], third)
  return list_length<I64>(ys)
}
function t2() -> I64 {
  return apply(third, 7)
}
function fine() -> I64 {
  const ys = list_map<I64, I64>([0, 1, 7], plain)
  return list_length<I64>(ys) + apply(plain, 7)
}";
    let p = program(src);
    assert_eq!(
        verdicts(&p, "t1"),
        ["requires list_map open", "requires third open"]
    );
    assert_eq!(verdicts(&p, "t2"), ["requires third open"]);
    assert_eq!(verdicts(&p, "apply"), ["requires a function value open"]);
    // No site but the sum, whose second part is a result nothing is known of.
    assert_eq!(verdicts(&p, "fine"), ["overflow + open"]);
    let condition: Vec<String> = p
        .sites_of("t2")
        .iter()
        .filter_map(|s| match &s.verdict {
            Verdict::Open(c) => Some(c.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        condition,
        ["every call of the value passes arguments with i >= 0 && i < 3"]
    );
    // Both stop with the false `requires`, raised under `prelude.list_map` and under
    // `apply`: each has a site that is not proved in the function that ran.
    assert_eq!(p.wrong(), None);
    assert!(p.run(p.id("t1"), Vec::new(), 10_000).is_err());
    assert!(p.run(p.id("t2"), Vec::new(), 10_000).is_err());
}

#[test]
fn the_site_of_a_spawned_call_is_of_the_task_and_fails_only_there() {
    let p = program(
        "function third(i: I64) -> I64
requires i >= 0
requires i < 3
{
  return [1, 2, 3][i]
}
function never_waits() -> I64 {
  const t = spawn third(7)
  return 1
}
function waits() -> I64 {
  const t = spawn third(7)
  return wait<I64>(t)
}
function goes_on(i: I64) -> I64 {
  const t = spawn third(i)
  return [1, 2, 3][i]
}",
    );
    let sites = p.sites_of("never_waits");
    assert_eq!(sites.len(), 2);
    assert!(sites.iter().all(|s| s.in_task && s.kind == Kind::Requires));
    assert_eq!(sites[1].verdict, Verdict::Fails);
    // The run that never waits ends well; the one that waits stops at the `spawn`.
    assert_eq!(
        p.run(p.id("never_waits"), Vec::new(), 10_000).ok(),
        Some(Value::Int(1))
    );
    let trap = p.run(p.id("waits"), Vec::new(), 10_000).unwrap_err();
    assert_eq!(trap.message, "`requires i < 3` failed");
    assert_eq!(p.judge(&trap), Judged::Fine);
    // After the `spawn`, the `requires` of the call is no fact: the read is open.
    assert_eq!(
        verdicts(&p, "goes_on"),
        [
            "requires third open",
            "requires third open",
            "index [] open"
        ]
    );
    for i in [-1, 0, 2, 3] {
        let judged = p.check(p.id("goes_on"), vec![Value::Int(i)], 10_000);
        assert_eq!(judged, Judged::Fine, "{i}");
    }
}

#[test]
fn refined_guards_apply_to_the_checked_value_only() {
    let p = program(
        r#"
type Size = refined I64(1, 64)
type Block = record { size: Size }

function guarded(s: Size) -> I64
requires s.value > 0
{ return 100 / s.value }

function aliased(s: Size) -> I64 {
  const n = s.value
  if n < 1 { return 0 }
  return 100 / s.value
}

function field(b: Block) -> I64 {
  if b.size.value <= 0 { return 0 }
  return 100 / b.size.value
}

function unchecked(s: Size) -> I64 { return 100 / s.value }

function replaced(first: Size, next: Size) -> I64 {
  var s = first
  if s.value <= 0 { return 0 }
  s = next
  return 100 / s.value
}

function changed(first: Size, next: Size) -> I64 {
  var b = Block { size: first }
  if b.size.value <= 0 { return 0 }
  b = Block { size: next }
  return 100 / b.size.value
}
"#,
    );
    let inputs = || {
        [i64::MIN, -1, 0, 1, 64, 65, i64::MAX]
            .into_iter()
            .map(|n| vec![Value::Int(n)])
            .collect()
    };
    for name in ["guarded", "aliased", "field"] {
        assert_eq!(open_and_fails(&p, name), 0, "{name}");
    }
    assert_eq!(run_all(&p, "guarded", inputs()), 3);
    assert_eq!(run_all(&p, "aliased", inputs()), 0);
    // A raw entry point can receive a zero despite the declared refinement.
    assert_eq!(open_and_fails(&p, "unchecked"), 1);
    assert_eq!(run_all(&p, "unchecked", inputs()), 1);
    for name in ["replaced", "changed"] {
        assert_eq!(open_and_fails(&p, name), 1, "{name}");
        assert_eq!(
            run_all(&p, name, vec![vec![Value::Int(1), Value::Int(0)]]),
            1
        );
    }
}

#[test]
fn refined_helpers_must_check_every_success_path() {
    let p = program(
        r#"
type Size = refined I64(1, 64)

function parse(text: Text) -> Option<Size> {
  return Size(int_of_text(text)?)
}

function checked(n: I64) -> Result<Size, Text> {
  match Size(n) {
    Some(s) => return Ok(s)
    None => return Err("bad size")
  }
}

function from_text(text: Text) -> Option<I64> {
  const s = parse(text)?
  return Some(100 / s.value)
}

function from_int(n: I64) -> Result<I64, Text> {
  const s = checked(n)?
  return Ok(100 / s.value)
}

function fallback(n: I64, other: Size) -> Option<Size> {
  if n < 0 { return Some(other) }
  return Size(n)
}

function mixed(n: I64, other: Size) -> Option<I64> {
  const s = fallback(n, other)?
  return Some(100 / s.value)
}
"#,
    );
    for name in ["from_text", "from_int"] {
        assert_eq!(
            verdicts(&p, name),
            ["overflow / proved", "zero_division / proved"]
        );
    }
    assert_eq!(
        run_all(
            &p,
            "from_text",
            ["bad", "0", "1", "64", "65"]
                .into_iter()
                .map(|t| vec![Value::text(t)])
                .collect()
        ),
        0
    );
    assert_eq!(
        run_all(
            &p,
            "from_int",
            (-1..=65).map(|n| vec![Value::Int(n)]).collect()
        ),
        0
    );
    assert_eq!(open_and_fails(&p, "mixed"), 1);
    assert_eq!(
        run_all(
            &p,
            "mixed",
            (-1..=65)
                .map(|n| vec![Value::Int(n), Value::Int(0)])
                .collect()
        ),
        1
    );
}

#[test]
fn boolean_correlated_loop_invariants_prove_parse_length_and_reject_weakened_mutations() {
    let p = program(
        r#"
function body_limit() -> I64
example body_limit() == 1048576
{
  return 1048576
}

function digit(b: U8) -> I64
example digit(b'0') == 0
example digit(b'9') == 9
{
  if b >= b'0' && b <= b'9' {
    return int_of_u8(b) - 48
  }
  return -1
}

function parse_length_ok(b: Bytes) -> Result<I64, I64> {
  if bytes_length(b) == 0 {
    return Err(400)
  }
  var n = 0
  var large = false
  for i in list_range(0, bytes_length(b)) {
    const d = digit(b[i])
    if d < 0 {
      return Err(400)
    }
    if !large {
      n = n * 10 + d
      large = n > body_limit()
    }
  }
  if large {
    return Err(413)
  }
  return Ok(n)
}

function parse_length_missing_flag_update(b: Bytes) -> Result<I64, I64> {
  if bytes_length(b) == 0 {
    return Err(400)
  }
  var n = 0
  var large = false
  for i in list_range(0, bytes_length(b)) {
    const d = digit(b[i])
    if d < 0 {
      return Err(400)
    }
    if !large {
      n = n * 10 + d
    }
  }
  if large {
    return Err(413)
  }
  return Ok(n)
}

function parse_length_limit_too_high(b: Bytes) -> Result<I64, I64> {
  if bytes_length(b) == 0 {
    return Err(400)
  }
  var n = 0
  var large = false
  for i in list_range(0, bytes_length(b)) {
    const d = digit(b[i])
    if d < 0 {
      return Err(400)
    }
    if !large {
      n = n * 10 + d
      large = n > 1000000000000000000
    }
  }
  if large {
    return Err(413)
  }
  return Ok(n)
}

function parse_length_inverted_guard(b: Bytes) -> Result<I64, I64> {
  if bytes_length(b) == 0 {
    return Err(400)
  }
  var n = 1048577
  var large = true
  for i in list_range(0, bytes_length(b)) {
    const d = digit(b[i])
    if d < 0 {
      return Err(400)
    }
    if large {
      n = n * 10 + d
      large = n > body_limit()
    }
  }
  return Ok(n)
}

function parse_length_unconditional_mul(b: Bytes) -> Result<I64, I64> {
  if bytes_length(b) == 0 {
    return Err(400)
  }
  var n = 0
  var large = false
  for i in list_range(0, bytes_length(b)) {
    const d = digit(b[i])
    if d < 0 {
      return Err(400)
    }
    n = n * 10 + d
    large = n > body_limit()
  }
  if large {
    return Err(413)
  }
  return Ok(n)
}
"#,
    );
    assert_eq!(
        verdicts(&p, "parse_length_ok"),
        ["index [] proved", "overflow * proved", "overflow + proved"]
    );
    for bad in [
        "parse_length_missing_flag_update",
        "parse_length_limit_too_high",
        "parse_length_inverted_guard",
        "parse_length_unconditional_mul",
    ] {
        let vs = verdicts(&p, bad);
        assert!(
            vs.contains(&"overflow * open".to_string())
                && vs.contains(&"overflow + open".to_string()),
            "{bad}: expected open overflow sites, got {vs:?}"
        );
    }
    let inputs: Vec<Vec<Value>> = [
        b"".as_slice(),
        b"0",
        b"1048576",
        b"1048577",
        b"99999999999999999999999999999",
    ]
    .into_iter()
    .map(|bs| vec![Value::Bytes(crate::value::Bytes::from_slice(bs))])
    .collect();
    assert_eq!(run_all(&p, "parse_length_ok", inputs.clone()), 0);
    assert!(run_all(&p, "parse_length_missing_flag_update", inputs.clone()) > 0);
    assert!(run_all(&p, "parse_length_limit_too_high", inputs.clone()) > 0);
    assert!(run_all(&p, "parse_length_inverted_guard", inputs.clone()) > 0);
    assert!(run_all(&p, "parse_length_unconditional_mul", inputs) > 0);
}

#[test]
fn for_loop_iteration_counter_and_push_length_correlation() {
    let p = program(
        r#"
function map_and_index(files: List<Text>) -> I64 {
  var copies: List<Text> = []
  for f in files {
    copies = list_push<Text>(copies, f)
  }
  var i = 0
  var total = 0
  for c in copies {
    if files[i] == c {
      if total < 1000000 {
        total = total + 1
      }
    }
    i = i + 1
  }
  return total
}

function sort_parallel_keys(xs: List<I64>) -> List<I64> {
  var keys: List<I64> = []
  for x in xs {
    keys = list_push<I64>(keys, x)
  }
  return list_sort_by_keys<I64, I64>(xs, keys)
}

function with_break_stays_open(files: List<Text>, stop_early: Bool) -> Text {
  var copies: List<Text> = []
  for f in files {
    if stop_early {
      break
    }
    copies = list_push<Text>(copies, f)
  }
  if list_length<Text>(files) > 0 {
    return copies[list_length<Text>(files) - 1]
  }
  return ""
}

function with_continue_stays_open(files: List<Text>, skip: Bool) -> Text {
  var copies: List<Text> = []
  for f in files {
    if skip {
      continue
    }
    copies = list_push<Text>(copies, f)
  }
  if list_length<Text>(files) > 0 {
    return copies[list_length<Text>(files) - 1]
  }
  return ""
}

function with_conditional_push_stays_open(files: List<Text>, keep: Bool) -> Text {
  var copies: List<Text> = []
  for f in files {
    if keep {
      copies = list_push<Text>(copies, f)
    }
  }
  if list_length<Text>(files) > 0 {
    return copies[list_length<Text>(files) - 1]
  }
  return ""
}

function mutating_iterated_list_stays_open(xs: List<I64>) -> I64 {
  var ys = xs
  var n = 0
  for x in ys {
    ys = list_push<I64>(ys, x)
    n = n + 1
  }
  return ys[n]
}
"#,
    );
    assert_eq!(
        verdicts(&p, "map_and_index"),
        ["index [] proved", "overflow + proved", "overflow + proved"]
    );
    assert_eq!(
        verdicts(&p, "sort_parallel_keys"),
        ["argument list_sort_by_keys proved"]
    );
    for bad in [
        "with_break_stays_open",
        "with_continue_stays_open",
        "with_conditional_push_stays_open",
    ] {
        assert_eq!(
            verdicts(&p, bad),
            ["index [] open", "overflow - proved"],
            "{bad}"
        );
    }
    assert_eq!(
        verdicts(&p, "mutating_iterated_list_stays_open"),
        ["overflow + proved", "index [] open"]
    );
    let text_list = |xs: &[&str]| {
        let mut l = crate::items::Items::new();
        for s in xs {
            l.push(Value::text(s));
        }
        Value::List(l)
    };
    assert_eq!(
        run_all(
            &p,
            "map_and_index",
            vec![vec![text_list(&[])], vec![text_list(&["a", "b"])]]
        ),
        0
    );
    assert_eq!(
        run_all(
            &p,
            "with_break_stays_open",
            vec![vec![text_list(&["a"]), Value::Bool(true)]]
        ),
        1
    );
    assert_eq!(
        run_all(
            &p,
            "with_continue_stays_open",
            vec![vec![text_list(&["a"]), Value::Bool(true)]]
        ),
        1
    );
    assert_eq!(
        run_all(
            &p,
            "with_conditional_push_stays_open",
            vec![vec![text_list(&["a"]), Value::Bool(false)]]
        ),
        1
    );
    assert_eq!(
        run_all(
            &p,
            "mutating_iterated_list_stays_open",
            vec![vec![ints(&[])]]
        ),
        1
    );
}

//! Constants and comparisons in machine code (plan 099): immediate forms, a constant
//! built once before a loop, a comparison and its branch as one, the loop test at the
//! bottom, and fewer moves at the back edge. Each program runs in the `off`, `tir`, and
//! `typed` modes, and the three runs must print the same output, end the same way with
//! the same message and frames, and count the same steps.

mod common;

use common::modes::{self, Outcome};
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::Native;

/// The step limit of a run that names none, so a program that does not end fails in
/// seconds. No program here that ends counts as many steps.
const STEP_CAP: u64 = 3_000_000;

/// Runs `t.name` with `args` in the three modes and checks that the runs agree. On a
/// platform with machine code, checks that the `typed` run ran it. A run without a
/// step limit gets `STEP_CAP`.
fn agree(ws: &Workspace, name: &str, args: &[Value], max_steps: Option<u64>) -> Outcome {
    let max_steps = Some(max_steps.unwrap_or(STEP_CAP));
    let entry = ws.lookup("t", name).expect("the program defines the entry");
    let what = format!("t.{name}({args:?}) at {max_steps:?}");
    let (off, _) = modes::run_entry(ws, entry, args.to_vec(), Native::Off, max_steps);
    let (tir, _) = modes::run_entry(ws, entry, args.to_vec(), Native::Tir, max_steps);
    let (typed, stats) = modes::run_entry(ws, entry, args.to_vec(), Native::Typed, max_steps);
    assert_eq!(off, typed, "`off` and `typed` differ: {what}");
    assert_eq!(tir, typed, "`tir` and `typed` differ: {what}");
    if cfg!(all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    )) {
        let ran = stats.machine_entries + stats.owned_machine_entries;
        assert!(ran > 0, "no machine code ran: {what}");
    }
    typed
}

/// An integer kind, its range as the 64 bits that hold it, and the constants a test
/// writes for it: around each limit of an immediate (12 bits, and 12 bits shifted by
/// 12), powers of two, and the kind's own limits. A `U64` is its bit pattern.
struct IntKind {
    name: &'static str,
    min: i128,
    max: i128,
    constants: Vec<i128>,
}

fn int_kinds() -> Vec<IntKind> {
    // The largest immediate, the smallest shifted one, the first number past each that
    // fits neither, and the largest shifted one with the first past it.
    let edges: [i128; 12] = [
        0,
        1,
        2,
        7,
        8,
        4095,
        4096,
        4097,
        8192,
        4095 << 12,
        1 << 24,
        (1 << 24) + 4096,
    ];
    let both_signs = |values: &[i128]| -> Vec<i128> {
        let mut out = values.to_vec();
        out.extend(values.iter().filter(|&&v| v != 0).map(|v| -v));
        out
    };
    let mut i64s = edges.to_vec();
    i64s.extend([1 << 30, 1 << 62, i64::MAX as i128]);
    let mut i32s = edges.to_vec();
    i32s.extend([1 << 30, i32::MAX as i128]);
    let mut u32s = edges.to_vec();
    u32s.extend([1 << 31, u32::MAX as i128 - 4095, u32::MAX as i128]);
    let mut u64s = edges.to_vec();
    let top = u64::MAX as i128;
    // The constants whose negation in 64 bits fits an immediate, and the first that
    // does not.
    u64s.extend([1 << 62, 1 << 63, top - 4096, top - 4095, top - 4094, top]);
    vec![
        IntKind {
            name: "I64",
            min: i64::MIN as i128,
            max: i64::MAX as i128,
            constants: both_signs(&i64s),
        },
        IntKind {
            name: "I32",
            min: i32::MIN as i128,
            max: i32::MAX as i128,
            constants: both_signs(&i32s),
        },
        IntKind {
            name: "U8",
            min: 0,
            max: 255,
            constants: vec![0, 1, 2, 7, 8, 16, 128, 254, 255],
        },
        IntKind {
            name: "U32",
            min: 0,
            max: u32::MAX as i128,
            constants: u32s,
        },
        IntKind {
            name: "U64",
            min: 0,
            max: top,
            constants: u64s,
        },
    ]
}

/// The operators a test writes with a constant on one side: the name of the function,
/// its text with `x` and `C`, and whether it gives a `Bool`.
const WITH_CONSTANT: [(&str, &str, bool); 20] = [
    ("add", "x + C", false),
    ("add_left", "C + x", false),
    ("sub", "x - C", false),
    ("sub_left", "C - x", false),
    ("mul", "x * C", false),
    ("mul_left", "C * x", false),
    ("div", "x / C", false),
    ("rem", "x % C", false),
    ("lt", "x < C", true),
    ("le", "x <= C", true),
    ("gt", "x > C", true),
    ("ge", "x >= C", true),
    ("eq", "x == C", true),
    ("ne", "x != C", true),
    ("lt_left", "C < x", true),
    ("le_left", "C <= x", true),
    ("gt_left", "C > x", true),
    ("ge_left", "C >= x", true),
    ("eq_left", "C == x", true),
    ("ne_left", "C != x", true),
];

/// A constant as the program writes it: a negative one in parentheses.
fn literal(c: i128) -> String {
    if c < 0 {
        format!("({c})")
    } else {
        c.to_string()
    }
}

/// The values of `x` a test passes for constant `c` of `kind`: the kind's limits, the
/// numbers around zero and around `c`, and the numbers next to where `x + c`, `x - c`,
/// and `c - x` leave the kind's range.
fn operands(kind: &IntKind, c: i128) -> Vec<i64> {
    let (min, max) = (kind.min, kind.max);
    let mut xs = vec![min, min + 1, max, max - 1, 0, 1, -1, 2, c, c - 1, c + 1, -c];
    xs.extend([max - c, max - c + 1, min + c, min + c - 1, c - max, c - min]);
    xs.retain(|x| (min..=max).contains(x));
    xs.sort_unstable();
    xs.dedup();
    // A `U64` above `i64::MAX` is passed as its bit pattern.
    xs.into_iter().map(|x| x as u64 as i64).collect()
}

#[test]
fn every_operator_with_a_constant_agrees_at_the_limits_of_the_immediates() {
    for kind in int_kinds() {
        let k = kind.name;
        let mut src = String::new();
        for (ci, &c) in kind.constants.iter().enumerate() {
            for (name, text, is_bool) in WITH_CONSTANT {
                // The checker rejects a division by the constant zero.
                if c == 0 && matches!(name, "div" | "rem") {
                    continue;
                }
                let text = text.replace('C', &literal(c));
                let ret = if is_bool { "Bool" } else { k };
                src.push_str(&format!(
                    "function {name}_{ci}(x: {k}) -> {ret} {{\n  return {text}\n}}\n\n"
                ));
            }
        }
        let ws = modes::workspace(&[("t.rift", &modes::program(&src))]);
        let mut errors = std::collections::BTreeSet::new();
        let mut results = 0u64;
        for (ci, &c) in kind.constants.iter().enumerate() {
            for (name, _, _) in WITH_CONSTANT {
                if c == 0 && matches!(name, "div" | "rem") {
                    continue;
                }
                for x in operands(&kind, c) {
                    let o = agree(&ws, &format!("{name}_{ci}"), &[Value::Int(x)], None);
                    match &o.result {
                        Ok(_) => results += 1,
                        Err(f) => {
                            assert_eq!(f.frames.len(), 1, "{k} {name} {c} of {x}");
                            errors.insert(f.message.clone());
                        }
                    }
                }
            }
        }
        // Each kind overflows on `+`, `-`, and `*` with a constant, and gives results.
        assert!(results > 500, "{k}: {results}");
        for sym in ["+", "-", "*"] {
            let msg = format!("integer overflow: the result of `{sym}` does not fit in {k}");
            assert!(errors.contains(&msg), "{msg}: {errors:#?}");
        }
        // Only the smallest signed number divided by -1 has no quotient.
        let division: Vec<_> = errors.iter().filter(|e| e.contains("`/`")).collect();
        assert_eq!(division.len(), usize::from(k.starts_with('I')), "{k}");
    }
}

#[test]
fn a_sum_and_a_product_with_a_constant_whose_check_is_proved_agree() {
    // `requires` bounds `x`, so the overflow sites are proved and the `tir` and `typed`
    // modes run the instructions without their checks.
    for kind in int_kinds() {
        let k = kind.name;
        let mut src = String::new();
        let mut names = Vec::new();
        for (ci, &c) in kind.constants.iter().enumerate() {
            // The results stay in the kind's range for `x` from 0 to 3, or from 100 to
            // 103 where `x - c` would go below an unsigned zero.
            let fits = |v: i128| (kind.min..=kind.max).contains(&v);
            for (name, text, low) in [
                ("add", "x + C", 0),
                ("add_left", "C + x", 0),
                ("sub", "x - C", 0),
                ("sub", "x - C", 100),
                ("mul", "x * C", 0),
                ("mul_left", "C * x", 0),
            ] {
                let (lo, hi) = (low, low + 3);
                let ends = match name {
                    "add" | "add_left" => [lo + c, hi + c],
                    "sub" => [lo - c, hi - c],
                    _ => [lo * c, hi * c],
                };
                if !fits(ends[0]) || !fits(ends[1]) || !fits(hi) {
                    continue;
                }
                let text = text.replace('C', &literal(c));
                let f = format!("{name}_{ci}_{low}");
                src.push_str(&format!(
                    "function {f}(x: {k}) -> {k}\nrequires x >= {lo}\nrequires x <= {hi}\n{{\n  return {text}\n}}\n\n"
                ));
                names.push((f, lo));
            }
        }
        let ws = modes::workspace(&[("t.rift", &modes::program(&src))]);
        assert!(names.len() > 20, "{k}: {}", names.len());
        for (f, lo) in names {
            for x in lo..=lo + 3 {
                let o = agree(&ws, &f, &[Value::Int(x as i64)], None);
                assert!(o.result.is_ok(), "{k} {f}({x}): {:?}", o.result);
            }
            // Outside the bounds the `requires` stops the call in every mode.
            let o = agree(&ws, &f, &[Value::Int(lo as i64 + 4)], None);
            assert!(o.result.is_err(), "{k} {f}");
        }
    }
}

#[test]
fn a_constant_used_as_an_immediate_and_in_a_register_agrees() {
    // One constant is an immediate of `+` and of `<`, an operand of `*` and `%`, an
    // argument of a call, and a value returned.
    let src = modes::program(
        "function twice(a: I64) -> I64 {
  return a + a
}

function mix(x: I64) -> I64 {
  const k = 4095
  if x < k {
    return (x + k) * k % 1000 + twice(k)
  }
  if k < x {
    return k - x
  }
  return k
}

function same(x: I64) -> I64 {
  return (7 + 7) * x + (5 - 5)
}
",
    );
    let ws = modes::workspace(&[("t.rift", &src)]);
    for x in [i64::MIN, -1, 0, 1, 4094, 4095, 4096, i64::MAX] {
        agree(&ws, "mix", &[Value::Int(x)], None);
        agree(&ws, "same", &[Value::Int(x)], None);
    }
}

/// Loops with constants that fit no immediate, comparisons that end a pass, `break`,
/// `continue`, nesting, a call, and `F64` constants.
const LOOPS: &str = "function id(x: I64) -> I64 {
  return x
}

function sum(n: I64) -> I64 {
  var t = 0
  var i = 0
  while i < n {
    t = (t * 1000003 + i * 7) % 1000000007
    i = i + 1
  }
  return t
}

function skip(n: I64) -> I64 {
  var t = 0
  var i = 0
  while i < n {
    i = i + 1
    if i % 3 == 0 {
      continue
    }
    if t > 900000 {
      break
    }
    t = t + i * 100003
  }
  return t + i
}

function nested(n: I64) -> I64 {
  var t = 0
  var i = 0
  while i < n {
    var j = i
    while j < n {
      t = (t + i * 100003 + j * 200003) % 1000000007
      j = j + 2
    }
    i = i + 1
  }
  return t
}

function calls(n: I64, a: I64, b: I64, c: I64) -> I64 {
  var t = 0
  var i = 0
  while i < n {
    t = (t + id(i) * 1000003 + a + b + c) % 1000003
    i = i + 1
  }
  return t
}

function grows(n: I64, by: I64) -> I64 {
  var t = 9223372036854775000
  var i = 0
  while i < n {
    t = t - 100003 + by + 100003
    i = i + 1
  }
  return t
}

function floats(n: I64, x: F64) -> F64 {
  var t = x
  var i = 0
  while i < n {
    t = t * 0.01 + 0.5
    if t > 1000.5 {
      t = t - 1000.5
    }
    i = i + 1
  }
  return t
}

function each(xs: List<I64>) -> I64 {
  var t = 0
  for x in xs {
    if x == 1000003 {
      continue
    }
    t = (t + x * 1000003) % 1000000007
  }
  return t
}

function all(n: I64) -> I64 {
  var xs: List<I64> = []
  var i = 0
  while i < n {
    xs = list_push<I64>(xs, i * 500001)
    i = i + 1
  }
  return sum(n) + skip(n) + nested(n) + calls(n, 1, 2, 3) + each(xs)
}
";

#[test]
fn loops_that_run_no_pass_one_pass_and_many_agree() {
    let ws = modes::workspace(&[("t.rift", &modes::program(LOOPS))]);
    for n in [-1, 0, 1, 2, 3, 10, 1000] {
        let n = Value::Int(n);
        for name in ["sum", "skip", "nested", "all"] {
            let o = agree(&ws, name, std::slice::from_ref(&n), None);
            assert!(o.result.is_ok(), "{name}: {:?}", o.result);
        }
        let args = [
            n.clone(),
            Value::Int(5),
            Value::Int(-7),
            Value::Int(i64::MAX),
        ];
        agree(&ws, "calls", &args, None);
        for x in [0.0, 1.5, -3.25, f64::NAN, f64::INFINITY] {
            agree(&ws, "floats", &[n.clone(), Value::F64(x)], None);
        }
    }
}

#[test]
fn a_loop_that_overflows_in_its_first_and_in_its_last_pass_agrees() {
    let ws = modes::workspace(&[("t.rift", &modes::program(LOOPS))]);
    // `t` starts 807 below the largest `I64`.
    for (n, by, stops) in [
        (5, 808, true),
        (5, 807, true),
        (1, 807, false),
        (5, 161, false),
        (5, 162, true),
        (6, 161, true),
        (0, i64::MAX, false),
    ] {
        let o = agree(&ws, "grows", &[Value::Int(n), Value::Int(by)], None);
        assert_eq!(o.result.is_err(), stops, "grows({n}, {by}): {:?}", o.result);
    }
}

#[test]
fn every_step_limit_of_the_loops_agrees() {
    let ws = modes::workspace(&[("t.rift", &modes::program(LOOPS))]);
    let whole = agree(&ws, "all", &[Value::Int(12)], None);
    assert!(whole.result.is_ok());
    assert!(whole.steps > 100, "{}", whole.steps);
    for limit in 1..=whole.steps + 1 {
        let o = agree(&ws, "all", &[Value::Int(12)], Some(limit));
        assert_eq!(o.result.is_err(), limit < whole.steps, "at {limit}");
    }
}

/// The six relations, by the name a test function takes.
const RELATIONS: [(&str, &str); 6] = [
    ("lt", "<"),
    ("le", "<="),
    ("gt", ">"),
    ("ge", ">="),
    ("eq", "=="),
    ("ne", "!="),
];

/// For each relation of `kind`: the comparison as a value, as the condition of an `if`,
/// under `!`, as the condition of a loop, and read twice.
fn comparisons(kind: &str) -> String {
    let mut src = String::new();
    for (name, op) in RELATIONS {
        src.push_str(&format!(
            "function value_{name}(a: {kind}, b: {kind}) -> Bool {{
  return a {op} b
}}

function branch_{name}(a: {kind}, b: {kind}) -> I64 {{
  if a {op} b {{
    return 1
  }}
  return 2
}}

function not_{name}(a: {kind}, b: {kind}) -> I64 {{
  if !(a {op} b) {{
    return 1
  }}
  return 2
}}

function loop_{name}(a: {kind}, b: {kind}) -> I64 {{
  var n = 0
  while a {op} b {{
    n = n + 1
    if n == 3 {{
      break
    }}
  }}
  return n
}}

function twice_{name}(a: {kind}, b: {kind}) -> I64 {{
  const c = a {op} b
  var n = 0
  if c {{
    n = 10
  }}
  if c {{
    return n + 1
  }}
  return n + 2
}}

"
        ));
    }
    modes::program(&src)
}

/// What each shape of `comparisons` returns when the comparison holds and when it does
/// not.
const SHAPES: [(&str, i64, i64); 4] = [
    ("branch", 1, 2),
    ("not", 2, 1),
    ("loop", 3, 0),
    ("twice", 11, 2),
];

/// Runs every shape of relation `name` on `args` in the three modes and checks each
/// against the comparison as a value. Returns whether the comparison holds.
fn shapes_agree(ws: &Workspace, name: &str, args: &[Value], what: &str) -> bool {
    let value = agree(ws, &format!("value_{name}"), args, None);
    let yes = format!("{:?}", Value::Bool(true));
    let holds = value.result.as_ref().ok() == Some(&yes);
    for (shape, when, unless) in SHAPES {
        let o = agree(ws, &format!("{shape}_{name}"), args, None);
        let want = format!("{:?}", Value::Int(if holds { when } else { unless }));
        assert_eq!(o.result.as_ref().ok(), Some(&want), "{shape}: {what}");
    }
    holds
}

#[test]
fn f64_comparisons_agree_with_nan_on_each_side_as_a_value_a_branch_and_a_loop() {
    let ws = modes::workspace(&[("t.rift", &comparisons("F64"))]);
    let values = [
        f64::NAN,
        -f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        0.0,
        -0.0,
        1.5,
        -1.5,
        f64::MAX,
        f64::MIN_POSITIVE,
    ];
    for (name, _) in RELATIONS {
        for a in values {
            for b in values {
                let args = [Value::F64(a), Value::F64(b)];
                let holds = shapes_agree(&ws, name, &args, &format!("{a} {name} {b}"));
                // A comparison with NaN is false, except `!=`.
                if a.is_nan() || b.is_nan() {
                    assert_eq!(holds, name == "ne", "{a} {name} {b}");
                }
            }
        }
    }
}

#[test]
fn integer_comparisons_agree_at_the_smallest_and_largest_numbers_as_a_branch_and_a_loop() {
    for kind in int_kinds() {
        let ws = modes::workspace(&[("t.rift", &comparisons(kind.name))]);
        let ends = [kind.min, kind.min + 1, -1, 0, 1, kind.max - 1, kind.max];
        let values: Vec<i64> = (ends.into_iter())
            .filter(|v| (kind.min..=kind.max).contains(v))
            .map(|v| v as u64 as i64)
            .collect();
        let mut held = 0;
        for (name, _) in RELATIONS {
            for &a in &values {
                for &b in &values {
                    let args = [Value::Int(a), Value::Int(b)];
                    let what = format!("{}: {a} {name} {b}", kind.name);
                    held += shapes_agree(&ws, name, &args, &what) as u32;
                }
            }
        }
        assert!(held > 20, "{}: {held}", kind.name);
    }
}

/// Loops whose test can stop the program: an index past the end, an overflow, and a
/// call that stops, each also inside a function value lowered in place of its call.
const STOPPING_TESTS: &str = "function half(i: I64) -> I64
requires i < 5
{
  return i / 2
}

function ones(len: I64, zero_at: I64) -> List<I64> {
  var xs: List<I64> = []
  var i = 0
  while i < len {
    xs = list_push<I64>(xs, if i == zero_at { 0 } else { 1 })
    i = i + 1
  }
  return xs
}

function first_zero(len: I64, zero_at: I64) -> I64 {
  const xs = ones(len, zero_at)
  var i = 0
  while xs[i] != 0 {
    i = i + 1
  }
  return i
}

function squares(n: I64, from: I64) -> I64 {
  var i = from
  var c = 0
  while i * i < n {
    i = i * 3 + 1
    c = c + 1
  }
  return c
}

function until_call(n: I64) -> I64 {
  var i = 0
  while half(i) < n {
    i = i + 1
  }
  return i
}

function in_place(len: I64, zero_at: I64, n: I64, from: I64) -> I64 {
  const ys = ones(len, zero_at)
  var xs = [from]
  xs = list_update<I64>(xs, 0, fn(x: I64) -> I64 {
    var i = x
    while i * i < n {
      i = i * 3 + 1
    }
    var j = 0
    while ys[j] != 0 {
      j = j + 1
    }
    while half(j) < 1 {
      j = j + 1
    }
    return i + j
  })
  return xs[0]
}
";

#[test]
fn a_stop_in_the_test_of_a_loop_agrees_before_the_first_pass_and_after_a_later_one() {
    let ws = modes::workspace(&[("t.rift", &modes::program(STOPPING_TESTS))]);
    let int = Value::Int;
    let mut stops = std::collections::BTreeSet::new();
    let mut run = |name: &str, args: &[Value], frames: usize| {
        let o = agree(&ws, name, args, None);
        if let Err(f) = &o.result {
            assert!(f.frames.len() >= frames, "{name}({args:?}): {f:?}");
            stops.insert(f.message.clone());
        }
        o.result.is_err()
    };
    // The index: a zero at each place, and none, in lists of 0 to 4 elements.
    for len in 0..5 {
        for zero_at in -1..len {
            let stopped = run("first_zero", &[int(len), int(zero_at)], 1);
            assert_eq!(stopped, zero_at < 0, "first_zero({len}, {zero_at})");
        }
    }
    // The product: it overflows in the first test, and in a test after some passes.
    for (n, from, stopped) in [
        (100, 1, false),
        (0, 1, false),
        (i64::MAX, 3_037_000_500, true),
        (i64::MAX, 1, true),
        (i64::MAX, 1_000_000_000, true),
    ] {
        assert_eq!(
            run("squares", &[int(n), int(from)], 1),
            stopped,
            "{n} {from}"
        );
    }
    // The call: `half` stops at 5, in the sixth test.
    for (n, stopped) in [(0, false), (1, false), (2, false), (3, true), (100, true)] {
        assert_eq!(run("until_call", &[int(n)], 2), stopped, "until_call({n})");
    }
    // In a function value lowered in place of its call, which has a frame of its own.
    for (args, stopped) in [
        ([3, 2, 100, 1], false),
        ([3, 0, 0, 1], false),
        ([3, 2, i64::MAX, 1], true),
        ([3, 2, i64::MAX, 3_037_000_500], true),
        ([3, -1, 100, 1], true),
        ([0, -1, 100, 1], true),
        ([8, 6, 100, 1], true),
        ([8, 5, 100, 1], true),
    ] {
        let args: Vec<Value> = args.into_iter().map(int).collect();
        let o = agree(&ws, "in_place", &args, None);
        assert_eq!(
            o.result.is_err(),
            stopped,
            "in_place({args:?}): {:?}",
            o.result
        );
        if let Err(f) = &o.result {
            assert!(f.frames.len() >= 2, "{f:?}");
            stops.insert(f.message.clone());
        }
    }
    assert!(stops.len() >= 3, "{stops:?}");
    // Every step limit of a run that stops in a test after some passes.
    let whole = agree(&ws, "in_place", &[int(8), int(5), int(100), int(1)], None);
    for limit in 1..=whole.steps + 1 {
        agree(
            &ws,
            "in_place",
            &[int(8), int(5), int(100), int(1)],
            Some(limit),
        );
    }
}

/// A sum with `n` operators and a comparison: the test of the loop has `n + 1`
/// instructions.
fn loop_with_test_of(pluses: usize) -> String {
    let sum = vec!["a"; pluses].join(" + ");
    format!(
        "function f(n: I64, a: I64) -> I64 {{
  var i = 0
  var t = 0
  while i + {sum} < n {{
    t = (t + i) % 1000003
    i = i + 1
  }}
  return t
}}
"
    )
}

#[test]
fn a_loop_whose_test_is_at_the_limit_of_the_copy_and_one_past_it_agree() {
    for pluses in [1, 6, 7, 8, 9, 20] {
        let ws = modes::workspace(&[("t.rift", &modes::program(&loop_with_test_of(pluses)))]);
        // With `a` a quarter of the largest `I64`, a sum of four or more overflows in
        // the first test; a sum of one would run for 2^62 passes, so it gets a limit.
        let quarter = (i64::MAX, i64::MAX / 4);
        for (n, a) in [(0, 0), (1, 0), (50, 1), (50, -1), quarter, (10, 3)] {
            let limit = (pluses < 4 && (n, a) == quarter).then_some(5_000);
            let o = agree(&ws, "f", &[Value::Int(n), Value::Int(a)], limit);
            assert_eq!(
                modes::by_step_limit(&o),
                limit.is_some(),
                "{pluses}: {n} {a}"
            );
        }
        let whole = agree(&ws, "f", &[Value::Int(40), Value::Int(1)], None);
        for limit in 1..=whole.steps + 1 {
            agree(&ws, "f", &[Value::Int(40), Value::Int(1)], Some(limit));
        }
    }
}

#[test]
fn an_overflow_in_a_loop_through_an_immediate_and_through_a_shift_agrees() {
    for (kind, max) in [("I64", i64::MAX), ("I32", i32::MAX as i64), ("U8", 255)] {
        let src = format!(
            "function climb(start: {kind}, n: I64) -> {kind} {{
  var t = start
  var i = 0
  while i < n {{
    t = t + 100
    i = i + 1
  }}
  return t
}}

function sink(start: {kind}, n: I64) -> {kind} {{
  var t = start
  var i = 0
  while i < n {{
    t = t - 100
    i = i + 1
  }}
  return t
}}

function double(start: {kind}, n: I64) -> {kind} {{
  var t = start
  var i = 0
  while i < n {{
    t = t * 2
    i = i + 1
  }}
  return t
}}
"
        );
        let ws = modes::workspace(&[("t.rift", &modes::program(&src))]);
        let min = if kind == "U8" { 0 } else { -max - 1 };
        // The start, the passes, and whether the run overflows: in the first pass, in
        // the last of two and of five, and not at all.
        let cases = [
            ("climb", max, 1, true),
            ("climb", max - 99, 1, true),
            ("climb", max - 100, 1, false),
            ("climb", max - 150, 2, true),
            ("climb", max - 200, 2, false),
            ("climb", max - 201, 3, true),
            ("climb", max, 0, false),
            ("sink", min, 1, true),
            ("sink", min + 100, 1, false),
            ("sink", min + 150, 2, true),
            ("sink", min + 200, 2, false),
            ("double", max / 2 + 1, 1, true),
            ("double", max / 2, 1, false),
            ("double", max / 4 + 1, 2, true),
            ("double", max / 4, 2, false),
            ("double", max / 32 + 1, 5, true),
            ("double", max / 32, 5, false),
            ("double", 0, 70, false),
        ];
        for (name, start, n, stops) in cases {
            let o = agree(&ws, name, &[Value::Int(start), Value::Int(n)], None);
            let what = format!("{kind} {name}({start}, {n}): {:?}", o.result);
            assert_eq!(o.result.is_err(), stops, "{what}");
        }
        if kind != "U8" {
            for (name, start, n, stops) in [
                ("double", min / 2 - 1, 1, true),
                ("double", min / 2, 1, false),
                ("double", min / 4 - 1, 2, true),
                ("double", min / 4, 2, false),
                // -1 doubled to the smallest number of the kind.
                ("double", -1, if kind == "I64" { 63 } else { 31 }, false),
                ("double", -1, if kind == "I64" { 64 } else { 32 }, true),
            ] {
                let o = agree(&ws, name, &[Value::Int(start), Value::Int(n)], None);
                let what = format!("{kind} {name}({start}, {n}): {:?}", o.result);
                assert_eq!(o.result.is_err(), stops, "{what}");
            }
        }
    }
}

/// `F64` constants kept across a call inside a loop, a caller that holds `F64` values
/// across a call of such a function, and loops whose variables trade places.
const KEPT_AND_PASSED: &str = "function scale(x: F64) -> F64 {
  return x * 0.5
}

function inner(n: I64, x: F64) -> F64 {
  var t = x
  var i = 0
  while i < n {
    t = scale(t) * 1.25 + 0.75
    i = i + 1
  }
  return t
}

function outer(n: I64, x: F64, y: F64) -> F64 {
  const a = x * 3.5
  const b = y - 0.125
  const r = inner(n, y)
  return a + r * 2.5 + x + b
}

function nested_outer(n: I64, x: F64) -> F64 {
  var t = x
  var i = 0
  while i < n {
    t = t * 1.5 + inner(i, t) * 0.25 + 0.75
    i = i + 1
  }
  return t
}

function swap(n: I64, a: I64, b: I64) -> I64 {
  var x = a
  var y = b
  var i = 0
  while i < n {
    const t = x
    x = y
    y = t
    i = i + 1
  }
  return x * 3 + y
}

function rotate(n: I64, a: I64, b: I64, c: I64) -> I64 {
  var x = a
  var y = b
  var z = c
  var i = 0
  while i < n {
    const t = x
    x = y
    y = z
    z = t
    i = i + 1
  }
  return x * 100 + y * 10 + z
}

function swap_floats(n: I64, a: F64, b: F64) -> F64 {
  var x = a
  var y = b
  var i = 0
  while i < n {
    const t = x
    x = y + 0.5
    y = t
    i = i + 1
  }
  return x * 3.0 + y
}

function either(n: I64) -> I64 {
  var x = 1
  var i = 0
  while i < n {
    i = i + 1
    const next = (x * 7 + i) % 1000003
    if i % 2 == 0 {
      x = next
      continue
    }
    x = (x + next) % 1000003
  }
  return x
}

function later(n: I64) -> I64 {
  var x = 1
  var s = 0
  var i = 0
  while i < n {
    const next = (x * 7 + i) % 1000003
    s = (s + x) % 1000003
    x = next
    i = i + 1
  }
  return s * 2 + x
}
";

#[test]
fn f64_constants_kept_across_calls_and_f64_values_held_across_such_calls_agree() {
    let ws = modes::workspace(&[("t.rift", &modes::program(KEPT_AND_PASSED))]);
    for n in [0, 1, 2, 7, 40] {
        for x in [0.0, 1.5, -3.25, 1.0e300, f64::NAN] {
            agree(&ws, "inner", &[Value::Int(n), Value::F64(x)], None);
            agree(&ws, "nested_outer", &[Value::Int(n), Value::F64(x)], None);
            for y in [2.5, -0.0] {
                let args = [Value::Int(n), Value::F64(x), Value::F64(y)];
                agree(&ws, "outer", &args, None);
                agree(&ws, "swap_floats", &args, None);
            }
        }
    }
    let args = [Value::Int(9), Value::F64(1.5)];
    let whole = agree(&ws, "nested_outer", &args, None);
    for limit in 1..=whole.steps + 1 {
        agree(&ws, "nested_outer", &args, Some(limit));
    }
}

#[test]
fn loop_variables_that_trade_places_and_one_read_after_its_next_value_agree() {
    let ws = modes::workspace(&[("t.rift", &modes::program(KEPT_AND_PASSED))]);
    let int = |v: &Outcome| v.result.as_ref().ok().cloned().expect("the run returns");
    for n in 0..7 {
        let o = agree(
            &ws,
            "swap",
            &[Value::Int(n), Value::Int(5), Value::Int(7)],
            None,
        );
        let want = if n % 2 == 0 { 5 * 3 + 7 } else { 7 * 3 + 5 };
        assert_eq!(int(&o), format!("{:?}", Value::Int(want)), "swap {n}");
        let args = [Value::Int(n), Value::Int(1), Value::Int(2), Value::Int(3)];
        let o = agree(&ws, "rotate", &args, None);
        let want = [123, 231, 312][n as usize % 3];
        assert_eq!(int(&o), format!("{:?}", Value::Int(want)), "rotate {n}");
    }
    for n in [0, 1, 2, 3, 10, 101] {
        agree(&ws, "either", &[Value::Int(n)], None);
        agree(&ws, "later", &[Value::Int(n)], None);
    }
    let whole = agree(&ws, "either", &[Value::Int(9)], None);
    for limit in 1..=whole.steps + 1 {
        agree(&ws, "either", &[Value::Int(9)], Some(limit));
    }
}

/// Loops with constants that fit no immediate around a `receive`, a `select`, and a
/// `spawn` with its `wait`: the task leaves its thread's code and comes back.
const SWITCHES: &str = "function produce(c: Channel<I64>, n: I64) -> I64 {
  var i = 0
  while i < n {
    send<I64>(c, i * 500009 % 1000003)
    i = i + 1
  }
  close<I64>(c)
  return n
}

function mixed(x: I64) -> I64 {
  return x * 1000003 % 1000000007
}

function received(n: I64) -> I64 {
  const c = channel<I64>(1)
  const p = spawn produce(c, n)
  var sum = 0
  var weight = 0.0
  var going = true
  while going {
    match receive<I64>(c) {
      Some(v) => {
        sum = (sum * 1000003 + v) % 1000000007
        weight = weight * 0.75 + 1.25
      }
      None => {
        going = false
      }
    }
  }
  return sum + wait<I64>(p) + int_of_f64(weight * 1000.5)
}

function selected(n: I64) -> I64 {
  const c = channel<I64>(1)
  const p = spawn produce(c, n)
  var sum = 0
  var weight = 0.0
  var going = true
  while going {
    select {
      receive<I64>(c) as got => {
        match got {
          Some(v) => {
            sum = (sum * 1000003 + v) % 1000000007
            weight = weight * 0.75 + 1.25
          }
          None => {
            going = false
          }
        }
      }
    }
  }
  return sum + wait<I64>(p) + int_of_f64(weight * 1000.5)
}

function waited(n: I64) -> I64 {
  var sum = 0
  var weight = 0.0
  var i = 0
  while i < n {
    const t = spawn mixed(i)
    sum = (sum * 1000003 + wait<I64>(t)) % 1000000007
    weight = weight * 0.75 + 1.25
    i = i + 1
  }
  return sum + int_of_f64(weight * 1000.5)
}

function main() -> Unit
effects { io }
{
  var n = 0
  while n < 4 {
    print(text_of_int(received(n * 3)))
    print(text_of_int(selected(n * 3)))
    print(text_of_int(waited(n * 3)))
    n = n + 1
  }
}
";

#[test]
fn a_constant_kept_across_a_receive_a_select_and_a_wait_in_a_loop_agrees() {
    let ws = modes::workspace(&[("t.rift", &modes::program(SWITCHES))]);
    let whole = agree(&ws, "main", &[], None);
    assert!(whole.result.is_ok(), "{:?}", whole.result);
    assert_eq!(whole.output.lines().count(), 12, "{}", whole.output);
    // Two tasks live at most: the entry and one producer or one worker.
    for limit in (1..=whole.steps + 1).step_by(7) {
        agree(&ws, "main", &[], Some(limit));
    }
}

#[test]
fn a_loop_with_kept_constants_records_and_replays_the_same_in_every_mode() {
    let src = modes::program(
        "function main() -> Unit
effects { io }
{
  var t = 1
  var w = 0.5
  var i = 0
  while i < 20 {
    t = (t * 1000003 + i * 500009) % 1000000007
    w = w * 0.75 + 1.25
    if i % 4 == 0 {
      print(text_of_int(t) + \" \" + text_of_int(int_of_f64(w * 1000.5)))
    }
    i = i + 1
  }
}
",
    );
    let ws = modes::workspace(&[("t.rift", &src)]);
    let all = [Native::Off, Native::Tir, Native::Typed];
    let recorded: Vec<_> = all.iter().map(|&m| common::owned::record(&ws, m)).collect();
    assert_eq!(recorded[0].1.iter().filter(|&&b| b == b'\n').count(), 5);
    for r in &recorded {
        assert_eq!(
            r, &recorded[0],
            "the traces and outputs of the modes differ"
        );
        for mode in all {
            assert_eq!(common::owned::replay(&ws, mode, &r.0), r.1, "{mode:?}");
        }
    }
}

#[test]
fn every_step_limit_of_the_float_loop_and_of_a_loop_with_no_free_register_agrees() {
    let ws = modes::workspace(&[("t.rift", &modes::program(LOOPS))]);
    let floats = [Value::Int(12), Value::F64(1.5)];
    let calls = [Value::Int(9), Value::Int(5), Value::Int(-7), Value::Int(11)];
    for (name, args) in [("floats", &floats[..]), ("calls", &calls[..])] {
        let whole = agree(&ws, name, args, None);
        assert!(whole.result.is_ok(), "{name}: {:?}", whole.result);
        for limit in 1..=whole.steps + 1 {
            let o = agree(&ws, name, args, Some(limit));
            assert_eq!(o.result.is_err(), limit < whole.steps, "{name} at {limit}");
        }
    }
}

#[test]
fn bounded_remainders_and_their_fallbacks_preserve_stops_at_every_step() {
    for (start, test, term, modulus, stops) in [
        ("0", "< 8", "i * 2", "14", false),
        ("13", "<= 7", "i * 2", "14", false),
        ("13", "<= 8", "i * 2", "14", false),
        ("0", "< 3", "1", "1", false),
        ("0", "< 4", "i", "-3", false),
        ("0", "< 4", "i", "0", true),
        ("0", "< 0", "i", "0", false),
        ("-25", "< 6", "i", "12", false),
        ("0", "< 6", "0 - i", "12", false),
        ("0", "< 4", "i", "9223372036854775807", false),
        (
            "9223372036854775806",
            "< 3",
            "2",
            "9223372036854775807",
            true,
        ),
    ] {
        let src = format!(
            "module t
function go() -> I64 {{
  var acc = {start}
  var i = 0
  while i {test} {{
    acc = (acc + ({term})) % ({modulus})
    i = i + 1
  }}
  return acc
}}"
        );
        let ws = modes::workspace(&[("t.rift", &src)]);
        let full = agree(&ws, "go", &[], None);
        assert_eq!(full.result.is_err(), stops, "{src}");
        for limit in 1..=full.steps {
            agree(&ws, "go", &[], Some(limit));
        }
    }
}

#[test]
fn deferred_sums_keep_byte_errors_intermediate_reads_and_step_limits() {
    let src = modes::program(
        r#"
function weighted(data: Bytes) -> I64 {
  var i = 0
  var a = 29
  var b = 0
  while i <= 5 {
    a = (a + (i + 1) * int_of_u8(data[i])) % 13
    b = (i * 19 + b) % 7
    i = i + 1
  }
  return a * 100 + b
}
function observed() -> I64 {
  var i = 0
  var a = 0
  var trace = 0
  while i < 7 {
    trace = trace * 10 + a
    a = (a + i * 7) % 5
    trace = trace * 10 + a
    i = i + 1
  }
  return trace + a
}
function large() -> I64 {
  var i = 0
  var a = 9223372036854775804
  while i < 2 {
    a = (a + 2) % 5
    i = i + 1
  }
  return a
}
"#,
    );
    let ws = modes::workspace(&[("t.rift", &src)]);
    let bytes = |s| Value::Bytes(rift::value::Bytes::from_slice(s));
    for (name, args, fails) in [
        ("weighted", vec![bytes(&[0, 255, 1, 254, 2, 253])], false),
        ("weighted", vec![bytes(&[0, 255, 3])], true),
        ("observed", vec![], false),
        ("large", vec![], false),
    ] {
        let full = agree(&ws, name, &args, None);
        assert_eq!(full.result.is_err(), fails, "{name}");
        for limit in 1..=full.steps {
            agree(&ws, name, &args, Some(limit));
        }
    }
}

#[test]
fn fixed_series_preserve_counters_steps_and_overflow_sites() {
    let src = modes::program(
        r#"
function exact() -> I64 {
  var total = 7
  var i = 0
  while i < 64 {
    total = total + i
    i += 1
  }
  return total + i
}

function prefix() -> I64 {
  var i = 0
  var total = 11
  while i <= 94 {
    total = ((i + 1) * 3 + total) % 113
    i += 1
  }
  return total * 100 + i
}

function decreasing() -> I64 {
  var i = 0
  var total = 500
  while i < 75 {
    total = total + (i - 80)
    i += 1
  }
  return total
}

function overflow() -> I64 {
  var total = 9223372036854775800
  var i = 0
  while i < 81 {
    total = total + (40 - i)
    i += 1
  }
  return total
}

function product() -> I64 {
  var total = 0
  var i = 0
  while i < 100 {
    total = total + (i * 200000000000000000) * 0
    i += 1
  }
  return total
}

function chunks() -> I64 {
  var total = 0
  var i = 0
  while i < 8213 {
    total = (total + i * 7) % 37
    i += 1
  }
  return total / (i - 8213)
}
"#,
    );
    let ws = modes::workspace(&[("t.rift", &src)]);
    for name in [
        "exact",
        "prefix",
        "decreasing",
        "overflow",
        "product",
        "chunks",
    ] {
        let full = agree(&ws, name, &[], None);
        assert_eq!(
            full.result.is_err(),
            matches!(name, "overflow" | "product" | "chunks"),
            "{name}"
        );
        for limit in 0..=full.steps.min(100) {
            agree(&ws, name, &[], Some(limit));
        }
        if name == "chunks" {
            for limit in [4095, 4096, 4097, 8191, 8192, 8193, 8212, 8213, 8214] {
                agree(&ws, name, &[], Some(limit));
            }
        }
    }
}

#[test]
fn record_sums_preserve_other_fields_overflow_and_every_step_limit() {
    for (start, term, modulus, stops) in [
        ("1", "i", "14", false),
        ("0", "(i * 7 + 3) % 10", "37", false),
        ("1", "3", "13", false),
        ("1", "a.other", "14", false),
        ("-5", "i", "14", false),
        ("0", "1", "0", true),
        ("9223372036854775806", "2", "9223372036854775807", true),
    ] {
        let src = format!("module t
type Account = record {{ other: I64, balance: I64, history: List<I64> }}
function go() -> I64 {{
  var a = Account {{ other: 13, balance: {start}, history: [] }}
  for i in list_range(0, 4) {{
    a = Account {{ ..a, balance: (a.balance + ({term})) % {modulus}, history: list_push(a.history, a.balance) }}
  }}
  return a.balance + a.history[3]
}}");
        let ws = modes::workspace(&[("t.rift", &src)]);
        let full = agree(&ws, "go", &[], None);
        assert_eq!(full.result.is_err(), stops, "{src}");
        for limit in 1..=full.steps {
            agree(&ws, "go", &[], Some(limit));
        }
    }
}

#[test]
fn signed_power_of_two_division_rounds_toward_zero_at_every_shift() {
    for (kind, width, min, max) in [
        ("I32", 32, i32::MIN as i64, i32::MAX as i64),
        ("I64", 64, i64::MIN, i64::MAX),
    ] {
        let mut source = String::from("module t\n");
        for shift in 1..width - 1 {
            let d = 1_i64 << shift;
            source.push_str(&format!(
                "function pair_{shift}(x: {kind}) -> List<{kind}> {{ return [x / {d}, x % {d}] }}\n"
            ));
        }
        let ws = modes::workspace(&[("t.rift", &source)]);
        for shift in 1..width - 1 {
            let d = 1_i64 << shift;
            for x in [
                min,
                min + 1,
                -d - 1,
                -d,
                -d + 1,
                -1,
                0,
                1,
                d - 1,
                d,
                d + 1,
                max,
            ] {
                let out = agree(&ws, &format!("pair_{shift}"), &[Value::Int(x)], None);
                let expected =
                    Value::List([Value::Int(x / d), Value::Int(x % d)].into_iter().collect());
                assert_eq!(out.result.unwrap(), format!("{expected:?}"));
            }
        }
    }
}

#[test]
fn signed_constant_remainders_agree_at_multiples_and_limits() {
    let mut source = String::from("module t\n");
    let divisors = [
        3,
        5,
        7,
        10,
        127,
        257,
        1000,
        65537,
        1000000007,
        2147483647,
        4294967297,
        (1_i64 << 62) + 1,
        i64::MAX,
    ];
    for d in divisors {
        source.push_str(&format!(
            "function rem_{d}(x: I64) -> I64 {{ return x % {d} }}\n"
        ));
    }
    let ws = modes::workspace(&[("t.rift", &source)]);
    for d in divisors {
        for exact in [
            -d,
            0,
            d,
            i64::MIN / d * d,
            i64::MAX / d * d,
            i64::MIN,
            i64::MAX,
        ] {
            for x in [exact.saturating_sub(1), exact, exact.saturating_add(1)] {
                let out = agree(&ws, &format!("rem_{d}"), &[Value::Int(x)], None);
                assert!(out.result.is_ok());
            }
        }
    }
}

#[test]
fn constant_returns_on_a_zero_or_a_case_keep_the_call_steps() {
    let src = "module t
type Chain = union { Link(Chain), End }
function chain(n: I64) -> Chain {
  if n == 0 { return Chain.End }
  return Chain.Link(chain(n - 1))
}
function length(c: Chain) -> I64 {
  match c {
    Chain.End => return 0
    Chain.Link(tail) => return 1 + length(tail)
  }
}
function empty(c: Chain) -> Bool {
  match c {
    Chain.End => return true
    Chain.Link(_) => return false
  }
}
function go(n: I64) -> I64 {
  const c = chain(n)
  if empty(c) { return 42 }
  return length(c)
}";
    let ws = modes::workspace(&[("t.rift", src)]);
    for n in [0, 1, 9] {
        let args = [Value::Int(n)];
        let full = agree(&ws, "go", &args, None);
        assert!(full.result.is_ok());
        for limit in 0..=full.steps {
            agree(&ws, "go", &args, Some(limit));
        }
    }
}

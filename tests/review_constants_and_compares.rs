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

/// Runs `t.name` with `args` in the three modes and checks that the runs agree. On a
/// platform with machine code, checks that the `typed` run ran it.
fn agree(ws: &Workspace, name: &str, args: &[Value], max_steps: Option<u64>) -> Outcome {
    let entry = ws.lookup("t", name).expect("the program defines the entry");
    let what = format!("t.{name}({args:?}) at {max_steps:?}");
    let (off, _) = modes::run_entry(ws, entry, args.to_vec(), Native::Off, max_steps);
    let (tir, _) = modes::run_entry(ws, entry, args.to_vec(), Native::Tir, max_steps);
    let (typed, stats) = modes::run_entry(ws, entry, args.to_vec(), Native::Typed, max_steps);
    assert_eq!(off, typed, "`off` and `typed` differ: {what}");
    assert_eq!(tir, typed, "`tir` and `typed` differ: {what}");
    if cfg!(all(target_arch = "aarch64", target_os = "macos")) {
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
const WITH_CONSTANT: [(&str, &str, bool); 19] = [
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

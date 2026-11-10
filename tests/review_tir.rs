//! Number functions run in the typed interpreter (plan 040): each program runs in the
//! bytecode interpreter only (`off`) and with number functions in the typed interpreter
//! (`tir`). The two runs must print the same output, end the same way with the same
//! error message and frames, and count the same steps.

mod common;

use common::*;
use rift::check::SymbolId;
use rift::host::LiveHost;
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Limits, Native, Trap};

/// Where a run stopped: the message and each frame's function, line, and column.
#[derive(Debug, PartialEq)]
struct Failure {
    message: String,
    frames: Vec<(String, Option<(u32, u32)>)>,
    omitted: usize,
}

/// What a program printed, how it ended, and how many steps it counted.
#[derive(Debug, PartialEq)]
struct Outcome {
    output: String,
    result: Result<String, Failure>,
    steps: u64,
}

fn program(body: &str) -> String {
    format!("module t\n\n{body}")
}

fn workspace(files: &[(&str, &str)]) -> Workspace {
    let ws = build(files);
    let found: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(found.is_empty(), "the program has errors: {found:#?}");
    ws
}

fn failure(ws: &Workspace, trap: Trap) -> Failure {
    Failure {
        message: trap.message,
        frames: trap
            .frames
            .iter()
            .map(|&(id, span)| {
                let at = ws.locate_span(id, span).map(|at| (at.line, at.col));
                (ws.qualified_name(id), at)
            })
            .collect(),
        omitted: trap.omitted,
    }
}

/// Runs `entry` with `args` once with printed output collected. Also returns how many
/// calls went to the typed interpreter.
fn run_entry(
    ws: &Workspace,
    entry: SymbolId,
    args: Vec<Value>,
    native: Native,
    max_steps: Option<u64>,
) -> (Outcome, u64) {
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let limits = Limits { max_steps, native };
    let (result, stats) = vm::run_with_stats(ws, entry, args, &mut host, limits);
    drop(host);
    let result = match result {
        Ok(v) => Ok(format!("{v:?}")),
        Err(trap) => Err(failure(ws, trap)),
    };
    let outcome = Outcome {
        output: String::from_utf8(out).unwrap(),
        result,
        steps: stats.steps,
    };
    (outcome, stats.typed_entries)
}

/// Runs `entry` with `args` in both modes and checks that the runs agree. Returns the
/// outcome and how many calls went to the typed interpreter.
fn agree_counted(
    ws: &Workspace,
    entry: SymbolId,
    args: &[Value],
    max_steps: Option<u64>,
    what: &str,
) -> (Outcome, u64) {
    let (bytecode, none) = run_entry(ws, entry, args.to_vec(), Native::Off, max_steps);
    assert_eq!(none, 0, "the bytecode run entered the typed interpreter");
    let (typed, entries) = run_entry(ws, entry, args.to_vec(), Native::Tir, max_steps);
    assert_eq!(bytecode, typed, "the runs differ: {what}");
    (bytecode, entries)
}

/// Runs `t.name` with `args` in both modes, checks that the runs agree and that the
/// typed interpreter ran, and returns the outcome.
fn agree_entry(ws: &Workspace, name: &str, args: &[Value], max_steps: Option<u64>) -> Outcome {
    let entry = ws.lookup("t", name).expect("the program defines the entry");
    let what = format!("t.{name}({args:?})");
    let (o, entries) = agree_counted(ws, entry, args, max_steps, &what);
    assert!(entries > 0, "no call went to the typed interpreter: {what}");
    o
}

/// Runs the program's `main` in both modes and checks that the runs agree.
fn agree_ws(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    agree_main(ws, max_steps, what).0
}

/// Like `agree_ws`, and also returns how many calls went to the typed interpreter.
fn agree_main(ws: &Workspace, max_steps: Option<u64>, what: &str) -> (Outcome, u64) {
    let entry = vm::find_entry(ws, None).expect("the program has a main");
    agree_counted(ws, entry, &[], max_steps, what)
}

/// Runs `src` in both modes and checks that the runs agree and that the typed
/// interpreter ran.
fn agree(src: &str, max_steps: Option<u64>) -> Outcome {
    let (o, entries) = agree_main(&workspace(&[("t.rift", src)]), max_steps, src);
    assert!(entries > 0, "no call went to the typed interpreter: {src}");
    o
}

fn message(o: &Outcome) -> &str {
    &o.result
        .as_ref()
        .expect_err("the run stops with an error")
        .message
}

fn frame_names(o: &Outcome) -> Vec<&str> {
    o.result
        .as_ref()
        .expect_err("the run stops with an error")
        .frames
        .iter()
        .map(|f| f.0.as_str())
        .collect()
}

fn manifest(rel: &str) -> String {
    format!("{}/{rel}", env!("CARGO_MANIFEST_DIR"))
}

const FIB: &str = "function fib(n: I64) -> I64 {
  if n < 2 {
    return n
  }
  return fib(n - 1) + fib(n - 2)
}
";

#[test]
fn fib_agrees() {
    let src = program(&format!(
        "{FIB}
function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(fib(20)))
}}
"
    ));
    let o = agree(&src, None);
    assert_eq!(o.output, "6765\n");
}

#[test]
fn mutual_recursion_agrees() {
    let src = program(
        "function is_even(n: I64) -> Bool {
  if n == 0 {
    return true
  }
  return is_odd(n - 1)
}

function is_odd(n: I64) -> Bool {
  if n == 0 {
    return false
  }
  return is_even(n - 1)
}

function main() -> Unit
effects { io }
{
  var i = 0
  while i < 12 {
    if is_even(i) {
      print(\"even\")
    } else {
      print(\"odd\")
    }
    i = i + 1
  }
}
",
    );
    let o = agree(&src, None);
    assert_eq!(o.output.lines().count(), 12);
    assert!(o.output.starts_with("even\nodd\n"));
}

#[test]
fn a_loop_with_break_and_continue_and_nested_loops_agrees() {
    let src = program(
        "function walk(n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    i = i + 1
    if i % 3 == 0 {
      continue
    }
    if total > 1000 {
      break
    }
    var j = 0
    var inner = 0.5
    while j < i {
      j = j + 1
      if j == 4 {
        continue
      }
      if j > 6 {
        break
      }
      inner = inner * 1.5
      total = total + j
    }
    if inner > 2.0 {
      total = total + 1
    }
  }
  return total * 10 + i
}

function main() -> Unit
effects { io }
{
  print(text_of_int(walk(0)))
  print(text_of_int(walk(5)))
  print(text_of_int(walk(40)))
  print(text_of_int(walk(1000)))
}
",
    );
    let o = agree(&src, None);
    assert_eq!(o.output.lines().count(), 4);
}

#[test]
fn if_expressions_agree() {
    let src = program(
        "function pick(a: I64, b: I64, f: F64) -> I64 {
  const m = if a < b { a } else { b }
  const g = if f > 0.5 { f * 2.0 } else { 0.0 - f }
  const nested = if a > 0 { if b > 0 { 1 } else { 2 } } else { 3 }
  if g > 1.0 {
    return m + nested
  }
  return m - nested
}

function main() -> Unit
effects { io }
{
  print(text_of_int(pick(1, 2, 0.75)))
  print(text_of_int(pick(5, -2, 0.25)))
  print(text_of_int(pick(-5, 2, 3.0)))
}
",
    );
    let o = agree(&src, None);
    assert_eq!(o.output, "2\n-4\n-2\n");
}

#[test]
fn and_and_or_skip_a_right_side_that_would_stop_the_program() {
    let src = program(
        "function safe(a: I64, b: I64) -> Bool {
  return b != 0 && a / b > 1
}

function either(a: I64, b: I64) -> Bool {
  return b == 0 || a / b > 1
}

function both(a: I64, b: I64) -> I64 {
  if (b != 0 && a % b == 0) || a == 7 {
    return 1
  }
  return 0
}

function main() -> Unit
effects { io }
{
  if safe(6, 0) {
    print(\"a\")
  }
  if safe(6, 2) {
    print(\"b\")
  }
  if either(6, 0) {
    print(\"c\")
  }
  if either(6, 6) {
    print(\"d\")
  }
  print(text_of_int(both(7, 0) + both(8, 4) + both(9, 0)))
  if either(6, 1) && safe(1, 0) {
    print(\"e\")
  }
  if safe(5, 0) || either(5, 0) {
    print(\"f\")
  }
}
",
    );
    let o = agree(&src, None);
    assert_eq!(o.output, "b\nc\n2\nf\n");
}

/// The integer kinds, how a test passes a value of each, and interesting values.
fn int_kinds() -> Vec<(&'static str, Vec<i64>)> {
    vec![
        (
            "I32",
            vec![
                0,
                1,
                -1,
                2,
                7,
                i32::MAX as i64,
                i32::MAX as i64 - 1,
                i32::MIN as i64,
                i32::MIN as i64 + 1,
                46341,
            ],
        ),
        (
            "I64",
            vec![
                0,
                1,
                -1,
                2,
                7,
                i64::MAX,
                i64::MAX - 1,
                i64::MIN,
                i64::MIN + 1,
                3_037_000_500,
            ],
        ),
        ("U8", vec![0, 1, 2, 7, 15, 16, 127, 128, 254, 255]),
        (
            "U32",
            vec![
                0,
                1,
                2,
                7,
                65_535,
                65_536,
                u32::MAX as i64,
                u32::MAX as i64 - 1,
            ],
        ),
        // A `U64` is passed as its bit pattern.
        (
            "U64",
            vec![
                0,
                1,
                2,
                7,
                1 << 32,
                i64::MAX,
                i64::MIN,
                -1,
                -2,
                4_294_967_296,
            ],
        ),
    ]
}

/// A program with one function per operator for each integer kind, and an entry for
/// each that calls it, so the entry runs as bytecode and the operator in the typed
/// interpreter.
fn int_program() -> String {
    let mut src = String::new();
    for (k, _) in int_kinds() {
        let n = k.to_lowercase();
        for (name, op) in [
            ("add", "+"),
            ("sub", "-"),
            ("mul", "*"),
            ("div", "/"),
            ("rem", "%"),
        ] {
            src.push_str(&format!(
                "function {name}_{n}(a: {k}, b: {k}) -> {k} {{\n  return a {op} b\n}}\n\n\
                 function probe_{name}_{n}(a: {k}, b: {k}) -> {k} {{\n  return {name}_{n}(a, b)\n}}\n\n"
            ));
        }
        for (name, op) in [
            ("lt", "<"),
            ("le", "<="),
            ("gt", ">"),
            ("ge", ">="),
            ("eq", "=="),
            ("ne", "!="),
        ] {
            src.push_str(&format!(
                "function {name}_{n}(a: {k}, b: {k}) -> Bool {{\n  return a {op} b\n}}\n\n\
                 function probe_{name}_{n}(a: {k}, b: {k}) -> Bool {{\n  return {name}_{n}(a, b)\n}}\n\n"
            ));
        }
        // Unary `-` applies to the signed kinds only.
        if k.starts_with('I') {
            src.push_str(&format!(
                "function neg_{n}(a: {k}) -> {k} {{\n  return -a\n}}\n\n\
                 function probe_neg_{n}(a: {k}) -> {k} {{\n  return neg_{n}(a)\n}}\n\n"
            ));
        }
    }
    program(&src)
}

#[test]
fn every_integer_kind_agrees_on_every_operator_at_its_limits() {
    let ws = workspace(&[("t.rift", &int_program())]);
    let mut errors = std::collections::BTreeSet::new();
    for (k, values) in int_kinds() {
        for &a in &values {
            for name in [
                "add", "sub", "mul", "div", "rem", "lt", "le", "gt", "ge", "eq", "ne",
            ] {
                for &b in &values {
                    let args = [Value::Int(a), Value::Int(b)];
                    let o = agree_entry(
                        &ws,
                        &format!("probe_{name}_{}", k.to_lowercase()),
                        &args,
                        None,
                    );
                    if let Err(f) = &o.result {
                        assert_eq!(f.frames.len(), 2, "{name} {k} ({a}, {b})");
                        errors.insert(f.message.clone());
                    }
                }
            }
            if k.starts_with('I') {
                let o = agree_entry(
                    &ws,
                    &format!("probe_neg_{}", k.to_lowercase()),
                    &[Value::Int(a)],
                    None,
                );
                if let Err(f) = &o.result {
                    errors.insert(f.message.clone());
                }
            }
        }
    }
    // Each kind overflows on each operator, and every kind divides by zero.
    assert!(errors.contains("division by zero"), "{errors:#?}");
    for k in ["I32", "I64", "U8", "U32", "U64"] {
        for sym in ["+", "-", "*"] {
            let m = format!("integer overflow: the result of `{sym}` does not fit in {k}");
            assert!(errors.contains(&m), "{m}: {errors:#?}");
        }
    }
    for k in ["I32", "I64"] {
        for sym in ["/", "%"] {
            let m = format!("integer overflow: the result of `{sym}` does not fit in {k}");
            assert!(errors.contains(&m), "{m}: {errors:#?}");
        }
    }
}

const F64_PROGRAM: &str = "function add(a: F64, b: F64) -> F64 {
  return a + b
}

function sub(a: F64, b: F64) -> F64 {
  return a - b
}

function mul(a: F64, b: F64) -> F64 {
  return a * b
}

function div(a: F64, b: F64) -> F64 {
  return a / b
}

function rem(a: F64, b: F64) -> F64 {
  return a % b
}

function neg(a: F64) -> F64 {
  return -a
}

function relations(x: F64, y: F64) -> I64 {
  var n = 0
  if x < y {
    n = n + 1
  }
  if x <= y {
    n = n + 2
  }
  if x > y {
    n = n + 4
  }
  if x >= y {
    n = n + 8
  }
  if x == y {
    n = n + 16
  }
  if x != y {
    n = n + 32
  }
  const lt = x < y
  const eq = x == y
  const ne = x != y
  if lt == eq {
    n = n + 64
  }
  if !ne {
    n = n + 128
  }
  return n
}

function builtins(x: F64) -> F64 {
  return f64_round(x) + f64_floor(x) * 2.0 + f64_ceil(x) * 4.0 + f64_abs(x) * 8.0 + f64_sqrt(x) * 16.0
}

function to_int(x: F64) -> I64 {
  return int_of_f64(x)
}

function of_int(n: I64) -> F64 {
  return f64_of_int(n)
}

function probe2(which: I64, a: F64, b: F64) -> F64 {
  if which == 0 {
    return add(a, b)
  }
  if which == 1 {
    return sub(a, b)
  }
  if which == 2 {
    return mul(a, b)
  }
  if which == 3 {
    return div(a, b)
  }
  return rem(a, b)
}

function probe_neg(a: F64) -> F64 {
  return neg(a)
}

function probe_relations(a: F64, b: F64) -> I64 {
  return relations(a, b)
}

function probe_builtins(a: F64) -> F64 {
  return builtins(a)
}

function probe_to_int(a: F64) -> I64 {
  return to_int(a)
}

function probe_of_int(n: I64) -> F64 {
  return of_int(n)
}
";

#[test]
fn f64_agrees_on_nan_infinities_and_negative_zero() {
    let ws = workspace(&[("t.rift", &program(F64_PROGRAM))]);
    let values = [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        0.0,
        -0.0,
        1.0,
        -1.5,
        2.5,
        9.223_372_036_854_775e18,
        i64::MIN as f64,
        i64::MAX as f64,
        f64::MAX,
        f64::MIN_POSITIVE,
    ];
    let mut relations = Vec::new();
    for &a in &values {
        for &b in &values {
            for which in 0..5 {
                let args = [Value::Int(which), Value::F64(a), Value::F64(b)];
                agree_entry(&ws, "probe2", &args, None);
            }
            let o = agree_entry(
                &ws,
                "probe_relations",
                &[Value::F64(a), Value::F64(b)],
                None,
            );
            relations.push(o.result.unwrap());
        }
        agree_entry(&ws, "probe_neg", &[Value::F64(a)], None);
        agree_entry(&ws, "probe_builtins", &[Value::F64(a)], None);
        agree_entry(&ws, "probe_to_int", &[Value::F64(a)], None);
    }
    // NaN against anything: every relation is false except `!=`.
    assert_eq!(relations[0], "Int(96)");
    for n in [0, 1, -1, i64::MAX, i64::MIN, 1 << 53] {
        agree_entry(&ws, "probe_of_int", &[Value::Int(n)], None);
    }
    let o = agree_entry(&ws, "probe_to_int", &[Value::F64(f64::NAN)], None);
    assert_eq!(message(&o), "int_of_f64: NaN does not fit in I64");
    assert_eq!(frame_names(&o), ["t.to_int", "t.probe_to_int"]);
}

#[test]
fn bool_and_unit_values_agree() {
    let src = program(
        "function same(a: Bool, b: Bool) -> Bool {
  return a == b && !(a != b)
}

function units(u: Unit) -> Unit {
  const v = ()
  if u == v {
    return ()
  }
  return u
}

function nothing() -> Unit {
  const x = 1
}

function main() -> Unit
effects { io }
{
  if same(true, true) && !same(true, false) {
    print(\"same\")
  }
  units(())
  nothing()
  print(\"done\")
}
",
    );
    let o = agree(&src, None);
    assert_eq!(o.output, "same\ndone\n");
}

const CONTRACTS: &str = "function root(n: I64) -> I64
requires n >= 0
requires n < 1000000
{
  var r = 0
  while (r + 1) * (r + 1) <= n {
    r = r + 1
  }
  return r
}

function sign(n: I64) -> I64
ensures result >= 0 - 1 && result <= 1
ensures n != 13
{
  if n > 0 {
    if n == 7 {
      return 2
    }
    return 1
  }
  if n == 0 - 7 {
    return 0 - 2
  }
  if n == 0 {
    return 0
  }
  return 0 - 1
}

function step(x: F64) -> F64
ensures result > x
{
  return x + 1.0
}

function probe_root(n: I64) -> I64 {
  return root(n)
}

function probe_sign(n: I64) -> I64 {
  return sign(n)
}

function probe_step(x: F64) -> F64 {
  return step(x)
}
";

#[test]
fn requires_and_ensures_agree() {
    let ws = workspace(&[("t.rift", &program(CONTRACTS))]);
    let o = agree_entry(&ws, "probe_root", &[Value::Int(17)], None);
    assert_eq!(o.result, Ok("Int(4)".into()));
    let o = agree_entry(&ws, "probe_root", &[Value::Int(-1)], None);
    assert_eq!(message(&o), "`requires n >= 0` failed");
    assert_eq!(frame_names(&o), ["t.root", "t.probe_root"]);
    let o = agree_entry(&ws, "probe_root", &[Value::Int(1_000_000)], None);
    assert_eq!(message(&o), "`requires n < 1000000` failed");
    // `ensures` fails at each of several returns.
    for n in [7, -7] {
        let o = agree_entry(&ws, "probe_sign", &[Value::Int(n)], None);
        assert_eq!(
            message(&o),
            "`ensures result >= 0 - 1 && result <= 1` failed",
            "{n}"
        );
    }
    let o = agree_entry(&ws, "probe_sign", &[Value::Int(13)], None);
    assert_eq!(message(&o), "`ensures n != 13` failed");
    for n in [5, 0, -5] {
        let o = agree_entry(&ws, "probe_sign", &[Value::Int(n)], None);
        assert!(o.result.is_ok(), "{n}");
    }
    let o = agree_entry(&ws, "probe_step", &[Value::F64(1.5)], None);
    assert_eq!(o.result, Ok("F64(2.5)".into()));
    let o = agree_entry(&ws, "probe_step", &[Value::F64(f64::NAN)], None);
    assert_eq!(message(&o), "`ensures result > x` failed");
    let o = agree_entry(&ws, "probe_step", &[Value::F64(f64::INFINITY)], None);
    assert_eq!(message(&o), "`ensures result > x` failed");
}

/// `main`, `first`, and `second` run as bytecode (`first` uses text). `n1` to `n5` are
/// number functions; `n5` divides by zero.
const FIVE_DEEP: &str = "function n5(x: I64) -> I64 {
  return 100 / (x - 5)
}

function n4(x: I64) -> I64 {
  return n5(x + 1) + 1
}

function n3(x: I64) -> I64 {
  const y = n4(x + 1)
  return y
}

function n2(x: I64) -> I64 {
  var i = 0
  var s = 0
  while i < 2 {
    s = s + n3(x + 1)
    i = i + 1
  }
  return s
}

function n1(x: I64) -> I64 {
  return n2(x + 1) * 2
}

function second(x: I64) -> I64 {
  const label = \"second\"
  return n1(x) + text_length(label)
}

function first(x: I64) -> I64 {
  return second(x)
}

function main() -> Unit
effects { io }
{
  print(text_of_int(first(0)))
  print(text_of_int(first(1)))
}
";

#[test]
fn an_error_five_number_calls_deep_under_three_bytecode_frames_has_the_whole_call_stack() {
    let o = agree(&program(FIVE_DEEP), None);
    assert_eq!(o.output.lines().count(), 1);
    assert_eq!(message(&o), "division by zero");
    assert_eq!(
        frame_names(&o),
        [
            "t.n5", "t.n4", "t.n3", "t.n2", "t.n1", "t.second", "t.first", "t.main"
        ]
    );
}

fn recursion(depth: u32) -> String {
    program(&format!(
        "function down(n: I64) -> I64
{{
  if n == 0 {{
    return 0
  }}
  return down(n - 1) + 1
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(down({depth})))
}}
"
    ))
}

#[test]
fn recursion_99_000_deep_agrees() {
    let o = agree(&recursion(99_000), None);
    assert_eq!(o.output, "99000\n");
    assert_eq!(o.steps, 99_003);
}

#[test]
fn recursion_200_000_deep_stops_with_the_same_forty_frames() {
    let o = agree(&recursion(200_000), None);
    assert_eq!(message(&o), "stack overflow: more than 100000 nested calls");
    let f = o.result.as_ref().unwrap_err();
    assert_eq!(f.frames.len(), 40);
    assert_eq!(f.omitted, 100_000 - 40);
    assert_eq!(f.frames[39].0, "t.main");
}

/// Bytecode and number functions call each other: loops, recursion, a prelude
/// function written in Rift, a built-in, and function values.
const MIXED: &str = "function sum_to(x: I64) -> I64
{
  var s = 0
  var i = 0
  while i < x {
    s = s + i
    i = i + 1
  }
  return s
}

function tri(n: I64) -> I64 {
  if n <= 0 {
    return 0
  }
  return n + tri(n - 1)
}

function norm(x: F64, y: F64) -> F64 {
  return f64_sqrt(x * x + y * y)
}

function twice(f: fn(I64) -> I64, x: I64) -> I64
{
  return f(f(x))
}

function main() -> Unit
effects { io }
{
  var t = 0
  var j = 0
  while j < 6 {
    const k = j
    t = t + sum_to(j) + twice(fn(y: I64) -> I64 { return y + k }, j) + twice(tri, j % 3)
    t = t + int_max(int_abs(0 - j), 3)
    j = j + 1
  }
  const doubled = list_map<I64, I64>([t, j], tri)
  print(text_of_int(doubled[0] + doubled[1]))
  print(text_of_f64(norm(3.0, 4.0)))
}
";

#[test]
fn every_step_limit_from_1_to_300_agrees_on_mixed_code() {
    let ws = workspace(&[("t.rift", &program(MIXED))]);
    let o = agree_ws(&ws, None, "no step limit");
    assert_eq!(o.result, Ok("Unit".into()));
    let mut stopped = 0;
    for limit in 1..=300 {
        let o = agree_ws(&ws, Some(limit), &format!("step limit {limit}"));
        if o.result.is_err() {
            stopped += 1;
        }
    }
    assert!(o.steps > 200 && o.steps < 300, "{} steps", o.steps);
    // A limit stops the run when the run counts more steps than the limit.
    assert_eq!(stopped, o.steps - 1);
}

#[test]
fn a_number_function_passed_as_a_function_value_to_list_map_agrees() {
    let src = program(
        "function inverse(x: I64) -> I64 {
  return 100 / x
}

function main() -> Unit
effects { io }
{
  const a = list_map<I64, I64>([1, 2, 4], inverse)
  print(text_of_int(a[0] + a[1] + a[2]))
  const b = list_map<I64, I64>([5, 0, 3], inverse)
  print(text_of_int(b[0]))
}
",
    );
    let o = agree(&src, None);
    assert_eq!(o.output, "175\n");
    assert_eq!(message(&o), "division by zero");
    let names = frame_names(&o);
    assert_eq!(names.len(), 3, "{names:?}");
    assert_eq!(names[0], "t.inverse");
    assert!(names[1].ends_with("list_map"), "{names:?}");
    assert_eq!(names[2], "t.main");
}

#[test]
fn generated_number_functions_agree() {
    let mut rng = numbers::Rng(numbers::SEED);
    let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
    let (mut functions, mut qualify, mut called, mut typed) = (0, 0, 0, 0);
    for n in 0..2000 {
        let (src, count, next) = numbers::generated_function_program(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        functions += count;
        for id in 0..ws.headers.len() as SymbolId {
            if ws.qualified_name(id).starts_with("t.final_")
                && rift::tir::qualifies(&ws, id).is_ok()
            {
                qualify += 1;
            }
        }
        let (o, entries) = agree_main(&ws, Some(5000), &format!("program {n}:\n{src}"));
        typed += entries;
        // `main` calls the functions in order and stops at the first error.
        called += match &o.result {
            Ok(_) => count,
            Err(_) => o.output.lines().count() + 1,
        } as u64;
        match &o.result {
            Ok(_) => normal += 1,
            Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
            Err(_) => by_error += 1,
        }
    }
    println!(
        "functions: {functions}, number functions: {qualify}; calls: {called}, in the typed interpreter: {typed}"
    );
    println!("ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}");
    assert!(normal >= 100 && by_limit >= 100 && by_error >= 100);
    // Every generated function is a number function, and every call runs it typed.
    assert_eq!(qualify, functions);
    assert_eq!(typed, called);
}

#[test]
fn editing_a_callee_so_that_a_caller_stops_qualifying_keeps_the_next_run_right() {
    let src = program(
        "function helper(n: I64) -> I64 {
  return n + 1
}

function caller(n: I64) -> I64 {
  return helper(n) * 2
}

function main() -> Unit
effects { io }
{
  print(text_of_int(caller(41)))
}
",
    );
    let mut ws = workspace(&[("t.rift", &src)]);
    let (o, entries) = agree_main(&ws, None, "before the edit");
    assert_eq!(o.output, "84\n");
    assert_eq!(entries, 1);
    let helper = ws.lookup("t", "helper").unwrap();
    // The signature stays, so the caller's bytecode stays; the body now uses text.
    let text = ws.def_text(helper).replace(
        "return n + 1",
        "const s = text_of_int(n)\n  return text_length(s)",
    );
    ws.replace_def(helper, text);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let (o, entries) = agree_main(&ws, None, "after the edit");
    assert_eq!(o.output, "4\n");
    // `caller` calls a function that uses text, so it runs as bytecode.
    assert_eq!(entries, 0);
    let caller = ws.lookup("t", "caller").unwrap();
    let reason = rift::tir::qualifies(&ws, caller).unwrap_err();
    assert!(reason.contains("t.helper"), "{reason}");
    let text = ws.def_text(helper).replace(
        "const s = text_of_int(n)\n  return text_length(s)",
        "return n - 1",
    );
    ws.replace_def(helper, text);
    let (o, entries) = agree_main(&ws, None, "after the second edit");
    assert_eq!(o.output, "80\n");
    assert_eq!(entries, 1);
}

#[test]
fn an_overflow_in_x_equals_x_plus_a_negative_literal_reports_x() {
    // The bytecode runs `x = x + -k` as one instruction whose error points at `x`.
    let src = program(
        "function down(n: I64) -> I64 {
  var x = n
  x = x + -1
  x = (x + (-9223372036854775807))
  var y = x + -1
  return y
}

function main() -> Unit
effects { io }
{
  print(text_of_int(down(5)))
  print(text_of_int(down(0 - 9223372036854775807 + 10)))
}
",
    );
    let o = agree(&src, None);
    assert_eq!(o.output, "-9223372036854775804\n");
    let f = o.result.as_ref().unwrap_err();
    assert_eq!(f.frames[0], ("t.down".to_string(), Some((6, 8))));
}

#[test]
fn every_benchmark_program_agrees() {
    for name in [
        "fib", "json", "loop", "nbody", "records", "sieve", "sort", "strings", "trees", "wordfreq",
    ] {
        let path = manifest(&format!("bench/lang/rift/{name}.rift"));
        let text = std::fs::read_to_string(&path).unwrap();
        let ws = workspace(&[(&format!("{name}.rift"), &text)]);
        let o = agree_ws(&ws, None, &path);
        assert_eq!(o.result, Ok("Unit".into()), "{name}");
        assert!(!o.output.is_empty(), "{name} printed nothing");
    }
}

/// The typed form of `t.name`, printed.
fn printed(ws: &Workspace, name: &str) -> String {
    let id = ws
        .lookup("t", name)
        .expect("the program defines the function");
    ws.typed(id)
        .expect("the function is a number function")
        .to_string()
}

const COUNT: &str = "function count(n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    if i % 3 == 0 {
      i = i + 1
      continue
    }
    total = total + i
    i = i + 1
  }
  return total
}
";

#[test]
fn the_printed_form_of_fib_stays_the_same() {
    let ws = workspace(&[("t.rift", &program(FIB))]);
    assert_eq!(
        printed(&ws, "fib"),
        "func t.fib(v0: I64) -> I64
b0:
  v1 = const 2                  ; 2:10
  v2 = lt.I64 v0, v1            ; 2:6
  branch v2, b1(), b2()
b1:
  return v0
b2:
  v3 = const 1                  ; 5:18
  v4 = sub.I64 v0, v3           ; 5:14
  step                          ; 5:10
  v5 = call t.fib(v4)           ; 5:10
  v6 = const 2                  ; 5:31
  v7 = sub.I64 v0, v6           ; 5:27
  step                          ; 5:23
  v8 = call t.fib(v7)           ; 5:23
  v9 = add.I64 v5, v8           ; 5:10
  return v9
"
    );
}

#[test]
fn the_printed_form_of_a_loop_with_a_var_stays_the_same() {
    let ws = workspace(&[("t.rift", &program(COUNT))]);
    assert_eq!(
        printed(&ws, "count"),
        "func t.count(v0: I64) -> I64
b0:
  v1 = const 0                  ; 2:15
  v2 = const 0                  ; 3:11
  jump b1(v1, v2)
b1(v3: I64, v4: I64):
  v5 = lt.I64 v4, v0            ; 4:9
  branch v5, b2(), b5()
b2:
  v6 = const 3                  ; 5:12
  v7 = rem.I64 v4, v6           ; 5:8
  v8 = const 0                  ; 5:17
  v9 = eq.I64 v7, v8            ; 5:8
  branch v9, b3(), b4()
b3:
  v10 = const 1                 ; 6:15
  v11 = add.I64 v4, v10         ; 6:11
  step                          ; 7:7
  jump b1(v3, v11)
b4:
  v12 = add.I64 v3, v4          ; 9:13
  v13 = const 1                 ; 10:13
  v14 = add.I64 v4, v13         ; 10:9
  step                          ; 4:9
  jump b1(v12, v14)
b5:
  return v3
"
    );
}

#[test]
fn the_printed_form_shows_contracts_and_their_messages() {
    let ws = workspace(&[("t.rift", &program(CONTRACTS))]);
    let root = printed(&ws, "root");
    assert!(
        root.contains("check v2, \"`requires n >= 0` failed\" ; 2:10\n"),
        "{root}"
    );
    let sign = printed(&ws, "sign");
    // Every return of `sign` goes to one block that runs the `ensures` checks.
    assert_eq!(sign.matches("return").count(), 1, "{sign}");
    assert!(
        sign.contains("check v29, \"`ensures n != 13` failed\" ; 3:9\n"),
        "{sign}"
    );
}

/// The `.rift` files of a directory, or the one file, as workspace inputs.
fn sources(path: &str) -> Vec<(String, String)> {
    let p = std::path::Path::new(path);
    let mut files: Vec<_> = if p.is_dir() {
        std::fs::read_dir(p)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|f| f.extension().is_some_and(|x| x == "rift"))
            .collect()
    } else {
        vec![p.to_path_buf()]
    };
    files.sort();
    files
        .into_iter()
        .map(|f| {
            let name = f.file_name().unwrap().to_str().unwrap().to_string();
            (name, std::fs::read_to_string(&f).unwrap())
        })
        .collect()
}

/// Lowers every function of `ws` with a body; lowering checks each result with
/// `verify`. Returns the qualified names of the functions that run in the typed
/// interpreter, and how many functions there are, for the modules `keep` accepts.
fn lower_all(ws: &Workspace, keep: &dyn Fn(&str) -> bool) -> (Vec<String>, usize) {
    let mut qualify = Vec::new();
    let mut total = 0;
    for id in 0..ws.headers.len() as SymbolId {
        let name = ws.qualified_name(id);
        let module = name.split('.').next().unwrap_or("");
        let has_body = matches!(
            ws.defs[id as usize].as_ref().and_then(|d| d.parsed.as_ref()).map(|d| &d.kind),
            Some(rift::ast::DefKind::Function(f)) if !f.is_extern
        );
        if !has_body || !keep(module) {
            continue;
        }
        total += 1;
        let own = ws.typed(id).map(|_| ());
        let whole = rift::tir::qualifies(ws, id);
        if own.is_ok() {
            // A function's own form passes `verify`, or lowering panics.
            assert!(rift::tir::verify(ws.typed(id).unwrap()).is_ok());
        }
        match whole {
            Ok(()) => qualify.push(name),
            Err(reason) => println!("{name}: {reason}"),
        }
    }
    (qualify, total)
}

#[test]
fn every_function_of_the_benchmarks_examples_and_prelude_lowers() {
    let mut bench = Vec::new();
    let mut bench_total = 0;
    for name in [
        "fib", "json", "loop", "nbody", "records", "sieve", "sort", "strings", "trees", "wordfreq",
    ] {
        let files = sources(&manifest(&format!("bench/lang/rift/{name}.rift")));
        let refs: Vec<(&str, &str)> = files
            .iter()
            .map(|(n, t)| (n.as_str(), t.as_str()))
            .collect();
        let ws = workspace(&refs);
        let (q, total) = lower_all(&ws, &|m| m != "prelude");
        bench.extend(q);
        bench_total += total;
    }
    let mut examples = Vec::new();
    let mut examples_total = 0;
    for name in ["shop.rift", "calc", "dice", "orders", "todo", "wordcount"] {
        let files = sources(&manifest(&format!("examples/{name}")));
        let refs: Vec<(&str, &str)> = files
            .iter()
            .map(|(n, t)| (n.as_str(), t.as_str()))
            .collect();
        let ws = workspace(&refs);
        let (q, total) = lower_all(&ws, &|m| m != "prelude");
        examples.extend(q);
        examples_total += total;
    }
    let ws = workspace(&[]);
    let (prelude, prelude_total) = lower_all(&ws, &|m| m == "prelude");
    println!("benchmarks: {} of {bench_total}: {bench:?}", bench.len());
    println!(
        "examples: {} of {examples_total}: {examples:?}",
        examples.len()
    );
    println!("prelude: {} of {prelude_total}: {prelude:?}", prelude.len());
    assert_eq!(bench, ["fib.fib"]);
    assert!(examples.contains(&"dice.fib".to_string()), "{examples:?}");
    for f in ["prelude.int_min", "prelude.int_max", "prelude.int_abs"] {
        assert!(prelude.contains(&f.to_string()), "{prelude:?}");
    }
}

/// A function with `n` number locals that ends with `x = x + 1` on an `I64` local.
fn many_locals(n: usize) -> String {
    let mut body = String::new();
    for i in 0..n {
        body.push_str(&format!("  var v{i} = x + {i}\n"));
    }
    format!(
        "function wide(x: I64) -> I64 {{
{body}  var y = x
  y = y + 1
  return y + v0
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(wide(5)))
  print(text_of_int(wide(9223372036854775807)))
}}
"
    )
}

#[test]
fn a_function_with_8_192_locals_is_not_a_number_function() {
    let ws = workspace(&[("t.rift", &program(&many_locals(8200)))]);
    let id = ws.lookup("t", "wide").unwrap();
    let reason = rift::tir::qualifies(&ws, id).unwrap_err();
    assert!(reason.contains("locals"), "{reason}");
    let ws = workspace(&[("t.rift", &program(&many_locals(100)))]);
    let id = ws.lookup("t", "wide").unwrap();
    assert_eq!(rift::tir::qualifies(&ws, id), Ok(()));
}

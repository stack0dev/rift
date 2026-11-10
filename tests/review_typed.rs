//! `I64` and `F64` arithmetic on locals: results, run-time errors with their positions,
//! and a comparison of generated programs compiled with and without the typed
//! instructions.

mod common;

use common::*;
use rift::host::LiveHost;
use rift::store::Workspace;
use rift::vm::{self, Limits};

/// Where a run stopped: the message and each frame's function, line, and column.
#[derive(Debug, PartialEq)]
struct Failure {
    message: String,
    frames: Vec<(String, u32, u32)>,
    omitted: usize,
}

/// What a program printed and how it ended.
#[derive(Debug, PartialEq)]
struct Outcome {
    output: String,
    result: Result<String, Failure>,
}

fn program(body: &str) -> String {
    format!("module t\n\n{body}")
}

/// Builds `src` (module `t`) and runs `t.main`. `typed` picks the compilation mode.
fn run_in_mode(src: &str, typed: bool) -> Outcome {
    let mut ws = build(&[("t.rift", src)]);
    ws.compile_options.typed_arith = typed;
    run_workspace(&ws)
}

fn run_workspace(ws: &Workspace) -> Outcome {
    let found: Vec<_> = diags_of(ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(found.is_empty(), "the program has errors: {found:#?}");
    let entry = ws.lookup("t", "main").expect("test programs define t.main");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let result = vm::run(ws, entry, Vec::new(), &mut host, Limits::default());
    let result = match result {
        Ok(v) => Ok(format!("{v:?}")),
        Err(trap) => Err(Failure {
            message: trap.message,
            frames: trap
                .frames
                .iter()
                .map(|(id, span)| {
                    let at = ws.locate_span(*id, *span).expect("frame has a location");
                    (ws.qualified_name(*id), at.line, at.col)
                })
                .collect(),
            omitted: trap.omitted,
        }),
    };
    Outcome {
        output: String::from_utf8(out).unwrap(),
        result,
    }
}

/// Runs `src` in the default mode.
fn run(src: &str) -> Outcome {
    run_in_mode(src, true)
}

/// What the program printed, one word per printed line, joined by spaces.
fn words(src: &str) -> String {
    output(src).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn output(src: &str) -> String {
    let o = run(src);
    if let Err(f) = &o.result {
        panic!("trap: {}\noutput so far:\n{}", f.message, o.output);
    }
    o.output
}

/// Runs `main` made of `stmts` and returns the message and position of the
/// innermost frame where it stopped.
fn stops(stmts: &str) -> (String, u32, u32) {
    let src = program(&format!("function main() -> Unit\n{{\n{stmts}}}\n"));
    match run(&src).result {
        Err(f) => (f.message, f.frames[0].1, f.frames[0].2),
        Ok(v) => panic!("expected a trap, got {v}"),
    }
}

const SHOW: &str = "function show(v: I64) -> Unit
effects { io }
{
  print(text_of_int(v))
}

function show_f(v: F64) -> Unit
effects { io }
{
  print(text_of_f64(v))
}

";

#[test]
fn the_size_of_an_instruction_is_pinned() {
    let size = std::mem::size_of::<rift::compile::Op>();
    println!("size_of::<Op>() = {size}");
    assert_eq!(size, 12);
}

#[test]
fn i64_operators_give_the_same_results_on_locals_and_constants() {
    let src = program(&format!(
        "{SHOW}function main() -> Unit
effects {{ io }}
{{
  const a: I64 = 17
  const b: I64 = 5
  const max: I64 = 9223372036854775807
  const min: I64 = -9223372036854775808
  show(a + b)
  show(a - b)
  show(a * b)
  show(a / b)
  show(a % b)
  show(-a)
  show(a + 3)
  show(100 - a)
  show(a * 2)
  show(a / 2)
  show(a % 2)
  show(max - 1)
  show(min + 1)
  show(max + min)
  show(max * 1)
  show(min / 1)
  show(max / -1)
  show(max % -1)
  show(min % 2)
  show(-max)
  show(min / max)
  show(min % max)
  show(a - b * 2 + 7 % 4 - 1)
  show((a + b) * (a - b))
  show((a + b) % 7 * -3)
  show(-(a - 20))
  show(-7 / 2)
  show(-7 % 3)
}}
"
    ));
    assert_eq!(
        words(&src),
        "22 12 85 3 2 -17 20 83 34 8 1 9223372036854775806 -9223372036854775807 -1 \
         9223372036854775807 -9223372036854775808 -9223372036854775807 0 0 \
         -9223372036854775807 -1 -1 9 264 -3 3 -3 -1"
    );
}

#[test]
fn i64_overflow_and_division_by_zero_stop_at_the_operator() {
    let max = "  const a: I64 = 9223372036854775807\n";
    let min = "  const a: I64 = -9223372036854775808\n";
    let overflow =
        |sym: &str| format!("integer overflow: the result of `{sym}` does not fit in I64");
    let cases: Vec<(String, String, u32, u32)> = vec![
        (
            format!("{max}  const b: I64 = 1\n  const r = a + b\n"),
            overflow("+"),
            7,
            13,
        ),
        (format!("{max}  const r = a + 1\n"), overflow("+"), 6, 13),
        (
            format!("{min}  const b: I64 = 1\n  const r = a - b\n"),
            overflow("-"),
            7,
            13,
        ),
        (format!("{min}  const r = a - 1\n"), overflow("-"), 6, 13),
        (
            format!("{max}  const b: I64 = 2\n  const r = a * b\n"),
            overflow("*"),
            7,
            13,
        ),
        (format!("{max}  const r = a * 2\n"), overflow("*"), 6, 13),
        (format!("{min}  const r = -a\n"), overflow("-"), 6, 13),
        (
            format!("{min}  const b: I64 = -1\n  const r = a / b\n"),
            overflow("/"),
            7,
            13,
        ),
        (format!("{min}  const r = a / -1\n"), overflow("/"), 6, 13),
        (
            format!("{min}  const b: I64 = -1\n  const r = a % b\n"),
            overflow("%"),
            7,
            13,
        ),
        (format!("{min}  const r = a % -1\n"), overflow("%"), 6, 13),
        (
            "  const a: I64 = 7\n  const z: I64 = 0\n  const r = a / z\n".into(),
            "division by zero".into(),
            7,
            13,
        ),
        (
            "  const a: I64 = 7\n  const z: I64 = 0\n  const r = a % z\n".into(),
            "division by zero".into(),
            7,
            13,
        ),
        (
            "  const a: I64 = 7\n  const r = a / 0\n".into(),
            "division by zero".into(),
            6,
            13,
        ),
        (
            "  const a: I64 = 7\n  const r = a % 0\n".into(),
            "division by zero".into(),
            6,
            13,
        ),
        (
            format!("{max}  const b: I64 = 1\n  const r = (a - b) + 2\n"),
            overflow("+"),
            7,
            13,
        ),
        (
            format!("{max}  const r = (a - 1) * 2\n"),
            overflow("*"),
            6,
            13,
        ),
        (
            format!("{max}  var r = 0\n  r = r + a + a\n"),
            overflow("+"),
            7,
            7,
        ),
    ];
    for (stmts, message, line, col) in cases {
        assert_eq!(stops(&stmts), (message, line, col), "{stmts}");
    }
}

#[test]
fn the_first_failing_operation_in_an_expression_is_the_one_reported() {
    let decls = "  const a: I64 = 9223372036854775807\n  const b: I64 = 0\n  const c: I64 = 2\n  const d: I64 = 0\n";
    let division = "division by zero".to_string();
    let overflow = "integer overflow: the result of `*` does not fit in I64".to_string();
    assert_eq!(
        stops(&format!("{decls}  const r = c / b + c / d\n")),
        (division.clone(), 9, 13)
    );
    assert_eq!(
        stops(&format!("{decls}  const r = a * a + c / d\n")),
        (overflow.clone(), 9, 13)
    );
    assert_eq!(
        stops(&format!("{decls}  const r = c / d + a * a\n")),
        (division, 9, 13)
    );
    assert_eq!(
        stops(&format!("{decls}  const r = c + c / b * a * a\n")),
        ("division by zero".to_string(), 9, 17)
    );
}

#[test]
fn a_failing_operation_in_a_call_argument_reports_the_callee_chain() {
    let src = program(
        "function half(x: I64) -> I64\n{\n  return x / (x - x)\n}\n\nfunction main() -> Unit\n{\n  const k: I64 = 4\n  const _ = half(k * 2) + 1\n}\n",
    );
    let f = run(&src).result.unwrap_err();
    assert_eq!(f.message, "division by zero");
    assert_eq!(
        f.frames,
        vec![
            ("t.half".to_string(), 5, 10),
            ("t.main".to_string(), 11, 13)
        ]
    );
}

#[test]
fn requires_and_ensures_with_arithmetic_are_checked() {
    let src = program(&format!(
        "{SHOW}function twice(x: I64) -> I64
requires x + 1 > 0
ensures result == x * 2
{{
  return x + x
}}

function main() -> Unit
effects {{ io }}
{{
  show(twice(5))
  const max: I64 = 9223372036854775807
  show(twice(max))
}}
"
    ));
    let o = run(&src);
    assert_eq!(o.output, "10\n");
    let f = o.result.unwrap_err();
    assert_eq!(
        f.message,
        "integer overflow: the result of `+` does not fit in I64"
    );
    assert_eq!(f.frames[0].0, "t.twice");
}

#[test]
fn f64_operators_follow_ieee_rules() {
    let src = program(&format!(
        "{SHOW}function main() -> Unit
effects {{ io }}
{{
  const x: F64 = 2.5
  const y: F64 = 0.5
  const zero: F64 = 0.0
  const big: F64 = 100000000000000000000.0
  show_f(x + y)
  show_f(x - y)
  show_f(x * y)
  show_f(x / y)
  show_f(x % y)
  show_f(-x)
  show_f(x + 1.0)
  show_f(10.0 - x)
  show_f(x * 2.0)
  show_f(x / 2.0)
  show_f(x % 2.0)
  show_f(x / zero)
  show_f(-x / zero)
  show_f(zero / zero)
  show_f(-zero)
  const b2 = big * big
  const b4 = b2 * b2
  const b8 = b4 * b4
  const b16 = b8 * b8
  show_f(b16)
  show_f(-b16)
  show_f(b16 - b16)
  show_f((x + y) * (x - y) / 4.0)
}}
"
    ));
    let o = run(&src);
    assert!(o.result.is_ok(), "{o:?}");
    assert_eq!(
        o.output.split_whitespace().collect::<Vec<_>>().join(" "),
        "3.0 2.0 1.25 5.0 0.0 -2.5 3.5 7.5 5.0 1.25 0.5 inf -inf NaN -0.0 inf -inf NaN 1.5"
    );
}

fn flag_functions() -> String {
    let mut s = String::new();
    for (name, ty, zero) in [("iflags", "I64", "0"), ("fflags", "F64", "0.0")] {
        for (suffix, a, b) in [
            ("", "a".to_string(), "b".to_string()),
            (
                "_tree",
                format!("a + {zero}"),
                format!("b * {}", if ty == "I64" { "1" } else { "1.0" }),
            ),
        ] {
            s.push_str(&format!(
                "function {name}{suffix}(a: {ty}, b: {ty}) -> Text\n{{\n  var s = \"\"\n"
            ));
            for rel in ["<", "<=", ">", ">=", "==", "!="] {
                s.push_str(&format!(
                    "  if {a} {rel} {b} {{\n    s = s + \"1\"\n  }} else {{\n    s = s + \"0\"\n  }}\n"
                ));
            }
            s.push_str("  return s\n}\n\n");
        }
    }
    s
}

#[test]
fn every_comparison_in_an_if_gives_the_same_answer_on_i64_and_f64() {
    let src = program(&format!(
        "{}function main() -> Unit
effects {{ io }}
{{
  const nan = 0.0 / 0.0
  const inf = 1.0 / 0.0
  print(iflags(1, 2) + \" \" + iflags(2, 2) + \" \" + iflags(3, 2) + \"\")
  print(iflags_tree(1, 2) + \" \" + iflags_tree(2, 2) + \" \" + iflags_tree(3, 2) + \"\")
  print(iflags(-9223372036854775808, 9223372036854775807) + \"\")
  print(fflags(1.0, 2.0) + \" \" + fflags(2.0, 2.0) + \" \" + fflags(3.0, 2.0) + \"\")
  print(fflags_tree(1.0, 2.0) + \" \" + fflags_tree(2.0, 2.0) + \" \" + fflags_tree(3.0, 2.0) + \"\")
  print(fflags(nan, 1.0) + \" \" + fflags(1.0, nan) + \" \" + fflags(nan, nan) + \"\")
  print(fflags_tree(nan, 1.0) + \" \" + fflags_tree(1.0, nan) + \" \" + fflags_tree(nan, nan) + \"\")
  print(fflags(-0.0, 0.0) + \" \" + fflags(1.0, inf) + \" \" + fflags(inf, inf) + \"\")
}}
",
        flag_functions()
    ));
    assert_eq!(
        output(&src),
        "110001 010110 001101\n\
         110001 010110 001101\n\
         110001\n\
         110001 010110 001101\n\
         110001 010110 001101\n\
         000001 000001 000001\n\
         000001 000001 000001\n\
         010110 110001 010110\n"
    );
}

#[test]
fn while_loops_with_i64_and_f64_conditions() {
    let src = program(&format!(
        "{SHOW}function main() -> Unit
effects {{ io }}
{{
  var total = 0
  var i = 1
  while i <= 10 {{
    total = total + i
    i = i + 1
  }}
  show(total)
  var x = 1.0
  var n = 0
  while x < 1000.0 {{
    x = x * 2.0
    n = n + 1
  }}
  show(n)
  show_f(x)
  var down = 3.5
  while down > 0.0 {{
    down = down - 1.0
  }}
  show_f(down)
  var k = 0
  while k * 2 + 1 < 10 {{
    k = k + 1
  }}
  show(k)
}}
"
    ));
    assert_eq!(words(&src), "55 10 1024.0 -0.5 5");
}

#[test]
fn locals_set_from_parameters_other_locals_and_literals() {
    let src = program(&format!(
        "{SHOW}function mix(p: I64) -> I64
{{
  var a = p
  var b = a
  var c = 7
  c = b
  b = 9
  return a * 100 + b * 10 + c
}}

function mix_f(p: F64) -> F64
{{
  var a = p
  var b = a
  var c = 7.0
  c = b
  b = 9.0
  return a * 100.0 + b * 10.0 + c
}}

function main() -> Unit
effects {{ io }}
{{
  show(mix(3))
  show_f(mix_f(1.5))
  const fixed: I64 = -4
  const copy = fixed
  show(copy)
  const exact: F64 = -0.25
  show_f(exact)
}}
"
    ));
    assert_eq!(words(&src), "393 241.5 -4 -0.25");
}

#[test]
fn variables_reassigned_in_nested_loops() {
    let src = program(&format!(
        "{SHOW}function main() -> Unit
effects {{ io }}
{{
  var sum = 0
  var i = 0
  while i < 4 {{
    var j = 0
    while j < 3 {{
      sum = sum + i * j + 1
      j = j + 1
    }}
    i = i + 1
  }}
  show(sum)
  var last = 0
  var m = 0
  while m < 6 {{
    last = last * 2 + m
    m = m + 1
  }}
  show(last)
  var f = 1.0
  var r = 0
  while r < 3 {{
    var s = 0
    while s < 2 {{
      f = f * 3.0 - 1.0
      s = s + 1
    }}
    r = r + 1
  }}
  show_f(f)
}}
"
    ));
    // f: 1 -> 2 -> 5 -> 14 -> 41 -> 122 -> 365
    assert_eq!(words(&src), "30 57 365.0");
}

#[test]
fn function_values_read_captured_numbers() {
    let src = program(&format!(
        "{SHOW}function adder(n: I64) -> fn(I64) -> I64
{{
  return fn(x: I64) -> I64 {{
    return x * 2 + n
  }}
}}

function scaler(k: F64) -> fn(F64) -> F64
{{
  return fn(x: F64) -> F64 {{
    return x * k - 1.0
  }}
}}

function main() -> Unit
effects {{ io }}
{{
  const add = adder(5)
  show(add(10))
  const scale = scaler(1.5)
  show_f(scale(4.0))
  const limit: I64 = 3
  const small = fn(x: I64) -> Bool {{
    return x + 1 < limit * 2
  }}
  print(if small(4) {{ \"yes\" }} else {{ \"no\" }})
  print(if small(5) {{ \"yes\" }} else {{ \"no\" }})
}}
"
    ));
    assert_eq!(words(&src), "25 5.0 yes no");
}

#[test]
fn trees_that_mix_calls_fields_and_indexes_with_arithmetic() {
    let src = program(&format!(
        "{SHOW}type R = record {{
  n: I64
}}

function f(x: I64) -> I64
{{
  return x + 1
}}

function main() -> Unit
effects {{ io }}
{{
  const y: I64 = 4
  const items = [10, 20, 30]
  const i: I64 = 2
  const r = R {{ n: 6 }}
  show(f(3) + y * 2)
  show(items[i] + i * 3)
  show(r.n * 2 + 1)
  show(f(y * 2) * (y + 1))
  show(items[i - 1] * (y - 2) - r.n)
  const total = f(y) * 3 + r.n
  show(total)
}}
"
    ));
    assert_eq!(words(&src), "12 36 13 45 34 21");
}

#[test]
fn a_loop_that_never_ends_stops_at_the_step_limit() {
    let src = program(
        "function main() -> Unit\n{\n  var i = 0\n  var x = 1.5\n  while i >= 0 {\n    x = x * 1.0001 + 1.0\n    i = i + 1 - 1\n  }\n}\n",
    );
    let ws = build(&[("t.rift", &src)]);
    let entry = ws.lookup("t", "main").unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let limits = Limits {
        max_steps: Some(1000),
        ..Limits::default()
    };
    let trap = vm::run(&ws, entry, Vec::new(), &mut host, limits).unwrap_err();
    assert_eq!(trap.message, "the program ran more than 1000 steps");
}

// ---- Generated programs ----

/// A small xorshift generator, so the test needs no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len() as u64) as usize]
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Int,
    Float,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Int => "I64",
            Kind::Float => "F64",
        }
    }

    fn show(self) -> &'static str {
        match self {
            Kind::Int => "show",
            Kind::Float => "show_f",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Kind::Int => "id",
            Kind::Float => "id_f",
        }
    }
}

/// A literal of this kind: small values, and values at the edges of the range.
fn constant(rng: &mut Rng, kind: Kind) -> String {
    let small: &[&str] = match kind {
        Kind::Int => &["0", "1", "2", "3", "7", "10", "100", "(-1)", "(-2)", "(-5)"],
        Kind::Float => &[
            "0.0", "1.0", "2.0", "3.0", "0.5", "2.5", "10.0", "(-1.0)", "(-0.5)", "(-0.0)",
        ],
    };
    let extreme: &[&str] = match kind {
        Kind::Int => &[
            "9223372036854775807",
            "(-9223372036854775808)",
            "0",
            "1",
            "(-1)",
            "4611686018427387904",
            "3037000500",
        ],
        Kind::Float => &[
            "100000000000000000000.0",
            "(-100000000000000000000.0)",
            "0.0",
            "1.0",
            "(-1.0)",
            "0.1",
        ],
    };
    if rng.below(100) < 8 {
        rng.pick(extreme).to_string()
    } else {
        rng.pick(small).to_string()
    }
}

/// A random expression over `vars` and constants, fully parenthesized.
fn tree(rng: &mut Rng, kind: Kind, depth: u32, vars: &[&str]) -> String {
    let leaf = |rng: &mut Rng| match rng.below(100) {
        0..=49 => rng.pick(vars).to_string(),
        50..=91 => constant(rng, kind),
        _ => format!("{}({})", kind.id(), rng.pick(vars)),
    };
    if depth == 0 {
        return leaf(rng);
    }
    match rng.below(100) {
        0..=19 => leaf(rng),
        20..=29 => format!("(-({}))", tree(rng, kind, depth - 1, vars)),
        _ => {
            let op = rng.pick(&["+", "+", "+", "-", "-", "*", "*", "/", "%"]);
            let l = tree(rng, kind, depth - 1, vars);
            let r = tree(rng, kind, depth - 1, vars);
            format!("({l} {op} {r})")
        }
    }
}

/// One generated program. Every statement shape the typed lowering handles appears:
/// declarations, assignments, branches on each comparison, a loop, a call argument, and
/// a `return`.
fn generated_program(rng: &mut Rng, kind: Kind) -> String {
    let t = kind.name();
    let show = kind.show();
    let e = |rng: &mut Rng, vars: &[&str]| {
        let depth = 1 + rng.below(3) as u32;
        tree(rng, kind, depth, vars)
    };
    let abc = ["a", "b", "c"];
    let abcx = ["a", "b", "c", "x"];
    let abcxy = ["a", "b", "c", "x", "y"];
    let e1 = e(rng, &abc);
    let e2 = e(rng, &abcx);
    let e3 = e(rng, &abcxy);
    let (e4, e5) = (e(rng, &abcxy), e(rng, &abcxy));
    let rel = rng.pick(&["<", "<=", ">", ">=", "==", "!="]);
    let (e6, e7) = (e(rng, &abcxy), e(rng, &abcxy));
    let e8 = e(rng, &abcxy);
    let e9 = e(rng, &abcxy);
    let e10 = e(rng, &abcxy);
    let e11 = e(rng, &abcxy);
    let [a, b, c] = [
        constant(rng, kind),
        constant(rng, kind),
        constant(rng, kind),
    ];
    format!(
        "{SHOW}function id(v: I64) -> I64
{{
  return v
}}

function id_f(v: F64) -> F64
{{
  return v
}}

function calc(a: {t}, b: {t}, c: {t}) -> {t}
effects {{ io }}
{{
  var x = {e1}
  {show}(x)
  var y = {e2}
  {show}(y)
  x = {e3}
  {show}(x)
  if {e4} {rel} {e5} {{
    y = {e6}
  }} else {{
    y = {e7}
  }}
  {show}(y)
  var n = 0
  while n * 1 < 3 {{
    x = {e8}
    n = n + 1
  }}
  {show}(x)
  const z = {e9}
  {show}(z + {e10})
  return {e11}
}}

function main() -> Unit
effects {{ io }}
{{
  {show}(calc({a}, {b}, {c}))
}}
"
    )
}

/// Compiles and runs each generated program with the typed instructions on and off, and
/// compares what was printed and how the run ended, including the error message and the
/// position of every frame.
fn compare_generated(kind: Kind, count: usize, seed: u64) -> (usize, usize) {
    let mut rng = Rng(seed);
    let mut errors = 0;
    for n in 0..count {
        let src = program(&generated_program(&mut rng, kind));
        // The two modes must really produce different code.
        let uses_typed = |typed| {
            code_of(&src, "calc", typed).iter().any(|op| {
                matches!(
                    op,
                    rift::compile::Op::I64Bin { .. } | rift::compile::Op::F64Bin { .. }
                )
            })
        };
        assert!(uses_typed(true), "program {n} has no typed instruction");
        assert!(!uses_typed(false));
        let typed = run_in_mode(&src, true);
        let stack = run_in_mode(&src, false);
        assert_eq!(typed, stack, "program {n} differs:\n{src}");
        if typed.result.is_err() {
            errors += 1;
        }
    }
    (count, errors)
}

fn seed() -> u64 {
    std::env::var("RIFT_TYPED_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
}

#[test]
fn typed_and_stack_code_agree_on_generated_expressions() {
    let (ints, int_errors) = compare_generated(Kind::Int, 400, seed());
    let (floats, float_errors) = compare_generated(Kind::Float, 400, seed() ^ 0xA5A5);
    println!("I64: {ints} programs, {int_errors} ended in an error");
    println!("F64: {floats} programs, {float_errors} ended in an error");
    // The generator must reach both outcomes often enough to mean something.
    assert!(int_errors >= ints / 10 && int_errors <= ints * 9 / 10);
    // `F64` follows IEEE rules, so no generated `F64` program stops.
    assert_eq!(float_errors, 0);
}

// ---- Bytecode ----

fn code_of(src: &str, function: &str, typed: bool) -> Vec<rift::compile::Op> {
    let mut ws = build(&[("t.rift", src)]);
    ws.compile_options.typed_arith = typed;
    let id = ws.lookup("t", function).expect("the function exists");
    ws.chunk(id).expect("the function has a body").code.clone()
}

const LOOP: &str = "module t

function main() -> Unit
effects { io }
{
  var total = 0
  var i = 0
  while i < 100000000 {
    total = (total + i * 7) % 1000000007
    i = i + 1
  }
  print(text_of_int(total))
}
";

#[test]
fn the_loop_benchmark_compiles_to_a_jump_and_four_arithmetic_instructions() {
    use rift::compile::Op;
    let typed = code_of(LOOP, "main", true);
    println!("{typed:#?}");
    let is_typed = |op: &&Op| {
        matches!(
            op,
            Op::I64Bin { .. } | Op::JumpUnlessI64L { .. } | Op::MoveNum { .. }
        )
    };
    // Two declarations, the loop test, and the two statements of the body (three
    // instructions and one).
    let found: Vec<&Op> = typed.iter().filter(is_typed).collect();
    assert_eq!(found.len(), 7, "{typed:#?}");
    assert!(matches!(found[2], Op::JumpUnlessI64L { .. }));
    assert!(found[3..].iter().all(|op| matches!(op, Op::I64Bin { .. })));
    // The body and the jump back: nothing else sits between the test and the end.
    let test = typed
        .iter()
        .position(|op| matches!(op, Op::JumpUnlessI64L { .. }))
        .unwrap();
    // Where native code exists, the jump back is `JumpNative`.
    assert!(
        matches!(typed[test + 5], Op::Jump(_) | Op::JumpNative(_)),
        "{typed:#?}"
    );
    let stack = code_of(LOOP, "main", false);
    assert_eq!(stack.iter().filter(is_typed).count(), 0);
}

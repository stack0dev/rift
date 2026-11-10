//! Number loops run as machine code: each program runs in the interpreter and with
//! native code, and the two runs must print the same output and end the same way, with
//! the same error message, frames, and step count.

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

fn workspace(src: &str) -> Workspace {
    let ws = build(&[("t.rift", src)]);
    let found: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(
        found.is_empty(),
        "the program has errors: {found:#?}\n{src}"
    );
    ws
}

/// Runs `t.main` once. `native` picks native code or the interpreter only.
fn run_mode(ws: &Workspace, max_steps: Option<u64>, native: bool) -> Outcome {
    // The interpreter is the only mode until native code exists.
    let _ = native;
    let entry = ws.lookup("t", "main").expect("test programs define t.main");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let result = vm::run(ws, entry, Vec::new(), &mut host, Limits { max_steps });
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

/// Runs `src` in the interpreter and with native code.
fn both(src: &str, max_steps: Option<u64>) -> (Outcome, Outcome) {
    let ws = workspace(src);
    (
        run_mode(&ws, max_steps, false),
        run_mode(&ws, max_steps, true),
    )
}

/// Runs `src` both ways, checks that the runs agree, and returns the outcome.
fn agree(src: &str, max_steps: Option<u64>) -> Outcome {
    let (interpreted, native) = both(src, max_steps);
    assert_eq!(interpreted, native, "the runs differ:\n{src}");
    interpreted
}

/// How many times a run entered native code. Native code does not exist yet.
fn native_entries(_src: &str) -> u64 {
    panic!("native code is not built yet")
}

fn message(o: &Outcome) -> &str {
    &o.result
        .as_ref()
        .expect_err("the run stops with an error")
        .message
}

const LOOP: &str = "function main() -> Unit
effects { io }
{
  var total = 0
  var i = 0
  while i < 1000 {
    total = (total + i * 7) % 1000000007
    i = i + 1
  }
  print(text_of_int(total))
}
";

const F64_LOOP: &str = "function main() -> Unit
effects { io }
{
  var x = 1.5
  var y = 0.0
  var i = 0.0
  while i < 1000.0 {
    y = y + x * 0.5 - i / 3.0
    x = -x
    i = i + 1.0
  }
  print(text_of_f64(y))
}
";

const NESTED: &str = "function main() -> Unit
effects { io }
{
  var total = 0
  var i = 0
  while i < 20 {
    var j = 0
    while j < i {
      total = total + i * j
      j = j + 1
    }
    i = i + 1
  }
  print(text_of_int(total))
}
";

const BREAK: &str = "function main() -> Unit
effects { io }
{
  var total = 0
  var i = 0
  while i < 100 {
    var j = 0
    while j < 100 {
      total = total + i * j
      if total > 100000 {
        break
      }
      j = j + 1
    }
    i = i + 1
  }
  print(text_of_int(total))
}
";

/// A loop whose body is `stmt`, run 20 times after `setup`, that prints `x`.
fn loop_with(setup: &str, stmt: &str) -> String {
    program(&format!(
        "function main() -> Unit
effects {{ io }}
{{
{setup}
  var i = 0
  while i < 20 {{
    {stmt}
    i = i + 1
  }}
  print(text_of_int(x))
}}
"
    ))
}

#[test]
fn the_loop_benchmark_agrees_at_one_thousand_passes() {
    let o = agree(&program(LOOP), None);
    assert_eq!(o.output, "3496500\n");
}

#[test]
fn an_f64_loop_agrees() {
    let o = agree(&program(F64_LOOP), None);
    assert_eq!(o.result, Ok("Unit".into()));
}

#[test]
fn nested_loops_agree() {
    let o = agree(&program(NESTED), None);
    assert_eq!(o.output, "16815\n");
}

#[test]
fn a_loop_with_break_agrees() {
    let o = agree(&program(BREAK), None);
    assert_eq!(o.result, Ok("Unit".into()));
}

#[test]
fn overflow_on_add_subtract_multiply_and_negate_agrees() {
    let cases = [
        ("  var x = 9223372036854775000", "x = x + 100", "+"),
        ("  var x = (-9223372036854775000)", "x = x - 100", "-"),
        ("  var x = 1", "x = x * 31", "*"),
        (
            "  var x = (-9223372036854775805)\n  var y = 0",
            "x = x - 1\n    y = -x",
            "-",
        ),
    ];
    for (setup, stmt, sym) in cases {
        let o = agree(&loop_with(setup, stmt), None);
        assert_eq!(
            message(&o),
            format!("integer overflow: the result of `{sym}` does not fit in I64")
        );
    }
}

#[test]
fn division_and_remainder_by_zero_agree() {
    for op in ["/", "%"] {
        let src = loop_with(
            "  var x = 0\n  var d = 3",
            &format!("x = 100 {op} d\n    d = d - 1"),
        );
        let o = agree(&src, None);
        assert_eq!(message(&o), "division by zero");
    }
}

#[test]
fn the_smallest_i64_divided_by_minus_one_agrees() {
    for op in ["/", "%"] {
        let src = loop_with(
            "  var x = 0\n  var m = (-9223372036854775808)\n  var d = 5",
            &format!("x = m {op} d\n    d = d - 2"),
        );
        let o = agree(&src, None);
        assert_eq!(
            message(&o),
            format!("integer overflow: the result of `{op}` does not fit in I64")
        );
    }
}

/// A loop that counts how often `nan rel 1.0`, `1.0 rel nan`, and `nan rel nan` hold.
fn nan_program(rel: &str) -> String {
    program(&format!(
        "function main() -> Unit
effects {{ io }}
{{
  var nan = 0.0 / 0.0
  var c = 0
  var i = 0.0
  while i < 3.0 {{
    if nan {rel} 1.0 {{
      c = c + 1
    }}
    if 1.0 {rel} nan {{
      c = c + 10
    }}
    if nan {rel} nan {{
      c = c + 100
    }}
    i = i + 1.0
  }}
  print(text_of_int(c))
}}
"
    ))
}

#[test]
fn f64_compares_with_nan_agree_for_every_relation() {
    for rel in ["<", "<=", ">", ">=", "==", "!="] {
        let o = agree(&nan_program(rel), None);
        let expected = if rel == "!=" { "333\n" } else { "0\n" };
        assert_eq!(o.output, expected, "relation {rel}");
    }
}

const ENDLESS: &str = "function main() -> Unit
{
  var i = 0
  var x = 1.5
  while i >= 0 {
    x = x * 1.0001 + 1.0
    i = i + 1 - 1
  }
}
";

#[test]
fn a_loop_that_never_ends_stops_at_the_step_limit() {
    let o = agree(&program(ENDLESS), Some(1000));
    assert_eq!(message(&o), "the program ran more than 1000 steps");
}

const DEEP: &str = "module t

function inner(start: I64) -> I64
{
  var x = start
  var i = 0
  while i < 100 {
    x = x * 3
    i = i + 1
  }
  return x
}

function outer(start: I64) -> I64
{
  return inner(start) + 1
}

function main() -> Unit
effects { io }
{
  print(text_of_int(outer(5)))
}
";

#[test]
fn an_overflow_three_calls_deep_reports_every_frame() {
    let o = agree(DEEP, None);
    assert_eq!(
        o.result,
        Err(Failure {
            message: "integer overflow: the result of `*` does not fit in I64".into(),
            frames: vec![
                ("t.inner".into(), 8, 9),
                ("t.outer".into(), 16, 10),
                ("t.main".into(), 22, 21),
            ],
            omitted: 0,
        })
    );
}

#[test]
fn every_step_limit_from_1_to_300_agrees_on_nested_loops() {
    let ws = workspace(&program(NESTED));
    for limit in 1..=300 {
        let interpreted = run_mode(&ws, Some(limit), false);
        let native = run_mode(&ws, Some(limit), true);
        assert_eq!(interpreted, native, "step limit {limit}");
    }
}

#[test]
#[ignore = "native code is not built yet"]
fn the_fixed_programs_run_as_native_code() {
    let mut fixed = vec![
        program(LOOP),
        program(F64_LOOP),
        program(NESTED),
        program(BREAK),
        program(ENDLESS),
        DEEP.to_string(),
    ];
    fixed.extend(["<", "<=", ">", ">=", "==", "!="].map(nan_program));
    for src in fixed {
        assert!(native_entries(&src) > 0, "no native entry:\n{src}");
    }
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

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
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

/// A literal of this kind: small values, and values at the edges of the range.
fn constant(rng: &mut Rng, kind: Kind) -> String {
    let (small, extreme): (&[&str], &[&str]) = match kind {
        Kind::Int => (
            &["0", "1", "2", "3", "7", "(-1)", "(-2)"],
            &[
                "9223372036854775807",
                "(-9223372036854775808)",
                "0",
                "1",
                "(-1)",
                "3037000500",
            ],
        ),
        Kind::Float => (
            &["0.0", "1.0", "2.0", "0.5", "(-1.0)", "(-0.0)", "3.0"],
            &[
                "(0.0 / 0.0)",
                "(1.0 / 0.0)",
                "((-1.0) / 0.0)",
                "0.0",
                "100000000000000000000.0",
            ],
        ),
    };
    if rng.chance(10) {
        rng.pick(extreme).to_string()
    } else {
        rng.pick(small).to_string()
    }
}

/// The generator's state: the variables in scope with their kinds, and the loop depth.
struct Gen {
    rng: Rng,
    vars: Vec<(String, Kind)>,
    counters: usize,
}

impl Gen {
    fn names(&self, kind: Kind) -> Vec<String> {
        self.vars
            .iter()
            .filter(|(_, k)| *k == kind)
            .map(|(n, _)| n.clone())
            .collect()
    }

    /// A random expression of `kind`, fully parenthesized.
    fn tree(&mut self, kind: Kind, depth: u32) -> String {
        let names = self.names(kind);
        if depth == 0 || self.rng.chance(30) {
            if !names.is_empty() && self.rng.chance(60) {
                return names[self.rng.below(names.len() as u64) as usize].clone();
            }
            return constant(&mut self.rng, kind);
        }
        if self.rng.chance(10) {
            return format!("(-({}))", self.tree(kind, depth - 1));
        }
        let op = match kind {
            Kind::Int => self.rng.pick(&["+", "+", "-", "-", "*", "*", "/", "%"]),
            // `%` on `F64` keeps a loop in the interpreter; keep it rare.
            Kind::Float => {
                if self.rng.chance(3) {
                    "%"
                } else {
                    self.rng.pick(&["+", "-", "*", "/"])
                }
            }
        };
        let l = self.tree(kind, depth - 1);
        let r = self.tree(kind, depth - 1);
        format!("({l} {op} {r})")
    }

    fn condition(&mut self) -> String {
        let kind = self.vars[self.rng.below(self.vars.len() as u64) as usize].1;
        let rel = self.rng.pick(&["<", "<=", ">", ">=", "==", "!="]);
        let l = self.tree(kind, 1);
        let r = self.tree(kind, 1);
        format!("{l} {rel} {r}")
    }

    fn assign(&mut self, indent: &str) -> String {
        let (name, kind) = self.vars[self.rng.below(self.vars.len() as u64) as usize].clone();
        let depth = 1 + self.rng.below(2) as u32;
        format!("{indent}{name} = {}\n", self.tree(kind, depth))
    }

    /// A `while` loop with its counter, at nesting level `level` (1 is outermost).
    fn while_loop(&mut self, indent: &str, level: u32) -> String {
        let n = format!("n{}", self.counters);
        self.counters += 1;
        // A large bound runs into the step limit.
        let bound = self.rng.pick(&["2", "3", "4", "6", "9", "1000000"]);
        let inner = format!("{indent}  ");
        let mut out = format!("{indent}var {n} = 0\n{indent}while {n} < {bound} {{\n");
        let count = 3 + self.rng.below(10);
        for _ in 0..count {
            out.push_str(&self.statement(&inner, level));
        }
        out.push_str(&format!("{inner}{n} = {n} + 1\n{indent}}}\n"));
        out
    }

    fn statement(&mut self, indent: &str, level: u32) -> String {
        let inner = format!("{indent}  ");
        match self.rng.below(100) {
            0..=54 => self.assign(indent),
            55..=69 => {
                let c = self.condition();
                let mut s = format!("{indent}if {c} {{\n{}", self.assign(&inner));
                if self.rng.chance(50) {
                    s.push_str(&format!("{indent}}} else {{\n{}", self.assign(&inner)));
                }
                s.push_str(&format!("{indent}}}\n"));
                s
            }
            70..=79 => {
                let c = self.condition();
                format!("{indent}if {c} {{\n{inner}break\n{indent}}}\n")
            }
            80..=81 => {
                let c = self.condition();
                format!("{indent}if {c} {{\n{inner}continue\n{indent}}}\n")
            }
            _ if level < 3 => self.while_loop(indent, level + 1),
            _ => self.assign(indent),
        }
    }
}

/// One to three nested `while` loops over two to six `I64` and `F64` locals.
fn generated_program(rng: Rng) -> (String, Rng) {
    let mut g = Gen {
        rng,
        vars: Vec::new(),
        counters: 0,
    };
    // A third of the programs use only `I64` locals and a third only `F64` locals, so
    // their loops have no temporary slot that holds both kinds.
    let mode = g.rng.below(3);
    let nvars = 2 + g.rng.below(5);
    let mut body = String::new();
    for v in 0..nvars {
        let kind = match mode {
            0 => Kind::Int,
            1 => Kind::Float,
            _ if g.rng.chance(50) => Kind::Int,
            _ => Kind::Float,
        };
        let value = constant(&mut g.rng, kind);
        body.push_str(&format!("  var v{v} = {value}\n"));
        g.vars.push((format!("v{v}"), kind));
    }
    body.push_str(&g.while_loop("  ", 1));
    for (name, kind) in &g.vars {
        let show = match kind {
            Kind::Int => "text_of_int",
            Kind::Float => "text_of_f64",
        };
        body.push_str(&format!("  print({show}({name}))\n"));
    }
    let src = program(&format!(
        "function main() -> Unit\neffects {{ io }}\n{{\n{body}}}\n"
    ));
    (src, g.rng)
}

#[test]
fn generated_number_loops_agree() {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
    for n in 0..2000 {
        let (src, next) = generated_program(rng);
        rng = next;
        let (interpreted, native) = both(&src, Some(5000));
        assert_eq!(interpreted, native, "program {n} differs:\n{src}");
        match &interpreted.result {
            Ok(_) => normal += 1,
            Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
            Err(_) => by_error += 1,
        }
    }
    println!("ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}");
    assert!(normal >= 100 && by_limit >= 100 && by_error >= 100);
}

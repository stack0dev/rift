//! Number loops: each program runs in the bytecode interpreter (`off`) and in the default
//! mode, where it runs as machine code built from the typed form, and the two runs must
//! print the same output and end the same way, with the same error message and frames.
//! Step counts agree when every step limit gives the same result.

mod common;

use common::*;
use rift::host::LiveHost;
use rift::store::Workspace;
use rift::vm::{self, Limits, Native};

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

/// Runs `t.main` once in `native` mode.
fn run_mode(ws: &Workspace, max_steps: Option<u64>, native: Native) -> Outcome {
    let entry = ws.lookup("t", "main").expect("test programs define t.main");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let limits = Limits {
        max_steps,
        native,
        tasks: 1,
    };
    let result = vm::run(ws, entry, Vec::new(), &mut host, limits);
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

/// Runs `src` in the bytecode interpreter and in the default mode.
fn both(src: &str, max_steps: Option<u64>) -> (Outcome, Outcome) {
    let ws = workspace(src);
    let interpreted = run_mode(&ws, max_steps, Native::Off);
    let typed = run_mode(&ws, max_steps, Native::Typed);
    (interpreted, typed)
}

/// Runs `src` both ways, checks that the runs agree, and returns the outcome.
fn agree(src: &str, max_steps: Option<u64>) -> Outcome {
    let (interpreted, typed) = both(src, max_steps);
    assert_eq!(interpreted, typed, "the runs differ:\n{src}");
    interpreted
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
    for (src, sym) in overflow_programs() {
        let o = agree(&src, None);
        assert_eq!(
            message(&o),
            format!("integer overflow: the result of `{sym}` does not fit in I64")
        );
    }
}

/// Loops that overflow after a few passes, with the operator that overflows.
fn overflow_programs() -> Vec<(String, &'static str)> {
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
    cases
        .into_iter()
        .map(|(setup, stmt, sym)| (loop_with(setup, stmt), sym))
        .collect()
}

/// Loops that divide by zero on their fourth pass, with `/` and with `%`.
fn division_by_zero_programs() -> Vec<String> {
    ["/", "%"]
        .map(|op| {
            loop_with(
                "  var x = 0\n  var d = 3",
                &format!("x = 100 {op} d\n    d = d - 1"),
            )
        })
        .to_vec()
}

/// Loops that divide the smallest `I64` by -1 on their fourth pass.
fn smallest_by_minus_one_programs() -> Vec<String> {
    ["/", "%"]
        .map(|op| {
            loop_with(
                "  var x = 0\n  var m = (-9223372036854775808)\n  var d = 5",
                &format!("x = m {op} d\n    d = d - 2"),
            )
        })
        .to_vec()
}

#[test]
fn division_and_remainder_by_zero_agree() {
    for src in division_by_zero_programs() {
        let o = agree(&src, None);
        assert_eq!(message(&o), "division by zero");
    }
}

#[test]
fn the_smallest_i64_divided_by_minus_one_agrees() {
    for (src, op) in smallest_by_minus_one_programs().into_iter().zip(["/", "%"]) {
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
    i = i * 1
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
        let interpreted = run_mode(&ws, Some(limit), Native::Off);
        let typed = run_mode(&ws, Some(limit), Native::Typed);
        assert_eq!(interpreted, typed, "step limit {limit}");
    }
}

/// A loop over 12 `I64` and 12 `F64` locals.
fn many_slots_program() -> String {
    let mut body = String::new();
    for i in 0..12 {
        body.push_str(&format!("  var a{i} = {i}\n  var f{i} = {i}.5\n"));
    }
    body.push_str("  var n = 0\n  while n < 50 {\n");
    for i in 0..12 {
        let j = (i + 1) % 12;
        body.push_str(&format!("    a{i} = a{j} + {i}\n"));
        body.push_str(&format!("    f{i} = f{j} * 0.5\n    f{i} = f{i} + 1.0\n"));
    }
    body.push_str("    n = n + 1\n  }\n");
    for i in 0..12 {
        body.push_str(&format!(
            "  print(text_of_int(a{i}))\n  print(text_of_f64(f{i}))\n"
        ));
    }
    program(&format!(
        "function main() -> Unit\neffects {{ io }}\n{{\n{body}}}\n"
    ))
}

#[test]
fn a_loop_with_more_slots_than_registers_agrees() {
    let o = agree(&many_slots_program(), None);
    assert_eq!(o.result, Ok("Unit".into()));
}

/// The bytecode compiler gives `I64` and `F64` temporaries the same slot, so this loop
/// uses one slot as both kinds.
const MIXED_TEMPS: &str = "function main() -> Unit
effects { io }
{
  var i = 0
  var x = 0.5
  var s = 0
  while i < 10 {
    x = x * 1.5 + 0.25
    s = s + i * 3
    i = i + 1
  }
  print(text_of_int(s))
  print(text_of_f64(x))
}
";

#[test]
fn a_loop_that_mixes_i64_and_f64_temporaries_agrees() {
    let src = program(MIXED_TEMPS);
    let o = agree(&src, None);
    assert!(o.output.starts_with("135\n"), "{}", o.output);
}

/// A negated literal compiles to stack instructions in bytecode.
const NEGATED_LITERAL: &str = "function main() -> Unit
effects { io }
{
  var i = 0
  var s = 0
  while i < 10 {
    s = s + (-2)
    i = i + 1
  }
  print(text_of_int(s))
}
";

#[test]
fn a_loop_with_a_negated_literal_agrees() {
    let src = program(NEGATED_LITERAL);
    let o = agree(&src, None);
    assert_eq!(o.output, "-20\n");
}

#[test]
fn generated_number_loops_agree() {
    let mut rng = numbers::Rng(numbers::SEED);
    let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
    for n in 0..2000 {
        let (src, next) = numbers::generated_program(rng);
        rng = next;
        let (interpreted, typed) = both(&src, Some(5000));
        assert_eq!(interpreted, typed, "program {n} differs:\n{src}");
        match &interpreted.result {
            Ok(_) => normal += 1,
            Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
            Err(_) => by_error += 1,
        }
    }
    println!("ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}");
    assert!(normal >= 100 && by_limit >= 100 && by_error >= 100);
}

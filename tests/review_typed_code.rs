//! Machine code built from the typed form (plan 041): each program runs with number
//! functions in the typed interpreter (`tir`) and as machine code (`typed`). The two runs
//! must print the same output, end the same way with the same error message and frames,
//! and count the same steps. The programs of `tests/review_tir.rs` are in
//! `common::modes`.

mod common;

use common::modes::{self, *};
use rift::host::LiveHost;
use rift::value::Value;
use rift::vm::{self, Limits, Native};

/// The mode under test.
const NEW: Native = Native::Typed;

const M: Modes = Modes {
    base: Native::Tir,
    new: NEW,
};

#[test]
fn fib_agrees() {
    modes::fib_agrees(M);
}

#[test]
fn mutual_recursion_agrees() {
    modes::mutual_recursion_agrees(M);
}

#[test]
fn a_loop_with_break_and_continue_and_nested_loops_agrees() {
    modes::a_loop_with_break_and_continue_and_nested_loops_agrees(M);
}

#[test]
fn if_expressions_agree() {
    modes::if_expressions_agree(M);
}

#[test]
fn and_and_or_skip_a_right_side_that_would_stop_the_program() {
    modes::and_and_or_skip_a_right_side_that_would_stop_the_program(M);
}

#[test]
fn every_integer_kind_agrees_on_every_operator_at_its_limits() {
    modes::every_integer_kind_agrees_on_every_operator_at_its_limits(M);
}

#[test]
fn f64_agrees_on_nan_infinities_and_negative_zero() {
    modes::f64_agrees_on_nan_infinities_and_negative_zero(M);
}

#[test]
fn bool_and_unit_values_agree() {
    modes::bool_and_unit_values_agree(M);
}

#[test]
fn requires_and_ensures_agree() {
    modes::requires_and_ensures_agree(M);
}

#[test]
fn an_error_five_number_calls_deep_under_three_bytecode_frames_has_the_whole_call_stack() {
    modes::an_error_five_number_calls_deep_under_three_bytecode_frames_has_the_whole_call_stack(M);
}

#[test]
fn recursion_99_000_deep_agrees() {
    modes::recursion_99_000_deep_agrees(M);
}

#[test]
fn recursion_200_000_deep_stops_with_the_same_forty_frames() {
    modes::recursion_200_000_deep_stops_with_the_same_forty_frames(M);
}

#[test]
fn every_step_limit_from_1_to_300_agrees_on_mixed_code() {
    modes::every_step_limit_from_1_to_300_agrees_on_mixed_code(M);
}

#[test]
fn a_number_function_passed_as_a_function_value_to_list_map_agrees() {
    modes::a_number_function_passed_as_a_function_value_to_list_map_agrees(M);
}

#[test]
fn generated_number_functions_agree() {
    let total = modes::generated_number_functions_agree(M);
    // Every generated function holds only `I64` and `F64` values.
    assert_eq!(total.machine_entries, total.typed_entries);
}

#[test]
fn editing_a_callee_so_that_a_caller_stops_qualifying_keeps_the_next_run_right() {
    modes::editing_a_callee_so_that_a_caller_stops_qualifying_keeps_the_next_run_right(M);
}

#[test]
fn an_overflow_in_x_equals_x_plus_a_negative_literal_reports_x() {
    modes::an_overflow_in_x_equals_x_plus_a_negative_literal_reports_x(M);
}

#[test]
fn every_benchmark_program_agrees() {
    modes::every_benchmark_program_agrees(M);
}

/// Eight integer and `Bool` parameters and eight `F64` parameters, mixed, called from
/// bytecode and from another number function; and nine of either.
const PARAMETERS: &str = "function wide(a: I64, x: F64, b: I64, y: F64, c: Bool, z: F64, d: I64, w: F64, e: I64, v: F64, f: I64, u: F64, g: Bool, t: F64, h: I64, s: F64) -> F64 {
  var n = a + b * 2 + d * 3 + e * 5 + f * 7 + h * 11
  if c {
    n = n + 100
  }
  if g {
    n = n + 1000
  }
  return f64_of_int(n) + x + y * 2.0 + z * 4.0 + w * 8.0 + v * 16.0 + u * 32.0 + t * 64.0 + s * 128.0
}

function probe_wide(a: I64, x: F64, b: I64, y: F64, c: Bool, z: F64, d: I64, w: F64, e: I64, v: F64, f: I64, u: F64, g: Bool, t: F64, h: I64, s: F64) -> F64 {
  return wide(a, x, b, y, c, z, d, w, e, v, f, u, g, t, h, s)
}

function call_wide(k: I64) -> F64 {
  const q = f64_of_int(k)
  return wide(k, q, k + 1, q + 0.5, k > 2, q * 2.0, k + 2, q - 1.0, k + 3, 0.25, k + 4, q, k < 2, 0.0 - q, k + 5, 3.0)
}

function probe_call_wide(k: I64) -> F64 {
  return call_wide(k)
}

function nine_ints(a: I64, b: I64, c: I64, d: I64, e: I64, f: I64, g: I64, h: I64, i: I64) -> I64 {
  return a + b * 2 + c * 3 + d * 4 + e * 5 + f * 6 + g * 7 + h * 8 + i * 9
}

function nine_floats(a: F64, b: F64, c: F64, d: F64, e: F64, f: F64, g: F64, h: F64, i: F64) -> F64 {
  return a + b * 2.0 + c * 3.0 + d * 4.0 + e * 5.0 + f * 6.0 + g * 7.0 + h * 8.0 + i * 9.0
}

function probe_nine_ints(k: I64) -> I64 {
  return nine_ints(k, k + 1, k + 2, k + 3, k + 4, k + 5, k + 6, k + 7, k + 8)
}

function probe_nine_floats(k: F64) -> F64 {
  return nine_floats(k, k + 1.0, k + 2.0, k + 3.0, k + 4.0, k + 5.0, k + 6.0, k + 7.0, k + 8.0)
}
";

#[test]
fn eight_integer_and_eight_float_parameters_agree() {
    let ws = workspace(&[("t.rift", &program(PARAMETERS))]);
    for k in [0, 1, 2, 3, -7] {
        let args = [
            Value::Int(k),
            Value::F64(0.5),
            Value::Int(k * 3),
            Value::F64(-1.25),
            Value::Bool(k > 1),
            Value::F64(2.0),
            Value::Int(9),
            Value::F64(f64::INFINITY),
            Value::Int(-4),
            Value::F64(0.125),
            Value::Int(k),
            Value::F64(-0.0),
            Value::Bool(k < 1),
            Value::F64(1e10),
            Value::Int(12),
            Value::F64(7.5),
        ];
        let (_, stats) = agree_entry_counted(M, &ws, "probe_wide", &args, None);
        assert_eq!(stats.machine_entries, 1);
        let (_, stats) = agree_entry_counted(M, &ws, "probe_call_wide", &[Value::Int(k)], None);
        assert_eq!(stats.machine_entries, 1);
    }
}

#[test]
fn nine_integer_or_nine_float_parameters_agree() {
    let ws = workspace(&[("t.rift", &program(PARAMETERS))]);
    // Nine arguments of a kind do not fit in the registers, so these run in the typed
    // interpreter.
    for k in [0, 5, i64::MAX / 40] {
        let (_, stats) = agree_entry_counted(M, &ws, "probe_nine_ints", &[Value::Int(k)], None);
        assert_eq!(stats.machine_entries, 0);
    }
    for k in [0.0, 5.5, f64::NAN] {
        let (_, stats) = agree_entry_counted(M, &ws, "probe_nine_floats", &[Value::F64(k)], None);
        assert_eq!(stats.machine_entries, 0);
    }
}

/// A function with `n` integer and `n` float values live across a call.
fn spills(n: usize) -> String {
    let mut body = String::new();
    let mut ints = Vec::new();
    let mut floats = Vec::new();
    for i in 0..n {
        body.push_str(&format!("  const i{i} = a + {i}\n"));
        body.push_str(&format!("  const f{i} = x * {i}.5\n"));
        ints.push(format!("i{i} * {}", i + 1));
        floats.push(format!("f{i}"));
    }
    program(&format!(
        "function id(a: I64) -> I64 {{
  return a
}}

function spill(a: I64, x: F64) -> F64 {{
{body}  const c = id(a)
  return f64_of_int({} + c) + {}
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_f64(spill(3, 0.5)))
  print(text_of_f64(spill(0 - 2, 1.0 / 3.0)))
  print(text_of_f64(spill(9223372036854775000, 0.5)))
}}
",
        ints.join(" + "),
        floats.join(" + ")
    ))
}

#[test]
fn forty_values_live_across_a_call_agree() {
    let o = agree(M, &spills(40), None);
    assert_eq!(o.output.lines().count(), 2, "{}", o.output);
    assert_eq!(
        message(&o),
        "integer overflow: the result of `*` does not fit in I64"
    );
}

const MOVES: &str = "function swap(n: I64) -> I64 {
  var a = 1
  var b = 2
  var i = 0
  while i < n {
    const t = a
    a = b
    b = t
    i = i + 1
  }
  return a * 10 + b
}

function rotate(n: I64) -> I64 {
  var a = 1
  var b = 2
  var c = 3
  var i = 0
  while i < n {
    const t = a
    a = b
    b = c
    c = t
    i = i + 1
  }
  return a * 100 + b * 10 + c
}

function rotate_mixed(n: I64) -> F64 {
  var a = 1.0
  var b = 2.0
  var c = 3.0
  var p = 1
  var q = 2
  var i = 0
  while i < n {
    const t = a
    a = c
    c = b
    b = t
    const s = p
    p = q
    q = s
    i = i + 1
  }
  return a * 100.0 + b * 10.0 + c + f64_of_int(p * 1000 + q * 10000)
}

function probe_swap(n: I64) -> I64 {
  return swap(n)
}

function probe_rotate(n: I64) -> I64 {
  return rotate(n)
}

function probe_rotate_mixed(n: I64) -> F64 {
  return rotate_mixed(n)
}
";

#[test]
fn block_parameters_that_swap_and_rotate_in_a_loop_agree() {
    let ws = workspace(&[("t.rift", &program(MOVES))]);
    for n in 0..7 {
        let o = agree_entry(M, &ws, "probe_swap", &[Value::Int(n)], None);
        let expected = if n % 2 == 0 { 12 } else { 21 };
        assert_eq!(o.result, Ok(format!("Int({expected})")));
        let o = agree_entry(M, &ws, "probe_rotate", &[Value::Int(n)], None);
        let expected = [123, 231, 312][n as usize % 3];
        assert_eq!(o.result, Ok(format!("Int({expected})")));
        agree_entry(M, &ws, "probe_rotate_mixed", &[Value::Int(n)], None);
    }
}

const BUILTINS: &str = "function round(x: F64) -> F64 {
  return f64_round(x)
}

function floor(x: F64) -> F64 {
  return f64_floor(x)
}

function ceil(x: F64) -> F64 {
  return f64_ceil(x)
}

function abs(x: F64) -> F64 {
  return f64_abs(x)
}

function sqrt(x: F64) -> F64 {
  return f64_sqrt(x)
}

function of_int(n: I64) -> F64 {
  return f64_of_int(n)
}

function to_int(x: F64) -> I64 {
  return int_of_f64(x)
}

function probe_round(x: F64) -> F64 {
  return round(x)
}

function probe_floor(x: F64) -> F64 {
  return floor(x)
}

function probe_ceil(x: F64) -> F64 {
  return ceil(x)
}

function probe_abs(x: F64) -> F64 {
  return abs(x)
}

function probe_sqrt(x: F64) -> F64 {
  return sqrt(x)
}

function probe_of_int(n: I64) -> F64 {
  return of_int(n)
}

function probe_to_int(x: F64) -> I64 {
  return to_int(x)
}
";

#[test]
fn each_built_in_agrees_on_its_edge_inputs() {
    let ws = workspace(&[("t.rift", &program(BUILTINS))]);
    let halves = [
        0.5,
        -0.5,
        1.5,
        -1.5,
        2.5,
        -2.5,
        0.499_999_999_999_999_94,
        -0.499_999_999_999_999_94,
        4_503_599_627_370_495.5,
        -4_503_599_627_370_495.5,
        9_007_199_254_740_993.0,
        // The largest `F64` below 2^63, and the one above -2^63.
        f64::from_bits((i64::MAX as f64).to_bits() - 1),
        f64::from_bits((i64::MIN as f64).to_bits() - 1),
        f64::MIN,
        -f64::MIN_POSITIVE,
        5e-324,
        -5e-324,
        f64::from_bits(0x7ff8_0000_0000_0001),
        f64::from_bits(0xfff8_0000_0000_0000),
    ];
    for &x in F64_EDGES.iter().chain(&halves) {
        for name in ["round", "floor", "ceil", "abs", "sqrt", "to_int"] {
            agree_entry(M, &ws, &format!("probe_{name}"), &[Value::F64(x)], None);
        }
    }
    for n in [
        0,
        1,
        -1,
        i64::MAX,
        i64::MIN,
        (1 << 53) + 1,
        -(1 << 53) - 1,
        (1 << 62) + 1,
    ] {
        agree_entry(M, &ws, "probe_of_int", &[Value::Int(n)], None);
    }
}

/// Runs `f` on a thread with a 512 KB stack.
fn on_small_stack(f: impl FnOnce() + Send) {
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn_scoped(s, f)
            .unwrap()
            .join()
            .unwrap();
    });
}

#[test]
fn recursion_to_the_nested_call_limit_and_one_past_it_agrees_on_a_small_stack() {
    // `main` is the first frame, so `down(99_998)` makes the 100,000th.
    let deepest = workspace(&[("t.rift", &recursion(99_998))]);
    let past = workspace(&[("t.rift", &recursion(99_999))]);
    on_small_stack(|| {
        let o = agree_ws(M, &deepest, None, "the limit");
        assert_eq!(o.output, "99998\n");
        let o = agree_ws(M, &past, None, "one past the limit");
        assert_eq!(message(&o), "stack overflow: more than 100000 nested calls");
        let f = o.result.as_ref().unwrap_err();
        assert_eq!(f.frames.len(), 40);
        assert_eq!(f.omitted, 100_000 - 40);
    });
}

/// `main` calls `outer` through `levels` bytecode frames (`b` uses text), and `outer`
/// calls `deep`, which recurses `depth` times and divides by zero at the bottom.
fn deep_stop(levels: u32, depth: u32) -> String {
    program(&format!(
        "function deep(n: I64) -> I64 {{
  if n == 0 {{
    return 1 / n
  }}
  return deep(n - 1) + 1
}}

function b(k: I64, n: I64) -> I64 {{
  const label = \"b\"
  if k == 0 {{
    return deep(n) + text_length(label)
  }}
  return b(k - 1, n) + text_length(label)
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(b({levels}, {depth})))
}}
"
    ))
}

#[test]
fn a_stop_in_the_innermost_of_60_nested_number_calls_under_bytecode_frames_agrees() {
    for (levels, depth) in [(3, 59), (0, 59), (50, 10), (20, 25), (2, 30), (7, 31)] {
        let o = agree(M, &deep_stop(levels, depth), None);
        assert_eq!(message(&o), "division by zero");
        let f = o.result.as_ref().unwrap_err();
        let total = depth as usize + 1 + levels as usize + 1 + 1;
        assert_eq!(f.frames.len() + f.omitted, total, "{levels} {depth}");
        assert_eq!(f.frames[0].0, "t.deep");
        assert_eq!(f.frames.last().unwrap().0, "t.main");
    }
}

#[test]
fn a_stop_in_mutual_recursion_agrees() {
    let src = program(
        "function ping(n: I64) -> I64 {
  if n == 0 {
    return 7 % n
  }
  return pong(n - 1) * 1
}

function pong(n: I64) -> I64 {
  return ping(n) + 0
}

function main() -> Unit
effects { io }
{
  print(text_of_int(ping(3)))
  print(text_of_int(ping(70)))
}
",
    );
    let o = agree(M, &src, None);
    assert_eq!(message(&o), "division by zero");
    let names = frame_names(&o);
    assert_eq!(names[..3], ["t.ping", "t.pong", "t.ping"]);
}

/// Number functions that loop and call each other.
const NUMBER_WORK: &str = "function tri(n: I64) -> I64 {
  if n <= 0 {
    return 0
  }
  return n + tri(n - 1)
}

function work(n: I64) -> F64 {
  var s = 0
  var x = 0.5
  var i = 0
  while i < n {
    s = s + tri(i)
    x = f64_sqrt(x + f64_of_int(s))
    i = i + 1
  }
  return x + f64_of_int(s)
}

function main() -> Unit
effects { io }
{
  print(text_of_f64(work(12)))
  print(text_of_f64(work(3)))
}
";

#[test]
fn every_step_limit_from_1_to_300_agrees_on_number_code() {
    let ws = workspace(&[("t.rift", &program(NUMBER_WORK))]);
    let o = agree_ws(M, &ws, None, "no step limit");
    assert_eq!(o.result, Ok("Unit".into()));
    let mut stopped = 0;
    for limit in 1..=300 {
        let o = agree_ws(M, &ws, Some(limit), &format!("step limit {limit}"));
        if o.result.is_err() {
            stopped += 1;
        }
    }
    assert!(o.steps > 100 && o.steps <= 300, "{} steps", o.steps);
    assert_eq!(stopped, o.steps - 1);
}

#[test]
fn a_graph_that_uses_i32_agrees() {
    let src = program(
        "function small(a: I32, b: I32) -> I32 {
  return a * b
}

function main() -> Unit
effects { io }
{
  if small(1000, 1000) == 1000000 {
    print(\"fits\")
  }
  if small(100000, 100000) == 0 {
    print(\"zero\")
  }
}
",
    );
    let (o, stats) = agree_counted_src(M, &src, None);
    assert_eq!(stats.machine_entries, 0);
    assert_eq!(o.output, "fits\n");
    assert_eq!(
        message(&o),
        "integer overflow: the result of `*` does not fit in I32"
    );
}

/// Runs `t.name` with `args` in `typed` mode, and returns what the run counted.
fn typed_run(ws: &rift::store::Workspace, name: &str, args: Vec<Value>) -> vm::Stats {
    let entry = ws.lookup("t", name).expect("the program defines the entry");
    let limits = Limits {
        max_steps: None,
        native: Native::Typed,
    };
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let (result, stats) = vm::run_with_stats(ws, entry, args, &mut host, limits);
    result.expect("the run ends normally");
    stats
}

#[test]
fn the_shared_programs_run_as_machine_code() {
    let src = program(&format!(
        "{FIB}\nfunction probe(n: I64) -> I64 {{\n  return fib(n)\n}}\n"
    ));
    let probe = workspace(&[("t.rift", &src)]);
    let stats = typed_run(&probe, "probe", vec![Value::Int(15)]);
    assert_eq!((stats.typed_entries, stats.machine_entries), (1, 1));
    let ws = workspace(&[("t.rift", &program(F64_PROGRAM))]);
    for (name, arg) in [
        ("probe_builtins", Value::F64(2.5)),
        ("probe_to_int", Value::F64(-3.5)),
        ("probe_of_int", Value::Int(7)),
        ("probe_relations", Value::F64(1.0)),
    ] {
        let args = match name {
            "probe_relations" => vec![arg, Value::F64(2.0)],
            _ => vec![arg],
        };
        let stats = typed_run(&ws, name, args);
        assert_eq!(
            (stats.typed_entries, stats.machine_entries),
            (1, 1),
            "{name}"
        );
    }
    let ws = workspace(&[("t.rift", &program(CONTRACTS))]);
    let stats = typed_run(&ws, "probe_root", vec![Value::Int(17)]);
    assert_eq!((stats.typed_entries, stats.machine_entries), (1, 1));
}

#[test]
fn two_runs_of_the_same_program_build_its_code_once() {
    let src = program(&format!(
        "{FIB}\nfunction probe(n: I64) -> I64 {{\n  return fib(n)\n}}\n"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    assert_eq!(ws.typed_code_builds(), 0);
    typed_run(&ws, "probe", vec![Value::Int(10)]);
    assert_eq!(ws.typed_code_builds(), 1);
    typed_run(&ws, "probe", vec![Value::Int(12)]);
    assert_eq!(ws.typed_code_builds(), 1);
    // Many short runs, as examples make, build nothing more.
    for n in 0..200 {
        typed_run(&ws, "probe", vec![Value::Int(n % 20)]);
    }
    assert_eq!(ws.typed_code_builds(), 1);
}

#[test]
fn an_edit_to_a_callee_builds_the_callers_code_again() {
    let src = program(
        "function helper(n: I64) -> I64 {
  return n + 1
}

function caller(n: I64) -> I64 {
  return helper(n) * 2
}

function probe(n: I64) -> I64 {
  return caller(n)
}
",
    );
    let mut ws = workspace(&[("t.rift", &src)]);
    let o = agree_entry(M, &ws, "probe", &[Value::Int(41)], None);
    assert_eq!(o.result, Ok("Int(84)".into()));
    assert_eq!(ws.typed_code_builds(), 1);
    let helper = ws.lookup("t", "helper").unwrap();
    // The signature stays, so the caller's typed form stays; only the callee changes.
    let text = ws.def_text(helper).replace("return n + 1", "return n + 2");
    ws.replace_def(helper, text);
    let o = agree_entry(M, &ws, "probe", &[Value::Int(41)], None);
    assert_eq!(o.result, Ok("Int(86)".into()));
    assert_eq!(ws.typed_code_builds(), 2);
    let o = agree_entry(M, &ws, "probe", &[Value::Int(1)], None);
    assert_eq!(o.result, Ok("Int(6)".into()));
    assert_eq!(ws.typed_code_builds(), 2);
}

#[test]
fn a_law_over_a_number_function_builds_its_code_once_for_its_cases() {
    let src = "module t

function clamp(value: I64, low: I64, high: I64) -> I64
requires low <= high
{
  if value < low {
    return low
  }
  if value > high {
    return high
  }
  return value
}

law clamp_stays_in_range(value: I64, low: I64, high: I64)
requires low <= high
{
  const r = clamp(value, low, high)
  return r >= low && r <= high
}
";
    let mut ws = workspace(&[("t.rift", src)]);
    ws.run_examples();
    let errors: Vec<_> = common::diags_of(&ws);
    assert!(errors.is_empty(), "{errors:#?}");
    // Laws run in the mode `RIFT_NATIVE` names; `scripts/verify.sh` runs the whole suite
    // in `typed` mode too.
    let builds = if Native::from_env() == Native::Typed {
        1
    } else {
        0
    };
    assert_eq!(ws.typed_code_builds(), builds);
}

// Machine code for `I32`, `U8`, `U32`, and `U64` (plan 050).

#[test]
#[ignore = "until the other integer kinds have machine code"]
fn every_operator_of_every_integer_kind_runs_as_machine_code_at_its_limits() {
    // Each row of the table calls a number function from bytecode, and each must run as
    // machine code, also where it stops.
    let total = modes::every_integer_kind_agrees_on_every_operator_at_its_limits(M);
    assert!(total.typed_entries > 0);
    assert_eq!(total.machine_entries, total.typed_entries);
}

/// Asserts that the run's entry, and every other call from outside the typed form into a
/// graph that holds owned values, ran as machine code.
fn ran_as_machine_code(stats: &vm::Stats, what: &str) {
    assert!(stats.entry_typed, "{what}");
    assert!(stats.owned_entries > 0, "{what}");
    assert_eq!(
        stats.owned_machine_entries, stats.owned_entries,
        "{what} ran in the typed interpreter"
    );
}

#[test]
#[ignore = "until the other integer kinds have machine code"]
fn generated_programs_over_every_integer_kind_agree_and_run_as_machine_code() {
    let mut rng = common::numbers::Rng(common::numbers::SEED ^ 0x50);
    let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
    for n in 0..2000 {
        let (src, _, next) = common::kinds::generated_program(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        let what = format!("program {n}:\n{src}");
        let (o, stats) = common::owned::agree_typed(M, &ws, Some(5000), &what);
        ran_as_machine_code(&stats, &what);
        match &o.result {
            Ok(_) => normal += 1,
            Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
            Err(_) => by_error += 1,
        }
        // A sample of 50 runs at every step limit from 1 to 300.
        if n % 40 == 0 {
            for limit in 1..=300 {
                let what = format!("program {n} at {limit}:\n{src}");
                let (_, stats) = common::owned::agree_typed(M, &ws, Some(limit), &what);
                ran_as_machine_code(&stats, &what);
            }
        }
    }
    println!("ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}");
    assert!(normal >= 100 && by_limit >= 100 && by_error >= 100);
}

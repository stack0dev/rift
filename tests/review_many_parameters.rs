//! A function and a function value with more parameters than the argument registers hold
//! has machine code: the rest of the arguments go in memory (`src/native/args.rs`).
//! These tests compare the `off`, `tir`, and `typed` modes at every step limit, and count
//! live allocations, on calls with 8 to 27 parameters of every kind: a direct call, a
//! recursive one whose arguments trade places, a function value with captures, one called
//! in the form, a `spawn`, the entry of a run, an example and a law, a `requires` line
//! that is checked or proved, a call into code generated before, and a stop in the
//! callee; on calls that end at the function's first test, which make no frame; check that a graph has machine code up to 128 parameters and agrees past them;
//! and compare 600 generated programs.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use common::modes::*;
use common::numbers::{Rng, SEED};
use rift::check::SymbolId;
use rift::store::Workspace;
use rift::value::{Fields, Items, Value};
use rift::vm::{self, Native, Stats};

thread_local! {
    /// Allocations made on this thread and not freed yet. Memory freed on another thread
    /// counts there.
    static LIVE: Cell<i64> = const { Cell::new(0) };
}

fn count(change: i64) {
    // During the thread's teardown the counter is gone; nothing is measured then.
    let _ = LIVE.try_with(|live| live.set(live.get() + change));
}

/// The system allocator, with a count of live allocations per thread.
struct Counting;

// SAFETY: every method passes its arguments to `System` unchanged and returns its result,
// so `System`'s guarantees hold; the count is a thread-local `Cell` that needs no
// allocation.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller keeps `GlobalAlloc::alloc`'s contract, which is `System`'s.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            count(1);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as in `alloc`.
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            count(1);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller passes memory this allocator gave, which `System` gave.
        unsafe { System.dealloc(ptr, layout) };
        count(-1);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: as in `dealloc`; a reallocation keeps the count.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn live() -> i64 {
    LIVE.with(Cell::get)
}

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

/// Whether this platform has machine code for the typed form.
const MACHINE_CODE: bool = cfg!(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
));

/// Runs `entry` with `args` in every mode with `max_steps`, checks that the runs agree
/// and that the run in the `typed` mode was machine code, and returns the outcome.
fn agree_entry(
    ws: &Workspace,
    entry: SymbolId,
    args: &[Value],
    max_steps: Option<u64>,
    what: &str,
) -> Outcome {
    let (off, _) = run_entry(ws, entry, args.to_vec(), Native::Off, max_steps);
    for mode in [Native::Tir, Native::Typed] {
        let (o, stats) = run_entry(ws, entry, args.to_vec(), mode, max_steps);
        assert_eq!(off, o, "{mode:?} differs from off at {max_steps:?}: {what}");
        assert!(stats.entry_typed, "{mode:?}: {what}");
        if mode == Native::Typed && MACHINE_CODE {
            assert!(ran_machine_code(&stats), "no machine code: {what}");
        }
    }
    off
}

fn ran_machine_code(stats: &Stats) -> bool {
    stats.machine_entries + stats.owned_machine_entries > 0
}

/// Runs `main` of `src` in every mode without a limit, then at every step limit below
/// the steps of that run, and counts the live allocations around the runs. Returns the
/// outcome without a limit.
fn agree_at_every_limit(src: &str) -> Outcome {
    let ws = workspace(&[("t.rift", src)]);
    let main = vm::find_entry(&ws, None).expect("the program has a main");
    let whole = agree_entry(&ws, main, &[], None, src);
    assert!(whole.steps < 1500, "too many steps: {}", whole.steps);
    for limit in 1..=whole.steps {
        agree_entry(&ws, main, &[], Some(limit), src);
    }
    for mode in MODES {
        let run = |limit| {
            run_entry(&ws, main, Vec::new(), mode, limit);
        };
        let every = || {
            run(None);
            (1..=whole.steps).for_each(|limit| run(Some(limit)));
        };
        run(None);
        run(None);
        let before = live();
        every();
        assert_eq!(live(), before, "{mode:?} leaks: {src}");
    }
    whole
}

fn message_of(o: &Outcome) -> &str {
    &o.result.as_ref().expect_err("the run stops").message
}

fn form(ws: &Workspace, name: &str) -> String {
    let id = ws.lookup("t", name).expect("the function exists");
    format!("{}", ws.typed(id).expect("the function has a typed form"))
}

/// The types and helpers that the programs share.
const TYPES: &str = r#"module t

type P = record {
  n: I64
  t: Text
}

function texts(xs: List<Text>) -> Text {
  var out = ""
  for x in xs {
    out = out + x + ";"
  }
  return out
}

function flag(b: Bool) -> Text {
  if b {
    return "yes"
  }
  return "no"
}

"#;

/// `show` has 27 parameters of every kind: twelve that take general registers and ten
/// `F64`s before the last ones, so words of both sorts are in memory, with a `Unit` that
/// takes no place. It borrows `h`, `p`, and `xs`, and takes `kept` and `last`.
const SHOW: &str = r#"function show(a: I64, b: I32, x0: F64, c: U8, d: Bool, u: Unit, e: U32, f: U64, h: Text, x1: F64, x2: F64, x3: F64, p: P, xs: List<I64>, kept: List<Text>, x4: F64, x5: F64, x6: F64, x7: F64, x8: F64, neg: I32, last: Text, x9: F64, big: U64, small: U8, off: Bool, end: I64) -> List<Text> {
  var out = list_push<Text>(kept, last)
  out = list_push<Text>(out, text_of_int(a) + "," + text_of_int(int_of_i32(b)) + "," + text_of_int(int_of_u8(c)) + "," + flag(d))
  out = list_push<Text>(out, text_of_int(int_of_u32(e)) + "," + text_of_int(int_bits(f)) + "," + h + "," + p.t + text_of_int(p.n + xs[1]))
  out = list_push<Text>(out, text_of_f64(x0) + "," + text_of_f64(x1) + "," + text_of_f64(x2) + "," + text_of_f64(x3) + "," + text_of_f64(x4))
  out = list_push<Text>(out, text_of_f64(x5) + "," + text_of_f64(x6) + "," + text_of_f64(x7) + "," + text_of_f64(x8) + "," + text_of_f64(x9))
  out = list_push<Text>(out, text_of_int(int_of_i32(neg)) + "," + text_of_int(int_bits(big)) + "," + text_of_int(int_of_u8(small)) + "," + flag(off) + "," + text_of_int(end))
  return out
}

"#;

const SHOWN: &str = "k;l;-1,-2147483648,255,yes;4294967295,-1,h,p12;\
0.5,1.5,2.5,3.5,4.5;5.5,6.5,7.5,8.5,9.5;-7,-2,200,no,99;";

/// The arguments of `show`, with `p`, `xs`, and `h` as they are named.
const SHOW_ARGS: &str = "0 - 1, i32_wrap(-2147483648), 0.5, 255, true, (), 4294967295, \
u64_bits(-1), h, 1.5, 2.5, 3.5, p, xs, [\"k\"], 4.5, 5.5, 6.5, 7.5, 8.5, i32_wrap(-7), \"l\", 9.5, \
u64_bits(-2), 200, false, 99";

/// A `main` with the names `p`, `xs`, and `h`, and `body`.
fn main_with(body: &str) -> String {
    format!(
        "function main() -> Unit
effects {{ io }}
{{
  const h = \"h\"
  const p = P {{ n: 2, t: \"p\" }}
  const xs = [7, 10]
{body}
  print(h + p.t + text_of_int(xs[0]))
}}
"
    )
}

#[test]
fn a_call_with_parameters_of_every_kind_past_the_registers_passes_each_value() {
    let main = main_with(&format!(
        "  print(texts(show({SHOW_ARGS})))\n  print(texts(show({SHOW_ARGS})))"
    ));
    let src = format!("{TYPES}{SHOW}{main}");
    let o = agree_at_every_limit(&src);
    assert_eq!(o.output, format!("{SHOWN}\n{SHOWN}\nhp7\n"));
    let ws = workspace(&[("t.rift", &src)]);
    let show = form(&ws, "show");
    let borrowed = show.matches(": &Value").count();
    assert_eq!(borrowed, 3, "{show}");
}

#[test]
fn a_run_that_starts_at_a_function_with_many_parameters_gets_each_argument() {
    let src = format!("{TYPES}{SHOW}{}", main_with(""));
    let ws = workspace(&[("t.rift", &src)]);
    let show = ws.lookup("t", "show").unwrap();
    let list = |xs: Vec<Value>| Value::List(Items::from(xs));
    let args = vec![
        Value::Int(-1),
        Value::Int(i32::MIN as i64),
        Value::F64(0.5),
        Value::Int(255),
        Value::Bool(true),
        Value::Unit,
        Value::Int(u32::MAX as i64),
        Value::Int(-1),
        Value::text("h"),
        Value::F64(1.5),
        Value::F64(2.5),
        Value::F64(3.5),
        Value::Record(Fields::from(vec![Value::Int(2), Value::text("p")])),
        list(vec![Value::Int(7), Value::Int(10)]),
        list(vec![Value::text("k")]),
        Value::F64(4.5),
        Value::F64(5.5),
        Value::F64(6.5),
        Value::F64(7.5),
        Value::F64(8.5),
        Value::Int(-7),
        Value::text("l"),
        Value::F64(9.5),
        Value::Int(-2),
        Value::Int(200),
        Value::Bool(false),
        Value::Int(99),
    ];
    let whole = agree_entry(&ws, show, &args, None, "show");
    let shown = whole.result.as_ref().unwrap();
    for part in SHOWN.split_terminator(';') {
        assert!(shown.contains(&format!("{part:?}")), "{part} in {shown}");
    }
    let counts = |args: &[Value]| -> Vec<Option<usize>> { args.iter().map(Value::count).collect() };
    let start = counts(&args);
    for limit in 1..=whole.steps {
        agree_entry(&ws, show, &args, Some(limit), "show");
        assert_eq!(counts(&args), start, "limit {limit}");
    }
}

/// Parameters named `prefix0`, `prefix1`, and so on, of type `ty`.
fn params(prefix: &str, ty: &str, n: usize) -> String {
    joined(n, |i| format!("{prefix}{i}: {ty}"))
}

fn joined(n: usize, f: impl Fn(usize) -> String) -> String {
    (0..n).map(f).collect::<Vec<_>>().join(", ")
}

/// Recursive functions with `n` integers, `n` `F64`s, `n` texts they borrow, and `n`
/// texts they take, whose calls pass every value one place on, so the moves of a call
/// form cycles through the registers and the words in memory; and a pair that trades
/// the first and the last place.
fn rotations(n: usize) -> String {
    let next = |p: &str| joined(n, |i| format!("{p}{}", (i + 1) % n));
    let sum = |p: &str| {
        (0..n).fold(String::from("0"), |s, i| {
            format!("({s} * 3 + {p}{i}) % 1000003")
        })
    };
    let fsum = |p: &str| (0..n).fold(String::from("0.0"), |s, i| format!("({s} * 0.5 + {p}{i})"));
    let text = (0..n).fold(String::from("\"\""), |s, i| format!("{s} + t{i}"));
    let trade = |p: &str| {
        joined(n, |i| {
            let from = if i == 0 {
                n - 1
            } else if i == n - 1 {
                0
            } else {
                i
            };
            format!("{p}{from}")
        })
    };
    let texts = joined(n, |i| format!("\"{}\"", (b'a' + (i % 26) as u8) as char));
    let list = joined(n, |i| format!("t{i}"));
    format!(
        "{TYPES}function turn(k: I64, {ints}, {fs}) -> F64 {{
  if k == 0 {{
    return f64_of_int({isum}) + {fsum}
  }}
  return turn(k - 1, {inext}, {fnext}) + 1.0
}}

function swap({fs}, k: I64, {ints}) -> F64 {{
  if k == 0 {{
    return f64_of_int({isum}) + {fsum}
  }}
  return swap({ftrade}, k - 1, {itrade})
}}

function lent(k: I64, {ts}) -> Text {{
  if k == 0 {{
    return {text}
  }}
  return lent(k - 1, {tnext}) + t0
}}

function taken(k: I64, {ts}) -> List<Text> {{
  if k == 0 {{
    return [{list}]
  }}
  return taken(k - 1, {tnext})
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_f64(turn(7, {iargs}, {fargs})))
  print(text_of_f64(swap({fargs}, 3, {iargs})))
  print(lent(5, {texts}))
  print(texts(taken(5, {texts})))
  const a = text_of_int({n})
  print(texts(taken(2, {same})))
  print(a)
}}
",
        ints = params("i", "I64", n),
        fs = params("f", "F64", n),
        ts = params("t", "Text", n),
        isum = sum("i"),
        fsum = fsum("f"),
        inext = next("i"),
        fnext = joined(n, |i| format!("f{}", (i + n - 1) % n)),
        itrade = trade("i"),
        ftrade = trade("f"),
        tnext = next("t"),
        iargs = joined(n, |i| (i * i + 1).to_string()),
        fargs = joined(n, |i| format!("{i}.25")),
        same = joined(n, |_| "a".into()),
    )
}

#[test]
fn recursive_calls_that_move_every_argument_one_place_on_agree_at_every_limit() {
    for n in [8, 9, 10, 13, 20] {
        let o = agree_at_every_limit(&rotations(n));
        let lines: Vec<&str> = o.output.lines().collect();
        let letter = |i: usize| (b'a' + (i % n) as u8) as char;
        let want: String = (0..n).map(|i| format!("{};", letter(i + 5))).collect();
        assert_eq!(lines[3], want);
        // `lent` adds its first text after each of its five calls, the innermost first.
        let mut want: String = (0..n).map(|i| letter(i + 5)).collect();
        want.extend((0..5).rev().map(letter));
        assert_eq!(lines[2], want);
    }
}

/// `fails` stops with each error, by `how`, while it holds values it took and values it
/// borrows, some of them passed in memory.
const STOPS: &str = r#"function fails(how: I64, a: I64, b: I64, c: I64, d: I64, e: I64, n: I64, z: I64, small: U8, narrow: I32, xs: List<I64>, p: P, kept: List<Text>, t: Text) -> I64 {
  const all = list_push<Text>(kept, t)
  if how == 1 {
    return n / z
  }
  if how == 2 {
    return int_of_u8(small + 1)
  }
  if how == 3 {
    return int_of_i32(narrow - 1)
  }
  if how == 4 {
    return xs[n]
  }
  if how == 5 {
    return fails(how, b, c, d, e, a, z, n, small, narrow, xs, p, all, t)
  }
  return a + b + c + d + e + p.n + list_length<Text>(all)
}

function through(how: I64, p: P) -> I64 {
  const mine = ["m", p.t]
  const x = fails(how, 1, 2, 3, 4, 5, 9, 0, 255, i32_wrap(-2147483648), [1, 2], p, mine, "t")
  return x + list_length<Text>(mine)
}

"#;

#[test]
fn a_stop_in_a_callee_with_many_parameters_gives_the_same_error_and_leaks_nothing() {
    let errors = [
        "division by zero",
        "integer overflow",
        "integer overflow",
        "index",
        "stack overflow",
    ];
    for (i, error) in errors.into_iter().enumerate() {
        let how = i + 1;
        let main = main_with(&format!(
            "  print(text_of_int(through(0, p)))\n  print(text_of_int(through({how}, p)))"
        ));
        let src = format!("{TYPES}{STOPS}{main}");
        let o = if error == "stack overflow" {
            let ws = workspace(&[("t.rift", &src)]);
            let main = vm::find_entry(&ws, None).unwrap();
            for limit in (1..60).chain([1000, 50_001]) {
                agree_entry(&ws, main, &[], Some(limit), &src);
            }
            let o = agree_entry(&ws, main, &[], None, &src);
            for mode in MODES {
                run_entry(&ws, main, Vec::new(), mode, None);
                let before = live();
                run_entry(&ws, main, Vec::new(), mode, None);
                assert_eq!(live(), before, "{mode:?} leaks");
            }
            o
        } else {
            agree_at_every_limit(&src)
        };
        assert_eq!(o.output, "22\n");
        assert!(message_of(&o).contains(error), "{how}: {o:?}");
    }
}

/// A function value with 14 captures and 11 parameters, one with captures alone, and a
/// named function with 27 parameters as a value.
#[test]
fn function_values_with_many_captures_and_parameters_get_each_value() {
    let body = format!(
        r#"  const c0 = xs[0]
  const c1 = i32_wrap(xs[1])
  const c2 = xs[0] == 7
  const c3 = f64_of_int(xs[0])
  const c4 = h + "4"
  const c5 = [h, "5"]
  const c6 = u64_bits(0 - xs[0])
  const c7 = u8_wrap(xs[1])
  const c8 = c3 + 0.5
  const c9 = xs[0] * 3
  const c10 = xs[0] * 4
  const f = fn(a: I64, x: F64, b: Bool, t: Text, d: I32, u: Unit, e: I64, g: I64, i: I64, j: I64, k: I64, q: P, ts: List<Text>) -> Text {{
    const all = list_push<Text>(ts, t + c4 + p.t + q.t)
    return texts(all) + texts(c5) + text_of_int(a + c0 + int_of_i32(c1 + d) + int_bits(c6) + int_of_u8(c7)) + flag(b) + flag(c2) + text_of_f64(x + c3 * c8) + text_of_int(e - g * i + j - k + c9 * c10 + xs[1] + q.n)
  }}
  print(f(1, 2.5, false, "t", 3, (), 4, 5, 6, 7, 8, P {{ n: 9, t: "q" }}, ["z"]))
  print(f(10, 0.5, true, h, 30, (), 40, 50, 60, 70, 80, p, c5))
  const only = fn() -> Text {{ return c4 + texts(c5) + text_of_int(c0 + c9 + c10 + int_of_i32(c1) + int_of_u8(c7) + int_bits(c6)) + flag(c2) + text_of_f64(c3 - c8) + p.t + text_of_int(xs[1]) }}
  print(only())
  const mapped = list_map<I64, Text>(xs, fn(v: I64) -> Text {{ return text_of_int(v + c0 + c9 + c10) + c4 + texts(c5) + text_of_f64(c3 + c8) + p.t + flag(c2) + text_of_int(int_of_i32(c1) + int_of_u8(c7) + int_bits(c6)) }})
  print(texts(mapped))
  const named = show
  print(texts(named({SHOW_ARGS})))"#
    );
    let src = format!("{TYPES}{SHOW}{}", main_with(&body));
    let o = agree_at_every_limit(&src);
    let lines: Vec<&str> = o.output.lines().collect();
    // 1 + 7 + (10 + 3) - 7 + 10 = 24, 2.5 + 7 * 7.5 = 55, and
    // 4 - 5 * 6 + 7 - 8 + 21 * 28 + 10 + 9 = 580.
    assert_eq!(lines[0], "z;th4pq;h;5;24noyes55.0580");
    assert_eq!(lines[4], SHOWN);
}

/// Function values one inside another at `list_update`, past the depth that lowering
/// writes in place, so the innermost are called as `Op::CallLambda` with their captures
/// as arguments; the innermost reads ten numbers, six `F64`s, and three owned values.
#[test]
fn a_function_value_called_in_the_form_gets_its_captures_past_the_registers() {
    const DEPTH: usize = 6;
    let ty = |n: usize| (0..n).fold("I64".to_string(), |t, _| format!("List<{t}>"));
    let ints = (0..10).fold("a1".to_string(), |s, i| format!("({s} * 2 + i{i})"));
    let floats = (0..10).fold("0.0".to_string(), |s, i| format!("({s} + f{i}) * 2.0"));
    let mut body = format!(
        "return {ints} + int_of_f64({floats}) + p.n + text_length(t) + list_length<Text>(list_push<Text>(ts, t)) + 1 / i9"
    );
    for k in 1..=DEPTH {
        let inner = ty(k - 1);
        body = format!(
            "return list_update<{inner}>(a{}, 0, fn(a{k}: {inner}) -> {inner} {{\n  {body}\n}})",
            k + 1
        );
    }
    let call = |last: usize| {
        format!(
            "nest(v, {}, {}, p, h, [h])",
            joined(10, |i| if i == 9 { last } else { i + 1 }.to_string()),
            joined(10, |i| format!("{i}.0"))
        )
    };
    let value = (0..DEPTH).fold("5".to_string(), |v, _| format!("[{v}, {v}]"));
    let first = |v: &str| (0..DEPTH).fold(v.to_string(), |v, _| format!("{v}[0]"));
    let src = format!(
        "{TYPES}function nest(a{top}: {outer}, {i}, {f}, p: P, t: Text, ts: List<Text>) -> {outer} {{\n{body}\n}}\n\n{main}",
        top = DEPTH + 1,
        outer = ty(DEPTH),
        i = params("i", "I64", 10),
        f = params("f", "F64", 10),
        main = main_with(&format!(
            "  const v = {value}\n  const w = {}\n  print(text_of_int({}))\n  const z = {}\n  print(text_of_int({}))",
            call(10),
            first("w"),
            call(0),
            first("z"),
        )),
    );
    let ws = workspace(&[("t.rift", &src)]);
    assert!(
        form(&ws, "nest").contains("lambda"),
        "{}",
        form(&ws, "nest")
    );
    let o = agree_at_every_limit(&src);
    let ints = (0..10).fold(5, |s, i| s * 2 + i + 1);
    let floats = (0..10).fold(0, |s, i| (s + i) * 2);
    assert_eq!(o.output, format!("{}\n", ints + floats + 2 + 1 + 2));
    assert!(message_of(&o).contains("division by zero"), "{o:?}");
}

#[test]
fn a_spawned_call_with_many_parameters_gets_each_value_on_any_number_of_threads() {
    let body = format!(
        r#"  const a = spawn show({SHOW_ARGS})
  const b = spawn show({SHOW_ARGS})
  const c = spawn outer(0, 1, 2, 3, 4, 5, 6, 7, 8, h, p, [h])
  print(texts(wait<List<Text>>(b)))
  print(text_of_int(wait<I64>(c)))
  print(texts(wait<List<Text>>(a)))
  const left = spawn printed(1, 2, 3, 4, 5, 6, 7, 8, 9, h, 0.5)
  const d = spawn outer(1, 1, 2, 3, 4, 5, 6, 7, 0, h, p, [h])
  print(text_of_int(wait<I64>(d)))"#
    );
    let src = format!(
        "{TYPES}{SHOW}function printed(a: I64, b: I64, c: I64, d: I64, e: I64, f: I64, g: I64, h: I64, i: I64, t: Text, x: F64) -> Unit
effects {{ io }}
{{
  print(t + text_of_int(a - b - c - d - e - f - g - h - i) + text_of_f64(x))
}}

function outer(k: I64, a: I64, b: I64, c: I64, d: I64, e: I64, f: I64, g: I64, z: I64, t: Text, p: P, ts: List<Text>) -> I64 {{
  if k == 3 {{
    return (a * 10 + b * 20 + c * 30 + d * 40 + e * 50 + f * 60 + g * 70) / z + list_length<Text>(list_push<Text>(ts, t))
  }}
  const inner = spawn outer(k + 1, b, a, d, c, f, e, g, z, t, p, ts)
  return wait<I64>(inner) + p.n
}}

{}",
        main_with(&body)
    );
    let o = agree_at_every_limit(&src);
    assert!(message_of(&o).contains("division by zero"), "{o:?}");
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for limit in [
            None,
            Some(o.steps / 3),
            Some(o.steps / 2),
            Some(o.steps - 1),
        ] {
            let one = run_entry(&ws, main, Vec::new(), mode, limit).0;
            agree_on_threads(&ws, main, mode, limit, &one, &src);
        }
    }
}

/// A function with 40 integers and 40 texts that calls itself through a function value
/// with 80 captures, so each level is a value entry, which copies the captures and the
/// words in memory, and its target: down to the nesting limit the frames stay inside the
/// stack that was sized for them. With `n` levels it ends.
#[test]
fn calls_with_many_words_in_memory_reach_the_nesting_limit_inside_the_stack() {
    let pass = |p: &str| joined(40, |i| format!("{p}{}", (i + 1) % 40));
    let sum = (0..40).fold("0".to_string(), |s, i| {
        format!("{s} + i{i} * {i} + text_length(t{i})")
    });
    let program = |k: usize| {
        format!(
            "{TYPES}function deep(k: I64, {}, {}) -> I64 {{
  if k == 0 {{
    return {sum}
  }}
  const next = fn(n: I64) -> I64 {{ return deep(n, {}, {}) }}
  return next(k - 1)
}}

{}",
            params("i", "I64", 40),
            params("t", "Text", 40),
            pass("i"),
            pass("t"),
            main_with(&format!(
                "  print(text_of_int(deep({k}, {}, {})))",
                joined(40, |i| i.to_string()),
                joined(40, |_| "h".into())
            )),
        )
    };
    let o = agree_at_every_limit(&program(40));
    let sum: usize = (0..40).map(|i| i * i + 1).sum();
    assert_eq!(o.output, format!("{sum}\nhp7\n"));
    let src = program(1_000_000);
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    let o = agree_entry(&ws, main, &[], None, "deep");
    assert!(message_of(&o).contains("stack overflow"), "{o:?}");
}

/// Each level of `level` is a value entry and its target, with 34 words in memory below
/// both. `start` passes two numbers in all the places, so its frame is no larger than
/// that of `level`, and the nesting limit needs nearly all of the stack.
#[test]
fn calls_by_value_with_words_in_memory_reach_the_nesting_limit_inside_the_stack() {
    let src = format!(
        "module t

type Step = record {{
  f: fn(Step, I64, {}) -> I64
}}

function level(s: Step, k: I64, {}) -> I64 {{
  if k == 0 {{
    return i0 + i39 * 100
  }}
  return s.f(s, k - 1, {})
}}

function start(s: Step, k: I64, a: I64, b: I64) -> I64 {{
  return s.f(s, k, {args})
}}

function main() -> Unit
effects {{ io }}
{{
  const s = Step {{ f: level }}
  print(text_of_int(start(s, 40, 1, 5)))
  print(text_of_int(start(s, 1000000, 1, 5)))
}}
",
        joined(40, |_| "I64".into()),
        params("i", "I64", 40),
        joined(40, |i| format!("i{}", (i + 1) % 40)),
        args = joined(40, |i| if i.is_multiple_of(2) { "a" } else { "b" }.into()),
    );
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    let o = agree_entry(&ws, main, &[], None, &src);
    assert_eq!(o.output, "501\n");
    assert!(message_of(&o).contains("stack overflow"), "{o:?}");
}

/// Tasks that each wait for the next, 600 deep, run nested on one stack by their `wait`.
#[test]
fn nested_jobs_with_words_in_memory_run_in_their_waiters() {
    let names = joined(12, |i| format!("i{}", (i + 5) % 12));
    let sum = (0..12).fold("0".to_string(), |s, i| format!("{s} + i{i} * {i}"));
    let src = format!(
        "{TYPES}function chain(k: I64, {}, x: F64, t: Text, ts: List<Text>) -> I64 {{
  if k == 0 {{
    return {sum} + int_of_f64(x) + text_length(t) + list_length<Text>(list_push<Text>(ts, t))
  }}
  const next = spawn chain(k - 1, {names}, x, t, ts)
  return wait<I64>(next)
}}

{}",
        params("i", "I64", 12),
        main_with(&format!(
            "  print(text_of_int(chain(600, {}, 3.0, h, [h])))",
            joined(12, |i| i.to_string())
        )),
    );
    let ws = workspace(&[("t.rift", &src)]);
    let main = vm::find_entry(&ws, None).unwrap();
    let o = agree_entry(&ws, main, &[], None, &src);
    assert_eq!(o.output, format!("{}\nhp7\n", 506 + 3 + 1 + 2));
    for limit in [1, 2, 3, 50, 700, 1201, o.steps - 1] {
        agree_entry(&ws, main, &[], Some(limit), &src);
    }
    for mode in MODES {
        run_entry(&ws, main, Vec::new(), mode, None);
        let before = live();
        run_entry(&ws, main, Vec::new(), mode, None);
        run_entry(&ws, main, Vec::new(), mode, Some(700));
        assert_eq!(live(), before, "{mode:?} leaks");
        agree_on_threads(&ws, main, mode, None, &o, &src);
    }
}

/// `f` has `requires` lines on parameters in memory. `proved` calls it with values the
/// checker proves them from, `open` does not.
const REQUIRES: &str = r#"function f(a: I64, b: I64, c: I64, d: I64, e: I64, g: I64, h: I64, i: I64, low: I64, x: F64, high: I64, t: Text, ts: List<Text>) -> I64
requires low <= high
requires high < 1000
{
  return a - b - c - d - e - g - h - i + (high - low) * 100 + text_length(t) + list_length<Text>(list_push<Text>(ts, t)) + int_of_f64(x)
}

function proved_call(t: Text, n: I64) -> I64 {
  if n > 0 && n < 500 {
    return f(1, 2, 3, 4, 5, 6, 7, 8, n, 2.0, n + 5, t, [t])
  }
  return 0
}

function open_call(t: Text, low: I64, high: I64) -> I64 {
  return f(1, 2, 3, 4, 5, 6, 7, 8, low, 2.0, high, t, [t])
}

"#;

#[test]
fn requires_lines_on_parameters_in_memory_are_checked_or_proved_by_the_call() {
    let run = |high: i64| {
        let main = main_with(&format!(
            "  print(text_of_int(proved_call(h, xs[0])))\n  print(text_of_int(open_call(h, xs[0], xs[1])))\n  print(text_of_int(open_call(h, xs[0], {high})))"
        ));
        format!("{TYPES}{REQUIRES}{main}")
    };
    let o = agree_at_every_limit(&run(8));
    assert_eq!(o.output, "471\n271\n71\nhp7\n");
    let o = agree_at_every_limit(&run(6));
    assert_eq!(o.output, "471\n271\n");
    assert!(message_of(&o).contains("requires"), "{o:?}");
    let ws = workspace(&[("t.rift", &run(8))]);
    let call = |name: &str| {
        let form = form(&ws, name);
        let line = form.lines().find(|l| l.contains("call t.f(")).unwrap();
        line.contains("proved")
    };
    assert!(call("proved_call") && !call("open_call"));
}

#[test]
fn a_caller_generated_after_its_callee_passes_the_words_in_memory_through_the_veneer() {
    let main = main_with(
        "  print(text_of_int(proved_call(h, xs[0]) + open_call(h, xs[0], xs[1])))\n  print(texts(show(ARGS)))",
    )
    .replace("ARGS", SHOW_ARGS);
    let mut ws = workspace(&[("t.rift", &format!("{TYPES}{SHOW}{REQUIRES}{main}"))]);
    let entry = vm::find_entry(&ws, None).unwrap();
    let o = agree_entry(&ws, entry, &[], None, "before the edits");
    assert_eq!(o.output, format!("742\n{SHOWN}\nhp7\n"));
    let batches = ws.code_batches();
    for (name, from, to) in [
        ("proved_call", "8, n, 2.0", "9, n, 2.0"),
        ("open_call", "8, low, 2.0", "8, low, 5.0"),
        ("main", "print(h + p.t", "print(p.t"),
    ] {
        let id = ws.lookup("t", name).unwrap();
        let text = ws.def_text(id);
        assert!(text.contains(from));
        ws.replace_def(id, text.replace(from, to));
    }
    assert!(ws.errors().is_empty(), "{:#?}", ws.errors());
    let compiled = ws.functions_compiled();
    let o = agree_entry(&ws, entry, &[], None, "after the edits");
    assert_eq!(o.output, format!("744\n{SHOWN}\np7\n"));
    if MACHINE_CODE {
        assert_eq!(ws.code_batches(), batches + 1);
        assert_eq!(ws.functions_compiled(), compiled + 3);
    }
    for limit in 1..=o.steps {
        agree_entry(&ws, entry, &[], Some(limit), "after the edits");
    }
}

/// Functions whose first test ends the call: machine code returns before it makes a frame,
/// from the places the caller put the arguments in. Each calls itself on its other side.
const FIRST_TESTS: &str = r#"type Shape = union {
  Empty
  Point(I64)
  Both(Shape, Shape)
}

function least(a: I64, n: I64) -> I64 {
  if n < 2 { return a }
  return least(n, n - 1) + 1
}

function least_last(n: I64) -> I64 {
  if n >= 2 { return least_last(n - 1) + 1 }
  return n
}

function large(n: I64) -> I64 {
  if n > 1000000007 { return -5000000000 }
  return large(n * 1000) + 1
}

function narrow(n: U8, m: I32) -> I32 {
  if n == 200 { return m }
  return narrow(n + 1, m - 1)
}

function high(n: U64) -> U64 {
  if n > 9300000000000000000 { return n }
  return high(n * 2 + 1)
}

function float(x: F64, y: F64, n: I64) -> F64 {
  if x < y { return y }
  return float(x - 1.0, y, n + 1) + 0.5
}

function constant(x: F64, y: F64) -> F64 {
  if x != y { return 2.25 }
  return constant(x + 1.0, y) * 2.0
}

function flag(done: Bool, n: I64) -> Bool {
  if done { return done }
  return !flag(n == 0, n - 1)
}

function no_flag(more: Bool, n: I64) -> Bool {
  if !more { return true }
  return !no_flag(n != 0, n - 1)
}

function nothing(n: I64) -> Unit effects { io } {
  if n == 0 { return () }
  print("nothing " + text_of_int(n))
  nothing(n - 1)
}

function built(n: I64, so_far: Text) -> Text {
  if n == 0 { return so_far }
  return built(n - 1, so_far + text_of_int(n))
}

function given_up(n: I64, unread: Text, so_far: Text) -> Text {
  if n == 0 { return so_far }
  return given_up(n - 1, so_far, so_far + unread)
}

function found(n: I64) -> Option<Text> {
  if n == 0 { return None }
  match found(n - 1) {
    None => return Some("some")
    Some(t) => return Some(t + "!")
  }
}

function points(s: Shape) -> I64 {
  match s {
    Shape.Empty => return 0
    Shape.Point(n) => return n
    Shape.Both(a, b) => return points(a) + points(b)
  }
}

function empties(s: Shape, a: I64) -> I64 {
  if match s { Shape.Point(_) => true _ => false } { return a }
  match s {
    Shape.Both(l, r) => return empties(l, a + 1) * 2 + empties(r, a)
    _ => return 1
  }
}

function in_memory(a: I64, b: I64, c: I64, d: I64, e: I64, f: I64, g: I64, h: I64, last: I64, n: I64) -> I64 {
  if n <= 0 { return last }
  return in_memory(b, c, d, e, f, g, h, last, a, n - 1)
}

function text_in_memory(a: I64, b: I64, c: I64, d: I64, e: I64, f: I64, g: I64, h: I64, last: Text, n: I64) -> Text {
  if n <= 0 { return last }
  return text_in_memory(b, c, d, e, f, g, h, a, last + text_of_int(a), n - 1)
}

function same(a: I64, b: I64) -> I64 {
  if a == b { return 1 }
  return same(a + 1, b) + 1
}

function limited(n: I64) -> I64
  requires n >= 0
{
  if n == 0 { return 7 }
  return limited(n - 1)
}"#;

#[test]
fn calls_that_end_at_the_first_test_return_the_same_in_every_mode_at_every_step_limit() {
    let body = r#"  print(text_of_int(least(1, 0)) + " " + text_of_int(least(9, 5)) + " " + text_of_int(least_last(4)))
  print(text_of_int(large(3)) + " " + text_of_int(int_of_i32(narrow(197, -4))) + " " + text_of_int(int_bits(high(5))))
  const nan = 0.0 / 0.0
  print(text_of_f64(float(3.0, 1.0, 0)) + " " + text_of_f64(constant(4.0, 4.0)) + " " + text_of_f64(constant(nan, nan)))
  for b in [flag(true, 1), flag(false, 2), no_flag(false, 1), no_flag(true, 3)] { print(if b { "yes" } else { "no" }) }
  nothing(2)
  print(built(3, "<") + built(0, "kept") + given_up(2, "u", "v") + given_up(0, "gone", "last"))
  print(match found(0) { None => "none" Some(t) => t } + match found(3) { None => "none" Some(t) => t })
  const both = Shape.Both(Shape.Both(Shape.Empty, Shape.Point(4)), Shape.Point(5))
  print(text_of_int(points(both)) + " " + text_of_int(points(Shape.Empty)) + " " + text_of_int(empties(both, 3)))
  print(text_of_int(in_memory(1, 2, 3, 4, 5, 6, 7, 8, 9, 4)) + " " + text_in_memory(1, 2, 3, 4, 5, 6, 7, 8, "t", 3))
  print(text_of_int(same(3, 6)) + " " + text_of_int(limited(2)))
  const called = [least, same]
  for f in called { print(text_of_int(f(1, 1))) }"#;
    let src = format!(
        "module t\n\n{FIRST_TESTS}\n\nfunction main() -> Unit effects {{ io }} {{\n{body}\n}}\n"
    );
    let o = agree_at_every_limit(&src);
    assert_eq!(o.result.as_deref(), Ok("Unit"), "{o:?}");
    assert_eq!(
        o.output,
        "1 6 4\n-4999999997 -7 -4611686018427387905\n2.5 4.5 2.25\nyes\nno\nyes\nyes\n\
         nothing 2\nnothing 1\n<321keptvuvlast\nnonesome!!\n9 0 15\n4 t123\n4 7\n1\n1\n"
    );
}

#[test]
fn examples_and_laws_call_functions_with_many_parameters_in_every_mode() {
    let names = joined(10, |i| format!("a{i}"));
    let sum = (0..10).fold("0".to_string(), |s, i| {
        format!("(s * 3 + a{i} % 100)").replace('s', &s)
    });
    let src = format!(
        "module t

function mix({ints}, x: F64, t: Text) -> I64
example mix(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 0.5, \"ab\") == 44283
example mix(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 0.5, \"\") == 0
{{
  return {sum} + text_length(t) - int_of_f64(x)
}}

law mix_counts_its_text({ints}, x: Bool, t: Text)
{{
  return mix({names}, 1.0, t) == mix({names}, 1.0, \"\") + text_length(t)
}}

law mix_is_small({ints}, t: Text)
requires a9 > 0
{{
  return mix({names}, 1.0, t) + a9 % 100 < 50
}}
",
        ints = params("a", "I64", 10),
    );
    let checked = |native: Native| {
        let mut ws = Workspace::build(vec![("t.rift".into(), src.clone())], 1).0;
        assert!(ws.errors().is_empty(), "{:#?}", ws.errors());
        ws.examples_native = Some(native);
        ws.run_examples();
        let mut out = common::normalized_with_repairs(&ws).join("\n");
        out.push_str(&format!(
            "\n{:?} {:?}",
            ws.example_counts(),
            ws.law_counts()
        ));
        out
    };
    let off = checked(Native::Off);
    assert!(off.ends_with("(2, 1) (2, 1)"), "{off}");
    for native in MODES {
        assert_eq!(checked(native), off, "{native:?}");
        let before = live();
        checked(native);
        assert_eq!(live(), before, "{native:?} leaks");
    }
}

/// A program whose `sum` has `n` parameters: integers and `F64`s in turn.
fn with_parameters(n: usize) -> String {
    let ty = |i: usize| if i.is_multiple_of(2) { "I64" } else { "F64" };
    let sum = (0..n).fold("0".to_string(), |s, i| {
        if i.is_multiple_of(2) {
            format!("{s} + p{i} * {i}")
        } else {
            format!("{s} + int_of_f64(p{i}) * {i}")
        }
    });
    let args = joined(n, |i| {
        if i.is_multiple_of(2) {
            i.to_string()
        } else {
            format!("{i}.0")
        }
    });
    format!(
        "{TYPES}function sum({}) -> I64 {{\n  return {sum}\n}}\n\n{}",
        joined(n, |i| format!("p{i}: {}", ty(i))),
        main_with(&format!(
            "  const f = sum\n  print(text_of_int(sum({args})))\n  print(text_of_int(f({args})))"
        )),
    )
}

#[test]
fn a_graph_has_machine_code_up_to_128_parameters_and_agrees_past_them() {
    for n in [8, 9, 16, 17, 18, 19, 40, 127, 128, 129, 200] {
        let src = with_parameters(n);
        let ws = workspace(&[("t.rift", &src)]);
        let main = vm::find_entry(&ws, None).unwrap();
        let (off, _) = run_entry(&ws, main, Vec::new(), Native::Off, None);
        let sum: usize = (0..n).map(|i| i * i).sum();
        assert_eq!(off.output, format!("{sum}\n{sum}\nhp7\n"));
        for mode in [Native::Tir, Native::Typed] {
            let (o, stats) = run_entry(&ws, main, Vec::new(), mode, None);
            assert_eq!(o, off, "{n} parameters in {mode:?}");
            let machine = MACHINE_CODE && mode == Native::Typed && n <= 128;
            assert_eq!(ran_machine_code(&stats), machine, "{n} parameters");
        }
    }
}

/// The kinds of the parameters and values of a generated program.
#[derive(Clone, Copy, PartialEq)]
enum Ty {
    Int,
    Narrow,
    Byte,
    Bool,
    Float,
    Text,
    Record,
    List,
    Unit,
}

impl Ty {
    const ALL: [Ty; 9] = [
        Ty::Int,
        Ty::Float,
        Ty::Text,
        Ty::Narrow,
        Ty::Byte,
        Ty::Bool,
        Ty::Record,
        Ty::List,
        Ty::Unit,
    ];

    fn name(self) -> &'static str {
        match self {
            Ty::Int => "I64",
            Ty::Narrow => "I32",
            Ty::Byte => "U8",
            Ty::Bool => "Bool",
            Ty::Float => "F64",
            Ty::Text => "Text",
            Ty::Record => "P",
            Ty::List => "List<Text>",
            Ty::Unit => "Unit",
        }
    }

    /// `value` as a text.
    fn shown(self, value: &str) -> String {
        match self {
            Ty::Int => format!("text_of_int({value})"),
            Ty::Narrow => format!("text_of_int(int_of_i32({value}))"),
            Ty::Byte => format!("text_of_int(int_of_u8({value}))"),
            Ty::Bool => format!("flag({value})"),
            Ty::Float => format!("text_of_f64({value})"),
            Ty::Text => value.to_string(),
            Ty::Record => format!("{value}.t + text_of_int({value}.n)"),
            Ty::List => format!("texts({value})"),
            Ty::Unit => "\"u\"".to_string(),
        }
    }

    fn constant(self, rng: &mut Rng) -> String {
        let n = rng.below(200);
        match self {
            Ty::Int => format!("{n}"),
            Ty::Narrow => format!("i32_wrap(0 - {n})"),
            Ty::Byte => format!("u8_wrap({n})"),
            Ty::Bool => format!("(k == {})", n % 4),
            Ty::Float => format!("{n}.5"),
            Ty::Text => format!("\"t{n}\""),
            Ty::Record => format!("P {{ n: {n}, t: \"r{n}\" }}"),
            Ty::List => format!("[\"l{n}\", \"m\"]"),
            Ty::Unit => "()".to_string(),
        }
    }
}

/// An argument of type `ty`: mostly a parameter of the caller of that type, whichever
/// place it has, else a constant or a value made from a parameter.
fn argument(rng: &mut Rng, ty: Ty, own: &[Ty]) -> String {
    let same: Vec<usize> = (0..own.len()).filter(|&i| own[i] == ty).collect();
    if same.is_empty() || rng.chance(15) {
        return ty.constant(rng);
    }
    let p = format!("p{}", same[rng.below(same.len() as u64) as usize]);
    if !rng.chance(25) {
        return p;
    }
    match ty {
        Ty::Int => format!("({p} * 3 + k) % 1000"),
        Ty::Float => format!("({p} + 0.25)"),
        Ty::Text => format!("({p} + \"+\")"),
        Ty::Record => format!("P {{ ..{p}, n: k }}"),
        Ty::List => format!("list_push<Text>({p}, \"x\")"),
        _ => p,
    }
}

/// Four functions with 9 to 24 parameters of random types that call each other with
/// their own parameters in random places, directly, through a function value with
/// captures, and in a task, and return some of what they hold.
fn generated(rng: &mut Rng) -> String {
    let signatures: Vec<Vec<Ty>> = (0..4)
        .map(|_| {
            // Few types in some functions, so one sort of register runs out early.
            let types = 2 + rng.below(8);
            (0..9 + rng.below(16))
                .map(|_| Ty::ALL[rng.below(types) as usize])
                .collect()
        })
        .collect();
    let mut src = TYPES.to_string();
    for (i, own) in signatures.iter().enumerate() {
        let shown = (own.iter().enumerate())
            .map(|(j, ty)| ty.shown(&format!("p{j}")))
            .collect::<Vec<_>>()
            .join(" + \" \" + ");
        src.push_str(&format!(
            "function f{i}(k: I64, {}) -> Text {{\n  if k <= 0 {{\n    return {shown}\n  }}\n  var out = \"{i}:\"\n",
            joined(own.len(), |j| format!("p{j}: {}", own[j].name()))
        ));
        for _ in 0..1 + rng.below(2) {
            let to = rng.below(4) as usize;
            let args: Vec<String> = (signatures[to].iter())
                .map(|&ty| argument(rng, ty, own))
                .collect();
            let call = format!("f{to}(k - 1, {})", args.join(", "));
            src.push_str(&match rng.below(5) {
                0 => format!("  out = out + wait<Text>(spawn {call})\n"),
                1 => {
                    let n = rng.below(1000);
                    format!(
                        "  const g{n} = fn(j: I64, e: Text) -> Text {{ return {} + e }}\n  out = out + g{n}(k, \"!\")\n",
 call.replacen("k - 1", "j - 1", 1)                    )
                }
                2 => format!("  if k % 2 == 1 {{\n    out = {call} + out\n  }}\n"),
                _ => format!("  out = out + {call}\n"),
            });
        }
        let last = rng.below(own.len() as u64) as usize;
        src.push_str(&format!(
            "  return out + {}\n}}\n\n",
            own[last].shown(&format!("p{last}"))
        ));
    }
    let args = |rng: &mut Rng, i: usize| {
        let own: Vec<String> = signatures[i].iter().map(|ty| ty.constant(rng)).collect();
        own.join(", ")
    };
    let (a, b) = (args(rng, 0), args(rng, 1));
    src.push_str(&format!(
        "function main() -> Unit\neffects {{ io }}\n{{\n  const k = 3\n  print(f0(k, {a}))\n  print(f1(2, {b}))\n}}\n"
    ));
    src
}

#[test]
fn generated_programs_of_functions_with_many_parameters_agree_and_leak_nothing() {
    let mut rng = Rng(SEED ^ 0x9128);
    let mut in_full = 0;
    for n in 0..600 {
        let src = generated(&mut rng);
        let what = format!("program {n}:\n{src}");
        let ws = workspace(&[("t.rift", &src)]);
        let main = vm::find_entry(&ws, None).unwrap();
        let whole = agree_entry(&ws, main, &[], Some(20_000), &what);
        match &whole.result {
            Ok(_) => in_full += 1,
            Err(_) => assert!(by_step_limit(&whole), "{what}: {whole:?}"),
        }
        let limits: Vec<u64> = (0..6).map(|_| 1 + rng.below(whole.steps)).collect();
        for &limit in &limits {
            agree_entry(&ws, main, &[], Some(limit), &what);
        }
        for mode in MODES {
            let run = || {
                for limit in limits.iter().copied().chain([20_000]) {
                    run_entry(&ws, main, Vec::new(), mode, Some(limit));
                }
            };
            run();
            let before = live();
            run();
            assert_eq!(live(), before, "{mode:?} leaks: {what}");
        }
        if n % 20 == 0 {
            agree_on_threads(&ws, main, Native::Typed, None, &whole, &what);
        }
    }
    assert!(in_full >= 550, "{in_full} programs ran to their end");
}

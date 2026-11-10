//! Generic functions and function values in the typed form (plan 047). Each program runs
//! in the bytecode interpreter only (`off`) and in the typed interpreter (`tir`). The two
//! runs must print the same output, end the same way with the same error message and
//! frames, count the same steps, record the same trace, and report the same last `Err`.
//! The programs are in `common::values`. The same programs also run in `typed` mode,
//! where a graph that holds a function value has no machine code and runs in the typed
//! interpreter.
//!
//! This test binary counts the live allocations of each thread, as
//! `tests/review_shapes.rs` does, so a run in `tir` mode that leaks a value fails here.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use common::modes::*;
use common::owned::{agree_owned, agree_typed, qualifies};
use common::{numbers, values};
use rift::check::{Iface, SymbolId};
use rift::host::{LiveHost, ReplayHost, Returned, Trace, read_trace, write_trace};
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, ErrorPath, Limits, Native};

const M: Modes = Modes {
    base: Native::Off,
    new: Native::Tir,
};

/// The typed interpreter against `typed` mode.
const T: Modes = Modes {
    base: Native::Tir,
    new: Native::Typed,
};

thread_local! {
    /// Allocations made on this thread and not freed yet. Memory freed on another thread
    /// counts there.
    static LIVE: Cell<i64> = const { Cell::new(0) };
    /// Allocations and reallocations of at least `BIG` bytes made on this thread.
    static BIGS: Cell<u64> = const { Cell::new(0) };
}

/// The size from which an allocation counts in `BIGS`: larger than anything a run
/// allocates for itself, smaller than the lists of `CAPTURED_UPDATE`.
const BIG: usize = 1 << 20;

fn count(change: i64) {
    // During the thread's teardown the counter is gone; nothing is measured then.
    let _ = LIVE.try_with(|live| live.set(live.get() + change));
}

fn count_size(size: usize) {
    if size >= BIG {
        let _ = BIGS.try_with(|big| big.set(big.get() + 1));
    }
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
            count_size(layout.size());
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as in `alloc`.
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            count(1);
            count_size(layout.size());
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller passes memory this allocator gave, which `System` gave.
        unsafe { System.dealloc(ptr, layout) };
        count(-1);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: as in `dealloc`; a reallocation keeps the count of live allocations.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            count_size(new_size);
        }
        p
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn live() -> i64 {
    LIVE.with(Cell::get)
}

fn bigs() -> u64 {
    BIGS.with(Cell::get)
}

/// Each program with a `main` that ends the same way on every run, by name, with its
/// output and the start of the message it stops with, if it stops.
fn programs() -> Vec<(&'static str, String, &'static str, Option<&'static str>)> {
    vec![
        (
            "generics",
            values::GENERICS.to_string(),
            values::GENERICS_OUTPUT,
            Some("integer overflow"),
        ),
        (
            "get or",
            values::GET_OR.to_string(),
            values::GET_OR_OUTPUT,
            None,
        ),
        (
            "values",
            values::VALUES.to_string(),
            values::VALUES_OUTPUT,
            None,
        ),
        (
            "higher",
            values::HIGHER.to_string(),
            values::HIGHER_OUTPUT,
            Some("index 10 is outside the list (length 6)"),
        ),
        (
            "deep",
            values::deep(),
            "4\nnot a number: x\n",
            Some("division by zero"),
        ),
        ("err", values::err(), "12\n", None),
    ]
}

#[test]
fn each_program_agrees_and_runs_in_the_typed_form() {
    for (name, src, output, stops) in programs() {
        let (o, stats) = agree_owned(M, &program(&src), None);
        assert!(stats.entry_typed, "{name}");
        assert_eq!(o.output, output, "{name}");
        match stops {
            Some(want) => assert!(message(&o).starts_with(want), "{name}: {}", message(&o)),
            None => assert!(o.result.is_ok(), "{name}: {:?}", o.result),
        }
    }
}

#[test]
fn each_program_agrees_in_tir_and_typed_mode() {
    for (name, src, output, _) in programs() {
        let (o, stats) = agree_owned(T, &program(&src), None);
        assert!(stats.entry_typed, "{name}");
        assert_eq!(o.output, output, "{name}");
    }
}

#[test]
fn a_division_by_zero_in_a_function_value_three_calls_deep_reports_the_bytecode_frames() {
    let (o, _) = agree_owned(M, &program(&values::deep()), None);
    // The function value's frame carries the name of the function it is written in.
    assert_eq!(
        frame_names(&o),
        ["t.middle", "t.apply_at", "t.middle", "t.main"]
    );
    let frames = &o.result.as_ref().unwrap_err().frames;
    assert_eq!(frames[0].1, Some((12, 12)));
    assert_eq!(frames[2].1, Some((10, 10)));
}

#[test]
fn every_step_limit_from_1_to_300_agrees_on_each_program() {
    for (name, src, _, _) in programs() {
        let ws = workspace(&[("t.rift", &program(&src))]);
        assert_eq!(qualifies(&ws, "main"), Ok(()), "{name}");
        let (full, _) = agree_typed(M, &ws, None, name);
        let mut stopped = 0;
        for limit in 1..=300 {
            let (o, _) = agree_typed(M, &ws, Some(limit), &format!("{name} at {limit}"));
            if o.result
                .as_ref()
                .is_err_and(|f| f.message.starts_with("the program ran more than"))
            {
                stopped += 1;
            }
        }
        // A limit stops the run when the run counts more steps than the limit.
        assert_eq!(stopped, full.steps.min(301) - 1, "{name}");
    }
}

/// Runs `t.go(n)` of `values::IDENTITY_LOOP` in `native` mode.
fn run_go(ws: &Workspace, native: Native, n: i64, max_steps: Option<u64>) -> (Outcome, vm::Stats) {
    let go = ws.lookup("t", "go").expect("the program defines `go`");
    run_entry(ws, go, vec![Value::Int(n)], native, max_steps)
}

#[test]
fn a_generic_function_that_returns_its_argument_a_million_times_agrees_and_leaks_nothing() {
    let ws = workspace(&[("t.rift", &program(values::IDENTITY_LOOP))]);
    assert_eq!(qualifies(&ws, "go"), Ok(()));
    let (off, _) = run_go(&ws, Native::Off, 1_000_000, None);
    let (tir, stats) = run_go(&ws, Native::Tir, 1_000_000, None);
    assert!(stats.entry_typed);
    assert_eq!(off, tir);
    assert_eq!(tir.result, Ok("Int(1000001)".into()));
    let (typed, _) = run_go(&ws, Native::Typed, 1_000_000, None);
    assert_eq!(off, typed);
    no_leak("a generic call in a loop", || {
        run_go(&ws, Native::Tir, 1000, None);
    });
}

#[test]
fn a_list_update_and_a_map_update_100_000_times_change_in_place() {
    let ws = workspace(&[("t.rift", &program(values::IN_PLACE))]);
    assert_eq!(qualifies(&ws, "main"), Ok(()));
    for native in [Native::Tir, Native::Typed] {
        let start = std::time::Instant::now();
        let (o, stats) = run_entry(
            &ws,
            vm::find_entry(&ws, None).unwrap(),
            Vec::new(),
            native,
            None,
        );
        let took = start.elapsed();
        assert!(stats.entry_typed);
        assert_eq!(o.output, values::IN_PLACE_OUTPUT);
        // A copy on each pass copies five billion elements. A debug build runs the
        // interpreter about twenty times slower.
        let limit = if cfg!(debug_assertions) { 30.0 } else { 1.0 };
        assert!(
            took.as_secs_f64() < limit,
            "100,000 updates in {native:?} mode took {took:?}"
        );
    }
    agree_typed(M, &ws, None, "in place");
}

#[test]
fn the_plain_forms_of_list_update_and_map_update_agree() {
    for (name, src) in [("higher", values::HIGHER), ("in place", values::IN_PLACE)] {
        let mut ws = workspace(&[("t.rift", &program(src))]);
        ws.compile_options.update_ops = false;
        assert_eq!(qualifies(&ws, "main"), Ok(()), "{name}");
        let (o, stats) = agree_typed(M, &ws, None, name);
        assert!(stats.entry_typed, "{name}");
        assert!(!o.output.is_empty(), "{name}");
    }
    let mut ws = workspace(&[("t.rift", &program(values::HOLDS))]);
    ws.compile_options.update_ops = false;
    for how in 0..=4 {
        let off = run_hold(&ws, Native::Off, 3, how, None).0;
        let (tir, stats) = run_hold(&ws, Native::Tir, 3, how, None);
        assert!(stats.entry_typed, "{how}");
        assert_eq!(off, tir, "{how}");
    }
}

/// A run of `main` in `native` mode with its effects recorded: the trace's text and
/// the output.
fn record(ws: &Workspace, native: Native) -> (String, Vec<u8>) {
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    let entry = vm::find_entry(ws, None).unwrap();
    let limits = Limits {
        max_steps: None,
        native,
    };
    let result = vm::run(ws, entry, Vec::new(), &mut host, limits);
    let trace = Trace {
        entry: "t.main".into(),
        program: "p".into(),
        entries: host.recorded.take().unwrap(),
        returned: result.as_ref().ok().map(Returned::of_value),
    };
    drop(host);
    (write_trace(&trace), out)
}

/// Replays `trace` in `native` mode, checks that every entry matched, and returns the
/// output.
fn replay(ws: &Workspace, native: Native, trace: &str) -> Vec<u8> {
    let trace = read_trace(trace).unwrap();
    let n = trace.entries.len();
    let returned = trace.returned.clone();
    let mut out = Vec::new();
    let mut host = ReplayHost::new(&mut out, trace);
    let entry = vm::find_entry(ws, None).unwrap();
    let limits = Limits {
        max_steps: None,
        native,
    };
    let result = vm::run(ws, entry, Vec::new(), &mut host, limits);
    assert_eq!(host.divergence, None);
    assert_eq!(host.matched(), n);
    drop(host);
    assert_eq!(result.as_ref().ok().map(Returned::of_value), returned);
    out
}

/// Dice rolled inside function values, printed through `print` as a function value.
const ROLLS: &str = r#"function main() -> Unit
effects { io, random }
{
  const say: fn(Text) -> Unit effects { io } = print
  const rolls = list_map<I64, I64>(list_range(0, 5), fn(i: I64) -> I64 effects { random } {
    return random_below(6) + i * 10
  })
  for r in rolls {
    say(text_of_int(r))
  }
}
"#;

#[test]
fn a_recording_in_one_mode_is_the_same_bytes_and_replays_in_the_other() {
    for src in [values::VALUES, values::HIGHER] {
        let ws = workspace(&[("t.rift", &program(src))]);
        assert_eq!(qualifies(&ws, "main"), Ok(()));
        let (off, off_out) = record(&ws, Native::Off);
        let (tir, tir_out) = record(&ws, Native::Tir);
        assert_eq!(off, tir);
        assert_eq!(off_out, tir_out);
        assert_eq!(replay(&ws, Native::Tir, &off), off_out);
        assert_eq!(replay(&ws, Native::Off, &tir), off_out);
    }
    let ws = workspace(&[("t.rift", &program(ROLLS))]);
    assert_eq!(qualifies(&ws, "main"), Ok(()));
    for (from, to) in [(Native::Off, Native::Tir), (Native::Tir, Native::Off)] {
        let (trace, out) = record(&ws, from);
        assert!(trace.contains("random_below"), "{trace}");
        assert_eq!(replay(&ws, to, &trace), out);
        assert_eq!(write_trace(&read_trace(&trace).unwrap()), trace);
    }
}

/// A position as its function, line, and column.
type At = (String, Option<(u32, u32)>);

/// The last `Err` of a run: where it was made, the positions it was passed at, and how
/// many positions were left out.
type Path = (Option<At>, Vec<At>, usize);

fn at(ws: &Workspace, (id, span): (SymbolId, rift::span::Span)) -> At {
    let loc = ws.locate_span(id, span).map(|l| (l.line, l.col));
    (ws.qualified_name(id), loc)
}

/// Runs `main` in `native` mode and returns how it ended and its last `Err`.
fn error_path(ws: &Workspace, native: Native) -> (Result<String, String>, Option<Path>) {
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let limits = Limits {
        max_steps: None,
        native,
    };
    let entry = vm::find_entry(ws, None).unwrap();
    let (result, path) = vm::run_with_error_path(ws, entry, Vec::new(), &mut host, limits);
    drop(host);
    let path = path.map(|p: ErrorPath| {
        (
            p.made.map(|m| at(ws, m)),
            p.passed.iter().map(|&x| at(ws, x)).collect(),
            p.omitted,
        )
    });
    let result = result.map(|v| format!("{v:?}")).map_err(|t| t.message);
    (result, path)
}

#[test]
fn an_err_made_in_a_function_value_and_passed_outside_it_has_the_same_last_err() {
    let ws = workspace(&[("t.rift", &program(&values::err()))]);
    assert_eq!(qualifies(&ws, "main"), Ok(()));
    let off = error_path(&ws, Native::Off);
    for native in [Native::Tir, Native::Typed] {
        assert_eq!(off, error_path(&ws, native), "{native:?}");
    }
    let (result, path) = off;
    assert_eq!(
        result,
        Ok("Variant(1, Some(Fields([Text(\"not a number: y\")])))".into())
    );
    let (made, passed, omitted) = path.expect("the run made an `Err`");
    // Made in the function value inside `parse`, then passed by `parse`, `sum_all`, and
    // `main`.
    assert_eq!(made.map(|m| m.0), Some("t.parse".into()));
    let names: Vec<&str> = passed.iter().map(|p| p.0.as_str()).collect();
    assert_eq!(names, ["t.parse", "t.sum_all", "t.main"]);
    assert_eq!(omitted, 0);
    let report = |native| {
        let entry = vm::find_entry(&ws, None).unwrap();
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        let limits = Limits {
            max_steps: None,
            native,
        };
        let (_, path) = vm::run_with_error_path(&ws, entry, Vec::new(), &mut host, limits);
        path.map(|p| rift::report::last_error(&ws, &p).to_string())
    };
    assert_eq!(report(Native::Off), report(Native::Tir));
}

/// Runs `batch` 200 times, and checks that the live allocations after run 200 are those
/// after run 100.
fn no_leak(what: &str, mut batch: impl FnMut()) {
    for _ in 0..100 {
        batch();
    }
    let after_100 = live();
    for _ in 0..100 {
        batch();
    }
    let after_200 = live();
    println!("{what}: {after_100} live allocations after run 100, {after_200} after run 200");
    assert_eq!(after_100, after_200, "{what} leaks");
}

/// Runs `t.hold(n, how)` of `values::HOLDS` in `native` mode.
fn run_hold(
    ws: &Workspace,
    native: Native,
    n: i64,
    how: i64,
    max_steps: Option<u64>,
) -> (Outcome, vm::Stats) {
    let hold = ws.lookup("t", "hold").expect("the program defines `hold`");
    run_entry(
        ws,
        hold,
        vec![Value::Int(n), Value::Int(how)],
        native,
        max_steps,
    )
}

#[test]
fn the_typed_interpreter_leaks_nothing_with_function_values_that_hold_lists() {
    let ws = workspace(&[("t.rift", &program(values::HOLDS))]);
    let (o, stats) = run_hold(&ws, Native::Tir, 2, 0, None);
    assert!(stats.entry_typed);
    assert_eq!(o.result, Ok("Int(23306)".into()));
    for how in 0..=4 {
        for n in 0..=5 {
            let what = format!("{how} at {n}");
            let off = run_hold(&ws, Native::Off, n, how, None).0;
            let (tir, stats) = run_hold(&ws, Native::Tir, n, how, None);
            assert!(stats.entry_typed, "{what}");
            assert_eq!(off, tir, "{what}");
            if how > 0 {
                assert!(tir.result.is_err(), "{what}");
            }
            no_leak(&what, || {
                run_hold(&ws, Native::Tir, n, how, None);
            });
        }
    }
    // Every step limit is a stop at a different instruction. Each round runs all of
    // them; a leak in any one grows the count by each round.
    let (full, _) = run_hold(&ws, Native::Tir, 150, 4, None);
    assert!(full.steps > 300, "{} steps", full.steps);
    let round = || {
        for limit in 1..=300 {
            let off = run_hold(&ws, Native::Off, 150, 4, Some(limit)).0;
            assert_eq!(off, run_hold(&ws, Native::Tir, 150, 4, Some(limit)).0);
        }
    };
    round();
    round();
    let before = live();
    round();
    round();
    let after = live();
    println!("every step limit: {before} live allocations after 600 runs, {after} after 1,200");
    assert_eq!(before, after, "a step limit leaks");
    for (name, src, _, _) in programs() {
        let ws = workspace(&[("t.rift", &program(&src))]);
        let main = vm::find_entry(&ws, None).unwrap();
        no_leak(name, || {
            run_entry(&ws, main, Vec::new(), Native::Tir, None);
        });
    }
}

#[test]
fn a_bytecode_entry_runs_a_graph_that_calls_a_function_value_as_bytecode() {
    let ws = workspace(&[("t.rift", &program(&values::mixed()))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let reason = rift::tir::qualifies(&ws, main).unwrap_err();
    assert!(reason.contains("locals"), "{reason}");
    assert_eq!(qualifies(&ws, "make_adder"), Ok(()));
    assert_eq!(qualifies(&ws, "sum_with"), Ok(()));
    let calls = |name: &str| rift::tir::calls_values(&ws, ws.lookup("t", name).unwrap());
    assert_eq!(calls("make_adder"), Ok(false));
    assert_eq!(calls("sum_with"), Ok(true));
    let fold = ws.lookup("prelude", "list_fold").unwrap();
    assert_eq!(rift::tir::calls_values(&ws, fold), Ok(true));
    for m in [M, T] {
        let (o, stats) = agree_typed(m, &ws, None, "mixed");
        assert_eq!(o.output, values::MIXED_OUTPUT);
        assert!(!stats.entry_typed);
        // `make_adder` runs in the typed form, twice; bytecode calls the value it makes.
        // `sum_with` calls a function value, so it runs as bytecode.
        assert_eq!(stats.owned_entries, 2, "{m:?}");
    }
}

#[test]
fn generated_programs_with_generic_functions_and_function_values_agree() {
    let mut rng = numbers::Rng(numbers::SEED ^ 0x47);
    let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
    let (mut functions, mut qualify) = (0, 0);
    for n in 0..2000 {
        let (src, _, next) = values::generated_program(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        for id in 0..ws.headers.len() as SymbolId {
            let function = matches!(ws.ifaces[id as usize], Some(Iface::Function(_)));
            if function && ws.qualified_name(id).starts_with("t.") {
                functions += 1;
                match rift::tir::qualifies(&ws, id) {
                    Ok(()) => qualify += 1,
                    Err(reason) => panic!(
                        "program {n}: `{}` has no typed form: {reason}\n{src}",
                        ws.qualified_name(id)
                    ),
                }
            }
        }
        let (o, stats) = agree_typed(M, &ws, Some(5000), &format!("program {n}:\n{src}"));
        assert!(stats.entry_typed, "program {n}");
        match &o.result {
            Ok(_) => normal += 1,
            Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
            Err(_) => by_error += 1,
        }
    }
    println!("functions: {functions}, in the typed form: {qualify}");
    println!("ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}");
    assert_eq!(qualify, functions);
    assert!(normal >= 100 && by_limit >= 100 && by_error >= 100);
}

#[test]
fn the_printed_form_of_a_list_update_takes_from_a_list_no_other_place_holds() {
    let src = program(
        "function bump(items: List<I64>, i: I64, k: I64) -> List<I64> {
  return list_update<I64>(items, i, fn(x: I64) -> I64 { return x + k })
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    // The take changes `v5`, a second reference to the argument; the argument is
    // dropped first, so the list has one reference and changes in place. The function
    // value's own form follows its owner's, with its parameter, then its capture.
    assert_eq!(
        ws.typed(ws.lookup("t", "bump").unwrap())
            .unwrap()
            .to_string(),
        "func t.bump(v0: Value, v1: I64, v2: I64) -> Value
b0:
  v3 = box v2                   ; 2:37
  v4 = closure 0 [v3]           ; 2:37
  v5 = dup v0                   ; 2:10
  drop v0                       ; 2:10
  v6 = list_take_at v5, v1      ; 2:10
  step                          ; 2:10
  v7 = call_value v4(v6)        ; 2:10
  v8 = list_put_at v5, v1, v7   ; 2:10
  return v8
func t.bump/fn0(v0: I64, v1: I64) -> I64
b0:
  v2 = add.I64 v0, v1           ; 2:64
  return v2
"
    );
}

// Machine code for function values, `list_update`, and `map_update` (plan 048): the same
// programs in `tir` and `typed` mode, where the entry of each runs as machine code.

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
#[ignore = "function values get machine code in step 3 of plan 048"]
fn each_program_agrees_in_tir_and_typed_mode_at_every_step_limit_and_runs_as_machine_code() {
    let mut mains: Vec<(&str, String)> = programs()
        .into_iter()
        .map(|(name, src, _, _)| (name, src))
        .collect();
    mains.push(("in place", values::IN_PLACE.to_string()));
    for (name, src) in mains {
        let ws = workspace(&[("t.rift", &program(&src))]);
        let (full, stats) = agree_typed(T, &ws, None, name);
        ran_as_machine_code(&stats, name);
        let mut stopped = 0;
        for limit in 1..=300 {
            let what = format!("{name} at {limit}");
            let (o, stats) = agree_typed(T, &ws, Some(limit), &what);
            ran_as_machine_code(&stats, &what);
            if o.result
                .as_ref()
                .is_err_and(|f| f.message.starts_with("the program ran more than"))
            {
                stopped += 1;
            }
        }
        assert_eq!(stopped, full.steps.min(301) - 1, "{name}");
    }
    let ws = workspace(&[("t.rift", &program(values::HOLDS))]);
    for how in 0..=4 {
        for n in [0, 3] {
            let what = format!("hold {how} at {n}");
            let (tir, _) = run_hold(&ws, Native::Tir, n, how, None);
            let (typed, stats) = run_hold(&ws, Native::Typed, n, how, None);
            ran_as_machine_code(&stats, &what);
            assert_eq!(tir, typed, "{what}");
        }
    }
    for limit in 1..=300 {
        let tir = run_hold(&ws, Native::Tir, 150, 4, Some(limit)).0;
        let (typed, stats) = run_hold(&ws, Native::Typed, 150, 4, Some(limit));
        ran_as_machine_code(&stats, &format!("hold at {limit}"));
        assert_eq!(tir, typed, "hold at {limit}");
    }
    let ws = workspace(&[("t.rift", &program(values::IDENTITY_LOOP))]);
    let (tir, _) = run_go(&ws, Native::Tir, 1000, None);
    let (typed, stats) = run_go(&ws, Native::Typed, 1000, None);
    ran_as_machine_code(&stats, "identity loop");
    assert_eq!(tir, typed);
}

#[test]
#[ignore = "function values get machine code in step 3 of plan 048"]
fn generated_programs_with_function_values_agree_in_tir_and_typed_mode_and_run_as_machine_code() {
    let mut rng = numbers::Rng(numbers::SEED ^ 0x47);
    let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
    for n in 0..2000 {
        let (src, _, next) = values::generated_program(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        let what = format!("program {n}:\n{src}");
        let (o, stats) = agree_typed(T, &ws, Some(5000), &what);
        ran_as_machine_code(&stats, &what);
        match &o.result {
            Ok(_) => normal += 1,
            Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
            Err(_) => by_error += 1,
        }
    }
    println!("ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}");
    assert!(normal >= 100 && by_limit >= 100 && by_error >= 100);
}

#[test]
#[ignore = "function values get machine code in step 3 of plan 048"]
fn machine_code_leaks_nothing_with_function_values_that_hold_lists() {
    let ws = workspace(&[("t.rift", &program(values::HOLDS))]);
    let (o, stats) = run_hold(&ws, Native::Typed, 2, 0, None);
    ran_as_machine_code(&stats, "hold");
    assert_eq!(o.result, Ok("Int(23306)".into()));
    // `how` 4 stops `n + 1` value calls deep, each function value holding a list, and 2
    // and 3 stop inside the functions passed to `list_update` and `map_update`, which
    // hold a list or a map with a hole.
    for how in 0..=4 {
        for n in 0..=5 {
            let what = format!("{how} at {n} in typed mode");
            let off = run_hold(&ws, Native::Off, n, how, None).0;
            let (typed, stats) = run_hold(&ws, Native::Typed, n, how, None);
            ran_as_machine_code(&stats, &what);
            assert_eq!(off, typed, "{what}");
            if how > 0 {
                assert!(typed.result.is_err(), "{what}");
            }
            no_leak(&what, || {
                run_hold(&ws, Native::Typed, n, how, None);
            });
        }
    }
    let round = || {
        for limit in 1..=300 {
            run_hold(&ws, Native::Typed, 150, 4, Some(limit));
        }
    };
    round();
    round();
    let before = live();
    round();
    round();
    let after = live();
    println!(
        "every step limit in typed mode: {before} live allocations after 600 runs, {after} after 1,200"
    );
    assert_eq!(before, after, "a step limit in typed mode leaks");
    for (name, src, _, _) in programs() {
        let ws = workspace(&[("t.rift", &program(&src))]);
        let main = vm::find_entry(&ws, None).unwrap();
        no_leak(&format!("{name} in typed mode"), || {
            run_entry(&ws, main, Vec::new(), Native::Typed, None);
        });
    }
}

#[test]
#[ignore = "function values get machine code in step 3 of plan 048"]
fn a_division_by_zero_three_value_calls_deep_reports_the_same_frames_in_machine_code() {
    let (o, stats) = agree_owned(T, &program(&values::deep()), None);
    ran_as_machine_code(&stats, "deep");
    assert_eq!(
        frame_names(&o),
        ["t.middle", "t.apply_at", "t.middle", "t.main"]
    );
    let frames = &o.result.as_ref().unwrap_err().frames;
    assert_eq!(frames[0].1, Some((12, 12)));
    assert_eq!(frames[2].1, Some((10, 10)));
}

#[test]
#[ignore = "function values get machine code in step 3 of plan 048"]
fn the_last_err_through_a_function_value_is_the_same_in_machine_code() {
    let ws = workspace(&[("t.rift", &program(&values::err()))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let (_, stats) = run_entry(&ws, main, Vec::new(), Native::Typed, None);
    ran_as_machine_code(&stats, "err");
    assert_eq!(error_path(&ws, Native::Off), error_path(&ws, Native::Typed));
    let report = |native| {
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        let limits = Limits {
            max_steps: None,
            native,
        };
        let (_, path) = vm::run_with_error_path(&ws, main, Vec::new(), &mut host, limits);
        path.map(|p| rift::report::last_error(&ws, &p).to_string())
    };
    assert_eq!(report(Native::Off), report(Native::Typed));
}

#[test]
#[ignore = "function values get machine code in step 3 of plan 048"]
fn a_recording_in_off_mode_is_the_same_bytes_in_typed_mode_and_replays_both_ways() {
    for src in [values::VALUES, values::HIGHER] {
        let ws = workspace(&[("t.rift", &program(src))]);
        let main = vm::find_entry(&ws, None).unwrap();
        let (_, stats) = run_entry(&ws, main, Vec::new(), Native::Typed, None);
        ran_as_machine_code(&stats, src);
        let (off, off_out) = record(&ws, Native::Off);
        let (typed, typed_out) = record(&ws, Native::Typed);
        assert_eq!(off, typed);
        assert_eq!(off_out, typed_out);
        assert_eq!(replay(&ws, Native::Typed, &off), off_out);
        assert_eq!(replay(&ws, Native::Off, &typed), off_out);
    }
    let ws = workspace(&[("t.rift", &program(ROLLS))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let (_, stats) = run_entry(&ws, main, Vec::new(), Native::Typed, None);
    ran_as_machine_code(&stats, "rolls");
    for (from, to) in [(Native::Off, Native::Typed), (Native::Typed, Native::Off)] {
        let (trace, out) = record(&ws, from);
        assert!(trace.contains("random_below"), "{trace}");
        assert_eq!(replay(&ws, to, &trace), out);
    }
}

#[test]
#[ignore = "function values get machine code in step 3 of plan 048"]
fn a_list_update_and_a_map_update_100_000_times_change_in_place_in_machine_code() {
    let ws = workspace(&[("t.rift", &program(values::IN_PLACE))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let start = std::time::Instant::now();
    let (o, stats) = run_entry(&ws, main, Vec::new(), Native::Typed, None);
    let took = start.elapsed();
    ran_as_machine_code(&stats, "in place");
    assert_eq!(o.output, values::IN_PLACE_OUTPUT);
    // The bound of the `tir` test: a copy on each pass copies five billion elements.
    let limit = if cfg!(debug_assertions) { 30.0 } else { 1.0 };
    assert!(took.as_secs_f64() < limit, "100,000 updates took {took:?}");
}

/// A function value that captures a list of 200,000 numbers, about 3 MB, is called
/// once, and updates the list in its body. The value holds the last reference to the
/// list, so the update changes it in place.
const CAPTURED_UPDATE: &str = r#"function main() -> Unit
effects { io }
{
  const items = list_range(0, 200000)
  const f = fn(i: I64) -> I64 {
    const ys = list_update<I64>(items, i, fn(x: I64) -> I64 { return x + 1 })
    return ys[i] + list_length<I64>(ys)
  }
  print(text_of_int(f(7)))
}
"#;

#[test]
#[ignore = "function values get machine code in step 3 of plan 048"]
fn a_captured_list_updated_in_a_function_value_called_once_allocates_the_same_in_tir_and_typed_mode()
 {
    let ws = workspace(&[("t.rift", &program(CAPTURED_UPDATE))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let big = |native| {
        let before = bigs();
        let (o, stats) = run_entry(&ws, main, Vec::new(), native, None);
        assert_eq!(o.output, "200008\n");
        (bigs() - before, stats)
    };
    let (tir, _) = big(Native::Tir);
    let (typed, stats) = big(Native::Typed);
    ran_as_machine_code(&stats, "captured update");
    println!("allocations of 1 MB or more: {tir} in tir mode, {typed} in typed mode");
    assert_eq!(tir, typed);
}

/// Function values that call themselves until the nested-call limit stops them: a named
/// function passed as a parameter, a named function called through a constant, and a
/// function value that captures a list and calls the function it is written in.
const SPIN: &str = r#"function apply(f: fn(I64) -> I64, x: I64) -> I64 {
  return f(x)
}

function spin(n: I64) -> I64 {
  return apply(spin, n + 1) + 1
}

function self_call(n: I64) -> I64 {
  const f: fn(I64) -> I64 = self_call
  return f(n + 1) + 1
}

function deepen(held: List<I64>, n: I64) -> I64 {
  const g = fn(x: I64) -> I64 {
    return deepen(held, x + 1) + list_length<I64>(held)
  }
  return g(n)
}

function go(n: I64) -> I64 {
  if n == 0 {
    return spin(0)
  }
  if n == 1 {
    return self_call(0)
  }
  return deepen(list_range(0, 10), 0)
}
"#;

#[test]
#[ignore = "function values get machine code in step 3 of plan 048"]
fn function_values_that_call_themselves_stop_at_the_nesting_limit_the_same_way() {
    let ws = workspace(&[("t.rift", &program(SPIN))]);
    for how in 0..3 {
        let (tir, _) = run_go(&ws, Native::Tir, how, None);
        let (typed, stats) = run_go(&ws, Native::Typed, how, None);
        ran_as_machine_code(&stats, &format!("spin {how}"));
        assert_eq!(tir, typed, "spin {how}");
        let failure = typed.result.as_ref().expect_err("the run stops");
        assert!(
            failure.message.starts_with("stack overflow"),
            "{}",
            failure.message
        );
        assert!(failure.omitted > 0, "{failure:?}");
    }
    no_leak("a nesting stop in typed mode", || {
        run_go(&ws, Native::Typed, 2, None);
    });
}

/// Prelude functions the runtime implements, used as function values: passed to
/// `list_map`, called through a constant, and one that stops the program.
const EXTERN_VALUES: &str = r#"function main() -> Unit
effects { io }
{
  const show: fn(I64) -> Text = text_of_int
  print(text_join(list_map<I64, Text>([1, 2, 3], text_of_int), ","))
  print(show(42))
  const cut: fn(Text, I64, I64) -> Text = text_slice
  print(cut("abcdef", 1, 3))
  print(cut("ab", 0, 10))
}
"#;

#[test]
#[ignore = "function values get machine code in step 3 of plan 048"]
fn a_prelude_function_the_runtime_implements_runs_as_a_function_value_from_machine_code() {
    let ws = workspace(&[("t.rift", &program(EXTERN_VALUES))]);
    let (o, stats) = agree_typed(T, &ws, None, "extern values");
    ran_as_machine_code(&stats, "extern values");
    assert_eq!(o.output, "1,2,3\n42\nbc\n");
    assert_eq!(frame_names(&o), ["t.main"]);
    agree_typed(M, &ws, None, "extern values");
}

//! Records, unions, `match`, `Option`, `Result`, and `?` in the typed form (plan 044).
//! Each program runs in the bytecode interpreter only (`off`) and in the typed
//! interpreter (`tir`). The two runs must print the same output, end the same way with
//! the same error message and frames, count the same steps, record the same trace, and
//! report the same last `Err`. The programs are in `common::shapes`. Since plan 045 the
//! same programs also run as machine code (`typed`), which must agree with `tir` and run
//! the entry as machine code.
//!
//! This test binary counts the live allocations of each thread, as
//! `tests/review_owned_code.rs` does, so a run in `tir` or `typed` mode that leaks a
//! value fails here.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use common::modes::*;
use common::owned::{agree_owned, agree_typed, qualifies};
use common::{numbers, shapes};
use rift::check::{Iface, SymbolId};
use rift::host::{LiveHost, ReplayHost, Returned, Trace, read_trace, write_trace};
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, ErrorPath, Limits, Native, PATH_FIRST, PATH_LAST};

const M: Modes = Modes {
    base: Native::Off,
    new: Native::Tir,
};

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

#[test]
fn each_program_agrees_and_runs_in_the_typed_form() {
    for (name, src, output) in shapes::PROGRAMS {
        let (o, stats) = agree_owned(M, &program(src), None);
        assert!(stats.entry_typed, "{name}");
        assert_eq!(o.output, output, "{name}");
        let want = if name == "tries" {
            "`ensures text_length(k) < 6` failed"
        } else {
            "integer overflow"
        };
        assert!(message(&o).starts_with(want), "{name}: {}", message(&o));
    }
}

#[test]
fn every_step_limit_from_1_to_300_agrees_on_each_program() {
    for (name, src, _) in shapes::PROGRAMS {
        let ws = workspace(&[("t.rift", &program(src))]);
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

#[test]
fn each_program_agrees_in_tir_and_typed_mode() {
    let m = Modes {
        base: Native::Tir,
        new: Native::Typed,
    };
    for (name, src, output) in shapes::PROGRAMS {
        let (o, stats) = agree_owned(m, &program(src), None);
        assert!(stats.entry_typed, "{name}");
        assert_eq!(o.output, output, "{name}");
    }
}

#[test]
fn a_list_field_written_back_100_000_times_changes_in_place() {
    let ws = workspace(&[("t.rift", &program(shapes::FIELD_TAKE))]);
    assert_eq!(qualifies(&ws, "main"), Ok(()));
    let start = std::time::Instant::now();
    let (o, stats) = run_entry(
        &ws,
        vm::find_entry(&ws, None).unwrap(),
        Vec::new(),
        Native::Tir,
        None,
    );
    let took = start.elapsed();
    assert!(stats.entry_typed);
    assert_eq!(o.output, "100000 99999\n");
    // A copy on each pass copies five billion elements. A debug build runs the
    // interpreter about twenty times slower.
    let limit = if cfg!(debug_assertions) { 30.0 } else { 1.0 };
    assert!(took.as_secs_f64() < limit, "100,000 passes took {took:?}");
}

#[test]
fn a_field_read_moves_the_list_out_where_the_bytecode_does() {
    let ws = workspace(&[("t.rift", &program(shapes::RECORDS))]);
    let form = |name: &str| ws.typed(ws.lookup("t", name).unwrap()).unwrap().to_string();
    // `h.items` is taken, and `h` is given up to the update without a copy.
    let fill = form("fill");
    assert!(fill.contains("take_field"), "{fill}");
    assert!(!fill.contains("dup"), "{fill}");
    // `saved` holds the record too, so the field is copied.
    let kept = form("kept");
    assert!(!kept.contains("take_field"), "{kept}");
    assert!(kept.contains("field"), "{kept}");
}

#[test]
fn a_main_that_returns_a_result_agrees_with_ok_and_with_err() {
    let (o, stats) = agree_owned(M, &program(shapes::MAIN_OK), None);
    assert!(stats.entry_typed);
    assert_eq!(o.output, "roll 0\nroll 1\nroll 2\nroll 3\nroll 4\n18\n");
    assert_eq!(o.result, Ok("Variant(0, Some(Fields([Unit])))".into()));
    let (o, stats) = agree_owned(M, &program(shapes::MAIN_ERR), None);
    assert!(stats.entry_typed);
    assert_eq!(o.output, "roll 0\nroll 50\nroll 100\n");
    assert_eq!(
        o.result,
        Ok("Variant(1, Some(Fields([Text(\"too many: 150\")])))".into())
    );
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

#[test]
fn a_recording_in_one_mode_is_the_same_bytes_and_replays_in_the_other() {
    for src in [shapes::MAIN_OK, shapes::MAIN_ERR] {
        let ws = workspace(&[("t.rift", &program(src))]);
        assert_eq!(qualifies(&ws, "main"), Ok(()));
        let (off, off_out) = record(&ws, Native::Off);
        let (tir, tir_out) = record(&ws, Native::Tir);
        assert_eq!(off, tir);
        assert_eq!(off_out, tir_out);
        assert!(off.contains("\"returned\""), "{off}");
        assert_eq!(replay(&ws, Native::Tir, &off), off_out);
        assert_eq!(replay(&ws, Native::Off, &tir), off_out);
    }
    let ws = workspace(&[("t.rift", &program(shapes::RANDOM_ROLLS))]);
    assert_eq!(qualifies(&ws, "main"), Ok(()));
    for (from, to) in [(Native::Off, Native::Tir), (Native::Tir, Native::Off)] {
        let (trace, out) = record(&ws, from);
        assert!(trace.contains("random_below"), "{trace}");
        assert_eq!(replay(&ws, to, &trace), out);
        // The trace's text reads back as the same text.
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

/// The last `Err` of `src` in `off` and `tir` mode, which must be the same, and the
/// `last_error` report of each.
fn same_error_path(src: &str) -> Path {
    let ws = workspace(&[("t.rift", &program(src))]);
    assert_eq!(qualifies(&ws, "main"), Ok(()));
    let off = error_path(&ws, Native::Off);
    let tir = error_path(&ws, Native::Tir);
    assert_eq!(off, tir);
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
    off.1.expect("the run made an `Err`")
}

#[test]
fn the_last_err_made_two_calls_down_and_passed_by_two_questions_is_the_same() {
    let (made, passed, omitted) = same_error_path(shapes::DEEP_ERR);
    assert_eq!(made, Some(("t.parse".into(), Some((5, 12)))));
    assert_eq!(
        passed,
        [
            ("t.load".to_string(), Some((11, 21))),
            ("t.run".to_string(), Some((16, 20)))
        ]
    );
    assert_eq!(omitted, 0);
}

#[test]
fn the_last_err_of_a_prelude_function_has_no_made_position_in_either_mode() {
    let (made, passed, omitted) = same_error_path(shapes::BUILT_IN_ERR);
    assert_eq!(made, None);
    assert_eq!(passed.len(), 1);
    assert_eq!(passed[0].0, "t.load");
    assert_eq!(omitted, 0);
}

#[test]
fn the_last_err_passed_100_times_keeps_the_same_first_and_last_positions() {
    let (made, passed, omitted) = same_error_path(shapes::MANY_PASSES);
    assert_eq!(made.map(|m| m.0), Some("t.down".into()));
    assert_eq!(passed.len(), PATH_FIRST + PATH_LAST);
    // 100 passes in `down` and one in `main`.
    assert_eq!(omitted, 101 - PATH_FIRST - PATH_LAST);
    assert_eq!(passed.last().unwrap().0, "t.main");
}

#[test]
fn the_returned_error_and_last_error_of_a_main_that_returns_err_are_the_same() {
    for src in [shapes::MAIN_ERR, shapes::MANY_PASSES] {
        let ws = workspace(&[("t.rift", &program(src))]);
        let off = error_path(&ws, Native::Off);
        let tir = error_path(&ws, Native::Tir);
        assert_eq!(off, tir);
        let returned = |native| {
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, false);
            let entry = vm::find_entry(&ws, None).unwrap();
            let limits = Limits {
                max_steps: None,
                native,
            };
            let v = vm::run(&ws, entry, Vec::new(), &mut host, limits).unwrap();
            Returned::of_value(&v)
        };
        let r = returned(Native::Off);
        assert!(r.error().is_some());
        assert_eq!(r, returned(Native::Tir));
    }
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

/// Runs `t.go(depth, how)` of `shapes::LEAKS` in `native` mode.
fn run_go(
    ws: &Workspace,
    native: Native,
    depth: i64,
    how: i64,
    max_steps: Option<u64>,
) -> (Outcome, vm::Stats) {
    let go = ws.lookup("t", "go").expect("the program defines `go`");
    let args = vec![Value::Int(depth), Value::Int(how)];
    run_entry(ws, go, args, native, max_steps)
}

#[test]
fn the_typed_interpreter_leaks_nothing_on_records_unions_and_matches() {
    let ws = workspace(&[("t.rift", &program(shapes::LEAKS))]);
    let (o, stats) = run_go(&ws, Native::Tir, 2, 0, None);
    assert!(stats.entry_typed);
    assert_eq!(
        o.result,
        Ok("Text(\"level 2t2level 1t1level 0t0/1/0\")".into())
    );
    no_leak("a normal end", || {
        run_go(&ws, Native::Tir, 3, 0, None);
    });
    for how in 1..=4 {
        for depth in 0..=5 {
            let off = run_go(&ws, Native::Off, depth, how, None).0;
            let (tir, _) = run_go(&ws, Native::Tir, depth, how, None);
            assert_eq!(off, tir, "{how} at {depth}");
            if how > 1 {
                let frames = tir.result.as_ref().expect_err("the run stops").frames.len();
                assert_eq!(frames as i64, depth + 2, "{how} at {depth}");
            }
            no_leak(&format!("end {how} at depth {depth}"), || {
                run_go(&ws, Native::Tir, depth, how, None);
            });
        }
    }
    // Every step limit is a stop at a different instruction. Each round runs all of
    // them; a leak in any one grows the count by each round.
    let (full, _) = run_go(&ws, Native::Tir, 80, 0, None);
    assert!(full.steps > 300, "{} steps", full.steps);
    let round = || {
        for limit in 1..=300 {
            let off = run_go(&ws, Native::Off, 80, 0, Some(limit)).0;
            assert_eq!(off, run_go(&ws, Native::Tir, 80, 0, Some(limit)).0);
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
    let mains = shapes::PROGRAMS.iter().map(|p| (p.0, p.1)).chain([
        ("main ok", shapes::MAIN_OK),
        ("main err", shapes::MAIN_ERR),
        ("deep err", shapes::DEEP_ERR),
        ("many passes", shapes::MANY_PASSES),
    ]);
    for (name, src) in mains {
        let ws = workspace(&[("t.rift", &program(src))]);
        let main = vm::find_entry(&ws, None).unwrap();
        no_leak(name, || {
            run_entry(&ws, main, Vec::new(), Native::Tir, None);
        });
    }
}

#[test]
fn generated_programs_with_records_unions_and_matches_agree() {
    let mut rng = numbers::Rng(numbers::SEED ^ 0x44);
    let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
    let (mut functions, mut qualify) = (0, 0);
    for n in 0..2000 {
        let (src, _, next) = shapes::generated_program(rng);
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

/// The source files of a program: one `.rift` file, or every `.rift` file of a
/// directory.
fn sources(path: &str) -> Vec<(String, String)> {
    let p = std::path::Path::new(path);
    let files = if p.is_dir() {
        let mut fs: Vec<_> = std::fs::read_dir(p)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|f| f.extension().is_some_and(|x| x == "rift"))
            .collect();
        fs.sort();
        fs
    } else {
        vec![p.to_path_buf()]
    };
    files
        .into_iter()
        .map(|f| {
            let name = f.file_name().unwrap().to_str().unwrap().to_string();
            (name, std::fs::read_to_string(&f).unwrap())
        })
        .collect()
}

/// Each benchmark program and each example, by name, as a workspace.
fn entry_programs() -> Vec<(String, Workspace)> {
    let bench = BENCHMARKS.map(|b| (b.to_string(), format!("bench/lang/rift/{b}.rift")));
    let examples = ["calc", "dice", "orders", "shop.rift", "todo", "wordcount"]
        .map(|e| (format!("examples/{e}"), format!("examples/{e}")));
    bench
        .into_iter()
        .chain(examples)
        .map(|(name, path)| {
            let files = sources(&manifest(&path));
            let refs: Vec<(&str, &str)> = files
                .iter()
                .map(|(n, t)| (n.as_str(), t.as_str()))
                .collect();
            (name, workspace(&refs))
        })
        .collect()
}

/// Whether the entry of each benchmark program and each example qualifies, and if not,
/// why: `None` when it qualifies.
fn entries() -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    for (name, ws) in entry_programs() {
        let reason = match vm::find_entry(&ws, None) {
            Ok(entry) => rift::tir::qualifies(&ws, entry).err(),
            Err(e) => Some(format!("no entry: {e}")),
        };
        println!("{name}: {}", reason.as_deref().unwrap_or("qualifies"));
        out.push((name, reason));
    }
    out
}

#[test]
fn the_entries_of_the_benchmarks_and_examples_that_qualify_are_pinned() {
    // Since plan 047 every entry qualifies.
    let want: Vec<(String, Option<String>)> = BENCHMARKS
        .iter()
        .map(|b| b.to_string())
        .chain(
            ["calc", "dice", "orders", "shop.rift", "todo", "wordcount"]
                .map(|e| format!("examples/{e}")),
        )
        .map(|n| (n, None))
        .collect();
    assert_eq!(entries(), want);
}

#[test]
fn the_graph_of_each_benchmark_and_example_entry_has_machine_code_but_shop() {
    // Since plan 048 function values have machine code. `examples/shop.rift` keeps a
    // `U32` stock, and machine code has no `U32`, so `shop.remove_one` does not fit and
    // its graph runs in the typed interpreter.
    let mut without = Vec::new();
    for (name, ws) in entry_programs() {
        let entry = vm::find_entry(&ws, None).unwrap();
        let mut numbers = rift::tir::NumberFunctions::new(&ws);
        numbers.entry(entry).expect("the entry qualifies");
        let graph = numbers.graph(entry);
        let lambdas: usize = graph.iter().map(|f| f.lambdas.len()).sum();
        let code = rift::native::TypedCode::build(&graph);
        println!(
            "{name}: {} functions, {lambdas} function values, machine code: {}",
            graph.len(),
            code.is_some()
        );
        if code.is_none() {
            without.push(name);
        }
    }
    assert_eq!(without, ["examples/shop.rift"]);
    let ws = workspace(&[(
        "shop.rift",
        &std::fs::read_to_string(manifest("examples/shop.rift")).unwrap(),
    )]);
    let remove_one = ws.lookup("shop", "remove_one").unwrap();
    let mut numbers = rift::tir::NumberFunctions::new(&ws);
    let f = numbers.entry(remove_one).expect("`remove_one` qualifies");
    assert!(
        f.kinds
            .contains(&rift::tir::Kind::Int(rift::check::IntKind::U32))
    );
    assert!(rift::native::TypedCode::build(&[f]).is_none());
}

// Machine code for records, cases, `match`, and the `Err` path (plan 045): the same
// programs in `tir` and `typed` mode.

/// The typed interpreter against machine code.
const T: Modes = Modes {
    base: Native::Tir,
    new: Native::Typed,
};

/// Every program of `common::shapes` with a `main` whose runs repeat, by name:
/// `RANDOM_ROLLS` rolls dice, so only a replay of it repeats.
fn shape_mains() -> Vec<(&'static str, &'static str)> {
    let mut mains: Vec<(&str, &str)> = shapes::PROGRAMS.iter().map(|p| (p.0, p.1)).collect();
    mains.extend([
        ("field take", shapes::FIELD_TAKE),
        ("main ok", shapes::MAIN_OK),
        ("main err", shapes::MAIN_ERR),
        ("deep err", shapes::DEEP_ERR),
        ("built-in err", shapes::BUILT_IN_ERR),
        ("many passes", shapes::MANY_PASSES),
    ]);
    mains
}

/// Asserts that the run's entry, and every other call from outside the typed form into
/// a graph that holds owned values, ran as machine code.
fn ran_as_machine_code(stats: &vm::Stats, what: &str) {
    assert!(stats.entry_typed, "{what}");
    assert!(stats.owned_entries > 0, "{what}");
    assert_eq!(
        stats.owned_machine_entries, stats.owned_entries,
        "{what} ran in the typed interpreter"
    );
}

#[test]
fn each_program_agrees_in_tir_and_typed_mode_at_every_step_limit_from_1_to_300() {
    for (name, src) in shape_mains() {
        let ws = workspace(&[("t.rift", &program(src))]);
        assert_eq!(qualifies(&ws, "main"), Ok(()), "{name}");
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
}

#[test]
fn the_entry_of_each_program_runs_as_machine_code() {
    for (name, src) in shape_mains() {
        let ws = workspace(&[("t.rift", &program(src))]);
        let main = vm::find_entry(&ws, None).unwrap();
        let (_, stats) = run_entry(&ws, main, Vec::new(), Native::Typed, None);
        ran_as_machine_code(&stats, name);
    }
    let ws = workspace(&[("t.rift", &program(shapes::LEAKS))]);
    let (_, stats) = run_go(&ws, Native::Typed, 3, 0, None);
    ran_as_machine_code(&stats, "leaks");
    let ws = workspace(&[("t.rift", &program(ENSURES_AFTER_TRY))]);
    let (_, stats) = run_go(&ws, Native::Typed, 3, 0, None);
    ran_as_machine_code(&stats, "ensures after ?");
}

#[test]
fn generated_programs_with_records_unions_and_matches_agree_and_run_as_machine_code() {
    let mut rng = numbers::Rng(numbers::SEED ^ 0x44);
    let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
    for n in 0..2000 {
        let (src, _, next) = shapes::generated_program(rng);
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

/// A record and a case held in every frame of a recursion `depth` calls deep, then an
/// `ensures` that fails after a `?` returned `Ok` (`how` 0), or an index error inside a
/// `match` arm (`how` 1).
const ENSURES_AFTER_TRY: &str = r#"type Held = record {
  names: List<Text>
  level: I64
}

type Chain = union {
  Done
  Link(Held, Chain)
}

function count(c: Chain) -> I64 {
  match c {
    Chain.Done => return 0
    Chain.Link(h, rest) => return list_length<Text>(h.names) + count(rest)
  }
}

function leaf(level: I64) -> Result<I64, Text> {
  return Ok(level * 10)
}

function down(level: I64, depth: I64, how: I64, chain: Chain) -> Result<I64, Text>
ensures level < depth
{
  const h = Held { names: ["at " + text_of_int(level), "x"], level: level }
  const here = Chain.Link(h, chain)
  if level == depth {
    if how == 1 {
      match here {
        Chain.Link(x, _) => return Ok(text_length(x.names[7]))
        Chain.Done => return Ok(0)
      }
    }
    const v = leaf(level)?
    return Ok(v + count(here))
  }
  const inner = down(level + 1, depth, how, here)?
  return Ok(inner + h.level)
}

function go(depth: I64, how: I64) -> Text {
  match down(0, depth, how, Chain.Done) {
    Ok(v) => return text_of_int(v)
    Err(e) => return "err " + e
  }
}
"#;

#[test]
fn machine_code_leaks_nothing_on_records_unions_and_matches() {
    let ws = workspace(&[("t.rift", &program(shapes::LEAKS))]);
    let (o, stats) = run_go(&ws, Native::Typed, 2, 0, None);
    ran_as_machine_code(&stats, "go");
    assert_eq!(
        o.result,
        Ok("Text(\"level 2t2level 1t1level 0t0/1/0\")".into())
    );
    no_leak("a normal end in typed mode", || {
        run_go(&ws, Native::Typed, 3, 0, None);
    });
    for how in 1..=4 {
        for depth in 0..=5 {
            let (tir, _) = run_go(&ws, Native::Tir, depth, how, None);
            let (typed, stats) = run_go(&ws, Native::Typed, depth, how, None);
            ran_as_machine_code(&stats, &format!("{how} at {depth}"));
            assert_eq!(tir, typed, "{how} at {depth}");
            if how > 1 {
                let failure = typed.result.as_ref().expect_err("the run stops");
                assert_eq!(failure.frames.len() as i64, depth + 2, "{how} at {depth}");
            }
            no_leak(&format!("end {how} at depth {depth} in typed mode"), || {
                run_go(&ws, Native::Typed, depth, how, None);
            });
        }
    }
    let ensures = workspace(&[("t.rift", &program(ENSURES_AFTER_TRY))]);
    for how in 0..=1 {
        for depth in 0..=5 {
            let what = format!("ensures {how} at {depth}");
            let (off, _) = run_go(&ensures, Native::Off, depth, how, None);
            let (tir, _) = run_go(&ensures, Native::Tir, depth, how, None);
            let (typed, stats) = run_go(&ensures, Native::Typed, depth, how, None);
            ran_as_machine_code(&stats, &what);
            assert_eq!(off, tir, "{what}");
            assert_eq!(tir, typed, "{what}");
            let failure = typed.result.as_ref().expect_err("the run stops");
            let want = if how == 0 {
                "`ensures level < depth` failed"
            } else {
                "index"
            };
            assert!(
                failure.message.contains(want),
                "{what}: {}",
                failure.message
            );
            assert_eq!(failure.frames.len() as i64, depth + 2, "{what}");
            no_leak(&what, || {
                run_go(&ensures, Native::Typed, depth, how, None);
            });
        }
    }
    // Every step limit is a stop at a different instruction.
    let (full, _) = run_go(&ws, Native::Typed, 80, 0, None);
    assert!(full.steps > 300, "{} steps", full.steps);
    let round = || {
        for limit in 1..=300 {
            let tir = run_go(&ws, Native::Tir, 80, 0, Some(limit)).0;
            assert_eq!(tir, run_go(&ws, Native::Typed, 80, 0, Some(limit)).0);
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
    for (name, src) in shape_mains() {
        let ws = workspace(&[("t.rift", &program(src))]);
        let main = vm::find_entry(&ws, None).unwrap();
        no_leak(&format!("{name} in typed mode"), || {
            run_entry(&ws, main, Vec::new(), Native::Typed, None);
        });
    }
}

/// The last `Err` of `src` in `off` and `typed` mode, which must be the same, and the
/// `last_error` report of each.
fn same_error_path_in_typed_mode(src: &str) -> Path {
    let ws = workspace(&[("t.rift", &program(src))]);
    let off = error_path(&ws, Native::Off);
    let typed = error_path(&ws, Native::Typed);
    assert_eq!(off, typed);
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
    assert_eq!(report(Native::Off), report(Native::Typed));
    off.1.expect("the run made an `Err`")
}

#[test]
fn the_last_err_is_the_same_in_off_and_typed_mode() {
    for (name, src) in [
        ("deep err", shapes::DEEP_ERR),
        ("built-in err", shapes::BUILT_IN_ERR),
        ("many passes", shapes::MANY_PASSES),
        ("main err", shapes::MAIN_ERR),
    ] {
        let ws = workspace(&[("t.rift", &program(src))]);
        let main = vm::find_entry(&ws, None).unwrap();
        let (_, stats) = run_entry(&ws, main, Vec::new(), Native::Typed, None);
        ran_as_machine_code(&stats, name);
        assert_eq!(
            same_error_path_in_typed_mode(src),
            same_error_path(src),
            "{name}"
        );
    }
}

#[test]
fn a_recording_in_off_mode_is_the_same_bytes_in_typed_mode_and_replays_both_ways() {
    for src in [shapes::MAIN_OK, shapes::MAIN_ERR] {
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
    // Dice: a recording in one mode replays in the other.
    let ws = workspace(&[("t.rift", &program(shapes::RANDOM_ROLLS))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let (_, stats) = run_entry(&ws, main, Vec::new(), Native::Typed, None);
    ran_as_machine_code(&stats, "random rolls");
    for (from, to) in [(Native::Off, Native::Typed), (Native::Typed, Native::Off)] {
        let (trace, out) = record(&ws, from);
        assert!(trace.contains("random_below"), "{trace}");
        assert_eq!(replay(&ws, to, &trace), out);
    }
}

#[test]
fn a_list_field_written_back_100_000_times_changes_in_place_in_machine_code() {
    let ws = workspace(&[("t.rift", &program(shapes::FIELD_TAKE))]);
    let start = std::time::Instant::now();
    let (o, stats) = run_entry(
        &ws,
        vm::find_entry(&ws, None).unwrap(),
        Vec::new(),
        Native::Typed,
        None,
    );
    let took = start.elapsed();
    ran_as_machine_code(&stats, "field take");
    assert_eq!(o.output, "100000 99999\n");
    // A copy on each pass copies five billion elements.
    let limit = if cfg!(debug_assertions) { 30.0 } else { 1.0 };
    assert!(took.as_secs_f64() < limit, "100,000 passes took {took:?}");
}

// Records and lists that hold `I32`, `U8`, `U32`, and `U64` (plan 050).

#[test]
fn a_record_and_lists_of_every_integer_kind_agree_in_off_and_tir_mode() {
    let src = program(&common::kinds::records_and_lists());
    let (o, _) = agree_owned(M, &src, None);
    assert_eq!(o.output, common::kinds::RECORDS_AND_LISTS_OUTPUT);
    assert_eq!(
        message(&o),
        "integer overflow: the result of `+` does not fit in U8"
    );
    assert_eq!(frame_names(&o), ["t.sum", "t.main"]);
}

#[test]
#[ignore = "until the other integer kinds have machine code"]
fn a_record_and_lists_of_every_integer_kind_agree_in_tir_and_typed_mode_and_run_as_machine_code() {
    let ws = workspace(&[("t.rift", &program(&common::kinds::records_and_lists()))]);
    let (full, stats) = agree_typed(T, &ws, None, "kinds");
    ran_as_machine_code(&stats, "kinds");
    assert_eq!(full.output, common::kinds::RECORDS_AND_LISTS_OUTPUT);
    for limit in 1..=300 {
        let what = format!("kinds at {limit}");
        let (_, stats) = agree_typed(T, &ws, Some(limit), &what);
        ran_as_machine_code(&stats, &what);
    }
    let main = vm::find_entry(&ws, None).unwrap();
    no_leak("kinds", || {
        run_entry(&ws, main, Vec::new(), Native::Typed, None);
    });
}

#[test]
#[ignore = "until the other integer kinds have machine code"]
fn shop_runs_its_entry_as_machine_code() {
    let ws = workspace(&[(
        "shop.rift",
        &std::fs::read_to_string(manifest("examples/shop.rift")).unwrap(),
    )]);
    let (o, stats) = agree_typed(T, &ws, None, "shop");
    ran_as_machine_code(&stats, "shop");
    assert_eq!(o.output, "Desk left: 1\nmissing\n");
}

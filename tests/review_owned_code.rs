//! Machine code for functions that hold owned values (plan 043): the programs of
//! `common::owned` run with the typed form in the typed interpreter (`tir`) and as
//! machine code (`typed`), and must agree as `tests/review_typed_code.rs` describes.
//!
//! This test binary counts the live allocations of each thread, so a run that leaks a
//! value, or frees one twice, fails here.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use common::modes::*;
use common::owned;
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{Native, Stats};

const M: Modes = Modes {
    base: Native::Tir,
    new: Native::Typed,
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
fn text_literals_concatenation_compares_and_built_ins_agree() {
    owned::text_literals_concatenation_compares_and_built_ins_agree(M);
}

#[test]
fn a_text_built_in_that_returns_an_option_runs_with_its_caller_in_the_typed_form() {
    owned::a_text_built_in_that_returns_an_option_runs_with_its_caller_in_the_typed_form(M);
}

#[test]
fn a_bad_text_slice_three_calls_deep_reports_every_frame() {
    owned::a_bad_text_slice_three_calls_deep_reports_every_frame(M);
}

#[test]
fn list_literals_indexing_built_ins_and_for_loops_agree() {
    owned::list_literals_indexing_built_ins_and_for_loops_agree(M);
}

#[test]
fn maps_through_their_built_ins_agree() {
    owned::maps_through_their_built_ins_agree(M);
}

#[test]
fn every_ownership_shape_agrees() {
    owned::every_ownership_shape_agrees(M);
}

#[test]
fn one_million_pushes_change_the_list_in_place() {
    owned::one_million_pushes_change_the_list_in_place(Native::Typed);
}

#[test]
fn sieve_at_its_real_size_counts_the_primes() {
    owned::sieve_at_its_real_size_counts_the_primes(M);
}

#[test]
fn effects_record_the_same_trace_in_off_and_typed_mode() {
    owned::effects_run_in_the_same_order_and_record_the_same_trace(Native::Off, Native::Typed);
}

#[test]
fn a_recording_in_off_mode_replays_in_typed_mode_and_back() {
    owned::a_recording_in_one_mode_replays_in_the_other(Native::Off, Native::Typed);
}

#[test]
fn file_effects_agree() {
    owned::file_effects_agree(M);
}

#[test]
fn every_step_limit_from_1_to_300_agrees_on_a_for_loop_with_text_and_calls() {
    owned::every_step_limit_from_1_to_300_agrees_on_a_for_loop_with_text_and_calls(M);
}

#[test]
fn a_main_that_returns_a_result_runs_in_the_typed_form() {
    owned::a_main_that_returns_a_result_runs_in_the_typed_form(M);
}

#[test]
fn the_benchmark_programs_agree() {
    owned::the_benchmark_programs_agree(M);
}

#[test]
fn generated_programs_with_lists_and_text_agree() {
    owned::generated_programs_with_lists_and_text_agree(M);
}

/// Asserts that `main` ran as machine code from the start of the run.
fn ran_as_machine_code(stats: &Stats, what: &str) {
    assert!(stats.entry_typed, "{what}");
    assert_eq!(
        (stats.owned_entries, stats.owned_machine_entries),
        (1, 1),
        "{what}"
    );
}

/// A check of `common::owned` that returns what the new run counted.
type Check = fn(Modes) -> Stats;

#[test]
fn the_owned_programs_run_as_machine_code() {
    let checks: [(&str, Check); 7] = [
        (
            "text",
            owned::text_literals_concatenation_compares_and_built_ins_agree,
        ),
        (
            "three deep",
            owned::a_bad_text_slice_three_calls_deep_reports_every_frame,
        ),
        (
            "lists",
            owned::list_literals_indexing_built_ins_and_for_loops_agree,
        ),
        ("maps", owned::maps_through_their_built_ins_agree),
        ("shapes", owned::every_ownership_shape_agrees),
        ("sieve", owned::sieve_at_its_real_size_counts_the_primes),
        (
            "steps",
            owned::every_step_limit_from_1_to_300_agrees_on_a_for_loop_with_text_and_calls,
        ),
    ];
    for (what, check) in checks {
        ran_as_machine_code(&check(M), what);
    }
    let million = owned::one_million_pushes_change_the_list_in_place(Native::Typed);
    ran_as_machine_code(&million, "one million pushes");
}

#[test]
#[ignore = "function values get machine code in step 3 of plan 048"]
fn the_main_of_every_benchmark_runs_as_machine_code() {
    let ran = owned::the_benchmark_programs_agree(M);
    assert_eq!(ran.len(), 10);
    for (name, stats) in ran {
        ran_as_machine_code(&stats, name);
    }
}

#[test]
fn most_generated_programs_with_lists_and_text_run_as_machine_code() {
    let total = owned::generated_programs_with_lists_and_text_agree(M);
    // Every `main` that has a typed form runs as machine code.
    assert_eq!(total.owned_machine_entries, total.owned_entries);
    assert!(total.owned_entries > 0);
}

/// Builds text, lists of text, and nested lists of text in every frame of a recursion,
/// and stops `depth` calls deep in the way `how` picks: 0 returns normally, 1 slices text
/// outside its bounds, 2 indexes outside a list, 3 overflows an integer, and 4 divides by
/// zero.
const LEAKS: &str = "function grow(names: List<Text>, n: I64) -> List<Text> {
  var out = names
  var i = 0
  while i < n {
    out = list_push<Text>(out, \"item \" + text_of_int(i))
    i = i + 1
  }
  return out
}

function nest(n: I64) -> List<List<Text>> {
  var rows: List<List<Text>> = []
  var i = 0
  while i < n {
    rows = list_push<List<Text>>(rows, grow([\"row\"], i))
    i = i + 1
  }
  return rows
}

function dive(rows: List<List<Text>>, level: I64, depth: I64, how: I64) -> Text {
  const label = \"level \" + text_of_int(level)
  const row = rows[level % list_length<List<Text>>(rows)]
  const copy = [row, [label], list_push<Text>(row, label)]
  if level == depth {
    if how == 1 {
      return text_slice(label, 0, 100)
    }
    if how == 2 {
      return copy[1][5]
    }
    if how == 3 {
      return label + text_of_int(9223372036854775807 + level + 1)
    }
    if how == 4 {
      return label + text_of_int(level / (level - depth))
    }
    return label
  }
  const inner = dive(rows, level + 1, depth, how)
  return label + \"/\" + inner + text_join(copy[2], \",\")
}

function go(depth: I64, how: I64) -> Text {
  const rows = nest(4)
  const tail = text_join(grow([\"tail\"], depth), \" \")
  return dive(rows, 0, depth, how) + tail
}
";

/// The depth of the runs under a step limit: deep enough that the run counts more than
/// 300 steps, so every limit from 1 to 300 stops it.
const STEP_DEPTH: i64 = 40;

/// Runs `t.go(depth, how)` in `native` mode, and returns the outcome and what it counted.
fn run_go(
    ws: &Workspace,
    native: Native,
    depth: i64,
    how: i64,
    max_steps: Option<u64>,
) -> (Outcome, Stats) {
    let go = ws.lookup("t", "go").expect("the program defines `go`");
    let args = vec![Value::Int(depth), Value::Int(how)];
    run_entry(ws, go, args, native, max_steps)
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

/// The leak checks of one mode: runs that end normally, runs that stop with each error
/// at depths 0 to 5, every step limit from 1 to 300, and the programs of `common::owned`
/// that build text and lists.
fn no_leaks_in(native: Native) {
    let ws = workspace(&[("t.rift", &program(LEAKS))]);
    let (o, stats) = run_go(&ws, native, 2, 0, None);
    assert!(stats.entry_typed);
    assert_eq!(
        o.result,
        Ok(
            "Text(\"level 0/level 1/level 2row,item 0,level 1row,level 0tail item 0 item 1\")"
                .into()
        )
    );
    no_leak(&format!("a normal end in {native:?}"), || {
        run_go(&ws, native, 3, 0, None);
    });
    for how in 1..=4 {
        for depth in 0..=5 {
            let (o, _) = run_go(&ws, native, depth, how, None);
            let frames = o.result.as_ref().expect_err("the run stops").frames.len();
            assert_eq!(frames as i64, depth + 2, "{native:?} {how} at {depth}");
            no_leak(
                &format!("error {how} at depth {depth} in {native:?}"),
                || {
                    run_go(&ws, native, depth, how, None);
                },
            );
        }
    }
    // Every step limit is a stop at a different instruction. Each round runs all of
    // them; a leak in any one grows the count by each round.
    let (full, _) = run_go(&ws, native, STEP_DEPTH, 0, None);
    assert!(full.steps > 300, "{} steps", full.steps);
    let round = || {
        for limit in 1..=300 {
            run_go(&ws, native, STEP_DEPTH, 0, Some(limit));
        }
    };
    round();
    round();
    let before = live();
    round();
    round();
    let after = live();
    println!(
        "every step limit in {native:?}: {before} live allocations after 600 runs, {after} after 1,200"
    );
    assert_eq!(before, after, "a step limit in {native:?} leaks");
    for (name, src) in [
        ("TEXT", owned::TEXT),
        ("LISTS", owned::LISTS),
        ("MAPS", owned::MAPS),
        ("SHAPES", owned::SHAPES),
        ("STEPS", owned::STEPS),
        ("THREE_DEEP", owned::THREE_DEEP),
    ] {
        let ws = workspace(&[("t.rift", &program(src))]);
        let main = rift::vm::find_entry(&ws, None).unwrap();
        no_leak(&format!("{name} in {native:?}"), || {
            run_entry(&ws, main, Vec::new(), native, None);
        });
    }
}

#[test]
fn the_typed_interpreter_leaks_nothing() {
    no_leaks_in(Native::Tir);
}

#[test]
fn machine_code_leaks_nothing_and_frees_nothing_twice() {
    no_leaks_in(Native::Typed);
}

#[test]
fn the_leak_program_agrees_at_every_depth_and_step_limit() {
    let ws = workspace(&[("t.rift", &program(LEAKS))]);
    for how in 0..=4 {
        for depth in 0..=5 {
            let tir = run_go(&ws, Native::Tir, depth, how, None).0;
            let typed = run_go(&ws, Native::Typed, depth, how, None).0;
            assert_eq!(tir, typed, "{how} at {depth}");
        }
    }
    for limit in 1..=300 {
        let tir = run_go(&ws, Native::Tir, STEP_DEPTH, 0, Some(limit)).0;
        let typed = run_go(&ws, Native::Typed, STEP_DEPTH, 0, Some(limit)).0;
        assert_eq!(tir, typed, "step limit {limit}");
    }
}

#[test]
fn the_leak_program_runs_as_machine_code() {
    let ws = workspace(&[("t.rift", &program(LEAKS))]);
    let (_, stats) = run_go(&ws, Native::Typed, 2, 0, None);
    ran_as_machine_code(&stats, "go");
}

#[test]
fn the_leak_check_finds_one_lost_allocation_per_run() {
    let caught = std::panic::catch_unwind(|| {
        no_leak("a lost box", || std::mem::forget(Box::new(7u8)));
    });
    assert!(caught.is_err());
    no_leak("a dropped box", || drop(Box::new(7u8)));
}

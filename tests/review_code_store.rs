//! Machine code compiled once per function and shared across entries (plan 056): a
//! function that many tested definitions call is generated once, an edit generates the
//! edited function and its callers again and nothing else, runs on several threads share
//! code while another thread adds a batch, and code compiled for one request is called
//! from the code of a later one.

mod common;

use common::modes::*;
use common::numbers::{self, Rng};
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{Native, Stats};

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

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

/// Whether this platform has machine code: elsewhere every typed function runs in the
/// typed interpreter, and nothing is compiled.
const MACHINE: bool = cfg!(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
));

const TYPED: Modes = Modes {
    base: Native::Off,
    new: Native::Typed,
};

/// `helper` and fifty functions `c0` to `c49` that call it, each with one example.
fn fifty_callers() -> String {
    let mut src = String::from("function helper(n: I64) -> I64 {\n  return n * 3 + 1\n}\n\n");
    for k in 0..50 {
        src.push_str(&format!(
            "function c{k}(n: I64) -> I64\nexample c{k}(1) == {}\n{{\n  return helper(n) + {k}\n}}\n\n",
            4 + k
        ));
    }
    program(&src)
}

fn checked(src: &str) -> Workspace {
    let mut ws = workspace(&[("t.rift", src)]);
    ws.examples_native = Some(Native::Typed);
    ws.run_examples();
    ws
}

fn replace(ws: &mut Workspace, name: &str, from: &str, to: &str) {
    let id = ws.lookup("t", name).unwrap();
    let text = ws.def_text(id).replace(from, to);
    assert_ne!(text, ws.def_text(id), "the edit changes `{name}`");
    ws.replace_def(id, text);
}

/// What `ws`'s code store has done: the functions it generated and the batches.
fn generated(ws: &Workspace) -> (u64, u64) {
    (ws.functions_compiled(), ws.code_batches())
}

#[test]
fn a_check_where_fifty_tested_functions_call_one_helper_generates_it_once_in_one_batch() {
    let ws = checked(&fifty_callers());
    assert_eq!(ws.example_counts(), (50, 0));
    if !MACHINE {
        assert_eq!(generated(&ws), (0, 0));
        return;
    }
    // `helper` and the fifty callers, in the one batch of the check.
    assert_eq!(generated(&ws), (51, 1));
}

#[test]
fn a_second_check_and_runs_of_the_tested_functions_generate_nothing() {
    let mut ws = checked(&fifty_callers());
    let before = generated(&ws);
    // Nothing changed, so the check keeps every result and runs nothing.
    ws.run_examples();
    assert_eq!(generated(&ws), before);
    // A run of each tested function finds its code, which the check made.
    for k in 0..50 {
        let entry = ws.lookup("t", &format!("c{k}")).unwrap();
        let (o, _) = run_entry(&ws, entry, vec![Value::Int(2)], Native::Typed, None);
        assert_eq!(o.result, Ok(format!("Int({})", 7 + k)));
    }
    assert_eq!(generated(&ws), before);
}

#[test]
fn an_edit_generates_the_edited_function_and_its_callers_again_and_nothing_else() {
    let mut ws = checked(&fifty_callers());
    let first = generated(&ws);
    // Every example is false after this edit.
    replace(&mut ws, "helper", "n * 3 + 1", "n * 3 + 2");
    ws.run_examples();
    assert_eq!(ws.example_counts(), (50, 50));
    let after_helper = generated(&ws);
    if MACHINE {
        assert_eq!(after_helper, (first.0 + 51, first.1 + 1));
    }
    // One caller: its own code, and nothing that calls it.
    replace(&mut ws, "c7", "helper(n) + 7", "helper(n) + 6");
    ws.run_examples();
    assert_eq!(ws.example_counts(), (50, 49));
    if MACHINE {
        assert_eq!(generated(&ws), (after_helper.0 + 1, after_helper.1 + 1));
    }
    // The runs see the new code.
    let c7 = ws.lookup("t", "c7").unwrap();
    let (o, _) = run_entry(&ws, c7, vec![Value::Int(1)], Native::Typed, None);
    assert_eq!(o.result, Ok("Int(11)".into()));
}

#[test]
fn a_run_after_a_quick_check_gets_code_of_its_own_and_an_edit_drops_both() {
    // The example takes more steps than a quick check gives bytecode, so the check makes
    // code for it, without the passes that a run's code gets.
    let src = "function count(n: I64) -> I64 {
  var i = 0
  while i < n {
    i = i + 1
  }
  return i
}

function long(n: I64) -> I64
example long(100000) == 100000
{
  return count(n)
}
";
    let mut ws = workspace(&[("t.rift", &program(src))]);
    ws.examples_native = None;
    ws.run_examples();
    assert_eq!(ws.example_counts(), (1, 0));
    let run = |ws: &Workspace| {
        let long = ws.lookup("t", "long").unwrap();
        run_entry(ws, long, vec![Value::Int(5)], Native::Typed, None)
            .0
            .result
    };
    let batches = |ws: &Workspace| ws.code_batches();
    // A workspace that audits proofs has one store for both.
    let own = MACHINE && !ws.audits_proofs();
    let first = batches(&ws);
    assert_eq!(first, u64::from(MACHINE));
    for _ in 0..2 {
        assert_eq!(run(&ws), Ok("Int(5)".into()));
        assert_eq!(batches(&ws), first + u64::from(own));
    }

    replace(&mut ws, "count", "return i", "return i + 1");
    ws.run_examples();
    assert_eq!(ws.example_counts(), (1, 1));
    assert_eq!(run(&ws), Ok("Int(6)".into()));
    if own {
        assert_eq!(batches(&ws), 4);
    }
    replace(&mut ws, "count", "return i + 1", "return i + 0");
    ws.run_examples();
    assert_eq!(ws.example_counts(), (1, 0));
    assert_eq!(run(&ws), Ok("Int(5)".into()));
}

#[test]
fn the_typed_interpreter_translates_each_function_once_and_again_after_an_edit() {
    let mut ws = workspace(&[("t.rift", &fifty_callers())]);
    ws.examples_native = Some(Native::Tir);
    ws.run_examples();
    assert_eq!(ws.example_counts(), (50, 0));
    // `helper` and the fifty callers, whose lines call them.
    assert_eq!(ws.functions_translated(), 51);
    for k in [3, 30] {
        let entry = ws.lookup("t", &format!("c{k}")).unwrap();
        let (o, _) = run_entry(&ws, entry, vec![Value::Int(2)], Native::Tir, None);
        assert_eq!(o.result, Ok(format!("Int({})", 7 + k)));
    }
    assert_eq!(ws.functions_translated(), 51);
    replace(&mut ws, "helper", "n * 3 + 1", "n * 3 + 2");
    ws.run_examples();
    assert_eq!(ws.example_counts(), (50, 50));
    assert_eq!(ws.functions_translated(), 102);
    replace(&mut ws, "c7", "helper(n) + 7", "helper(n) + 6");
    ws.run_examples();
    assert_eq!(ws.example_counts(), (50, 49));
    assert_eq!(ws.functions_translated(), 103);
    // Machine code is not made in this mode.
    assert_eq!(generated(&ws), (0, 0));
}

/// `left` and `right` share `text_of` and `shared`; `late` calls `right` and `extra`,
/// which nothing else calls.
const SHARED: &str = "function shared(n: I64) -> I64 {
  var s = 0
  var i = 0
  while i < n {
    s = s + i * 3 % 7
    i = i + 1
  }
  return s
}

function text_of(n: I64) -> Text {
  return \"v\" + text_of_int(shared(n))
}

function left(n: I64) -> Text {
  return text_of(n) + \"/\" + text_of_int(shared(n + 1))
}

function right(n: I64) -> Text {
  return text_of(n + 2) + \"|\" + text_of(n)
}

function extra(n: I64) -> I64 {
  const f = fn(x: I64) -> I64 { return shared(x) * 2 }
  return f(n)
}

function late(n: I64) -> Text {
  return right(n) + text_of_int(extra(n))
}
";

/// The results of `name(n)` for `n` in `0..count`, in `mode`.
fn results_of(ws: &Workspace, name: &str, count: i64, mode: Native) -> Vec<String> {
    let entry = ws.lookup("t", name).unwrap();
    (0..count)
        .map(|n| {
            let (o, _) = run_entry(ws, entry, vec![Value::Int(n)], mode, None);
            o.result.expect("the run ends normally")
        })
        .collect()
}

#[test]
fn runs_on_two_threads_share_code_while_a_third_adds_a_batch() {
    let src = program(SHARED);
    // On one thread, and in the bytecode interpreter.
    let one = workspace(&[("t.rift", &src)]);
    let want: Vec<Vec<String>> = ["left", "right", "late"]
        .iter()
        .map(|name| {
            let typed = results_of(&one, name, 200, Native::Typed);
            assert_eq!(typed, results_of(&one, name, 200, Native::Off), "{name}");
            typed
        })
        .collect();
    let ws = workspace(&[("t.rift", &src)]);
    let barrier = std::sync::Barrier::new(3);
    let got: Vec<Vec<String>> = std::thread::scope(|s| {
        let threads: Vec<_> = ["left", "right", "late"]
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let (ws, barrier) = (&ws, &barrier);
                s.spawn(move || {
                    let entry = ws.lookup("t", name).unwrap();
                    let run = |n: i64| {
                        let (o, _) = run_entry(ws, entry, vec![Value::Int(n)], Native::Typed, None);
                        o.result.expect("the run ends normally")
                    };
                    let mut out = Vec::with_capacity(200);
                    // `left` and `right` run once before `late` starts, so `late` adds
                    // its batch while they run.
                    if i < 2 {
                        out.push(run(0));
                    }
                    barrier.wait();
                    for n in out.len() as i64..200 {
                        out.push(run(n));
                    }
                    out
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(got, want);
    if MACHINE {
        // Six functions, each generated once: `left`'s batch or `right`'s holds
        // `text_of` and `shared`, and `late`'s holds `late` and `extra`.
        assert_eq!(generated(&ws), (6, 3));
    }
}

#[test]
fn two_hundred_rounds_of_runs_on_two_threads_agree_with_one_thread() {
    let src = program(SHARED);
    let one = workspace(&[("t.rift", &src)]);
    let want = [
        results_of(&one, "left", 20, Native::Typed),
        results_of(&one, "right", 20, Native::Typed),
    ];
    for round in 0..200 {
        let ws = workspace(&[("t.rift", &src)]);
        let got = std::thread::scope(|s| {
            let threads = ["left", "right"].map(|name| {
                let ws = &ws;
                s.spawn(move || results_of(ws, name, 20, Native::Typed))
            });
            threads.map(|t| t.join().unwrap())
        });
        assert_eq!(got, want, "round {round}");
        if MACHINE {
            assert_eq!(generated(&ws), (4, 2), "round {round}");
        }
    }
}

/// Old code: `make_adder` makes a function value, `deep` stops at its innermost call,
/// and `spin` loops. `warm` calls them all; `fresh`, compiled after `warm`, calls them
/// from new code.
const ACROSS: &str = "function make_adder(k: I64) -> fn(I64) -> I64 {
  return fn(x: I64) -> I64 { return x + k }
}

function deep(n: I64) -> I64 {
  if n == 0 {
    return 10 / n
  }
  return deep(n - 1) + 1
}

function spin(n: I64) -> I64 {
  var s = 0
  var i = 0
  while i < n {
    s = s + i
    i = i + 1
  }
  return s
}

function inc(x: I64) -> I64 {
  return x + 1
}

function warm(n: I64) -> I64 {
  const f = make_adder(n)
  if n > 100 {
    return deep(n)
  }
  return f(spin(n)) + inc(n)
}

function fresh(n: I64) -> I64 {
  const add = make_adder(n)
  const g = inc
  const a = add(spin(n)) + g(n)
  if n > 2 {
    return a + deep(n)
  }
  return a
}
";

/// A workspace of `ACROSS` whose `warm` ran in `typed` mode, so its graph has code.
fn warmed() -> Workspace {
    let ws = workspace(&[("t.rift", &program(ACROSS))]);
    let warm = ws.lookup("t", "warm").unwrap();
    let (o, _) = run_entry(&ws, warm, vec![Value::Int(2)], Native::Typed, None);
    assert_eq!(o.result, Ok("Int(6)".into()));
    if MACHINE {
        assert_eq!(generated(&ws), (5, 1));
    }
    ws
}

#[test]
fn new_code_calls_old_code_and_its_function_values_and_a_stop_in_it_has_every_frame() {
    let ws = warmed();
    let fresh = ws.lookup("t", "fresh").unwrap();
    // `add` was made by old code; `g` names an old function, whose value entry the new
    // batch holds.
    let (o, _) = agree_counted(TYPED, &ws, fresh, &[Value::Int(2)], None, "fresh(2)");
    assert_eq!(o.result, Ok("Int(6)".into()));
    if MACHINE {
        // Only `fresh` is new.
        assert_eq!(generated(&ws), (6, 2));
    }
    // A stop four calls deep in old code, under new code.
    let (o, _) = agree_counted(TYPED, &ws, fresh, &[Value::Int(3)], None, "fresh(3)");
    assert_eq!(message(&o), "division by zero");
    assert_eq!(
        frame_names(&o),
        ["t.deep", "t.deep", "t.deep", "t.deep", "t.fresh"]
    );
    if MACHINE {
        assert_eq!(generated(&ws), (6, 2));
    }
}

#[test]
fn every_step_limit_from_1_to_300_agrees_on_new_code_that_calls_old_code() {
    for limit in 1..=300 {
        let ws = warmed();
        let fresh = ws.lookup("t", "fresh").unwrap();
        let what = format!("fresh(3) with {limit} steps");
        agree_counted(TYPED, &ws, fresh, &[Value::Int(3)], Some(limit), &what);
        if MACHINE {
            assert_eq!(generated(&ws), (6, 2), "{what}");
        }
    }
}

/// `n` tested functions with records, cases, lists, and loops: more than a megabyte of
/// machine code for `n` in the hundreds.
fn many_functions(n: usize) -> String {
    let mut src = String::from(
        "type Pt = record {\n  x: I64\n  y: I64\n  tag: Text\n}\n\ntype Shape = union {\n  Dot\n  Line(I64)\n  Box(I64, I64)\n}\n\n",
    );
    for k in 0..n {
        let ex = format!("example f{k}({}) >= 0\n", k % 17);
        src.push_str(&match k % 4 {
            0 => format!(
                "function f{k}(x: I64) -> I64\n{ex}{{\n  var s = {k}\n  for i in list_range(0, 10) {{\n    s = (s + i * x + {k}) % 1000003\n  }}\n  return s\n}}\n\n"
            ),
            1 => format!(
                "function f{k}(x: I64) -> I64\n{ex}{{\n  const p = Pt {{ x: x, y: {k}, tag: \"t{k}\" }}\n  const q = Pt {{ ..p, y: p.y + x }}\n  return q.x + q.y + text_length(q.tag)\n}}\n\n"
            ),
            2 => format!(
                "function f{k}(x: I64) -> I64\n{ex}{{\n  const s = if x % 3 == 0 {{ Shape.Dot }} else if x % 3 == 1 {{ Shape.Line(x) }} else {{ Shape.Box(x, {k}) }}\n  match s {{\n    Shape.Dot => return {k}\n    Shape.Line(a) => return a + 1\n    Shape.Box(a, b) => return a * b % 1009\n  }}\n}}\n\n"
            ),
            _ => format!(
                "function f{k}(x: I64) -> I64\n{ex}{{\n  var xs: List<I64> = []\n  for i in list_range(0, 5) {{\n    xs = list_push<I64>(xs, i + x + {k})\n  }}\n  return list_fold<I64, I64>(xs, 0, fn(a: I64, b: I64) -> I64 {{ return (a + b) % 100003 }})\n}}\n\n"
            ),
        });
    }
    program(&src)
}

#[test]
fn two_thousand_edits_and_checks_keep_mapped_code_under_the_bound_and_allocations_flat() {
    const N: usize = 900;
    let mut ws = checked(&many_functions(N));
    assert_eq!(ws.example_counts(), (N, 0));
    let (mapped, all_code) = ws.code_bytes();
    println!("after the first check: {mapped} bytes mapped, {all_code} live");
    if MACHINE {
        assert!(all_code > 1 << 20, "{all_code}: the test needs more code");
    }
    // Each edit changes one function's text back and forth, so its examples run again
    // and its code is generated again.
    let mut peak = [0i64; 2];
    let mut most_mapped = 0;
    for e in 0..2000 {
        let k = (e * 7) % N;
        let name = format!("f{k}");
        let id = ws.lookup("t", &name).unwrap();
        let text = ws.def_text(id).to_string();
        let edited = if text.contains("\n{\n  ") {
            text.replacen("\n{\n  ", "\n{\n\n  ", 1)
        } else {
            text.replacen("\n{\n\n  ", "\n{\n  ", 1)
        };
        assert_ne!(edited, text);
        ws.replace_def(id, edited);
        // The rule of `native::CodeStore`: after an edit, at most twice the live code,
        // plus the slack.
        let (mapped, live_bytes) = ws.code_bytes();
        assert!(
            mapped <= 2 * live_bytes + (1 << 20),
            "edit {e}: {mapped} bytes mapped, {live_bytes} live"
        );
        ws.run_examples();
        most_mapped = most_mapped.max(ws.code_bytes().0);
        let half = (e >= 1000) as usize;
        peak[half] = peak[half].max(live());
    }
    assert_eq!(ws.example_counts(), (N, 0));
    println!(
        "{} drops of all code; at most {most_mapped} bytes mapped; peak live allocations {} in the first 1,000 checks, {} in the second; {:?} bytes mapped and live",
        ws.code_drops(),
        peak[0],
        peak[1],
        ws.code_bytes()
    );
    if MACHINE {
        assert!(ws.code_drops() > 0, "the bound never dropped the code");
        // A check adds one small batch: never much over the bound for the code of every
        // function. Measured on 2026-11-11 at 4cb10d7: the code of every function is
        // 1,489,780 bytes and at most 2,998,272 are mapped in a release build, and
        // 2,262,328 and 4,538,368 in a debug build, whose code has the debug checks.
        assert!(
            most_mapped <= 2 * all_code + (1 << 20),
            "{most_mapped} bytes mapped, {all_code} for every function"
        );
    }
    assert!(peak[1] <= peak[0], "checks leak: {peak:?}");
}

/// Prints what each comparison program counted in the `tir` and `typed` modes, so the
/// output of two builds can be compared:
/// `cargo test --release --test review_code_store stats_of_every -- --ignored --nocapture`.
#[test]
#[ignore]
fn stats_of_every_comparison_program_printed() {
    let print = |name: &str, ws: &Workspace| {
        for mode in [Native::Tir, Native::Typed] {
            let entry = rift::vm::find_entry(ws, None).unwrap();
            let (o, stats): (_, Stats) = run_entry(ws, entry, Vec::new(), mode, Some(1_000_000));
            println!("{name} {mode:?} {stats:?} {:?}", o.result.is_ok());
        }
    };
    for name in BENCHMARKS {
        let path = manifest(&format!("bench/lang/rift/{name}.rift"));
        let text = std::fs::read_to_string(&path).unwrap();
        print(name, &workspace(&[(&format!("{name}.rift"), &text)]));
    }
    let mut rng = Rng(numbers::SEED);
    for n in 0..200 {
        let (src, next) = numbers::generated_program(rng);
        rng = next;
        print(&format!("numbers {n}"), &workspace(&[("t.rift", &src)]));
    }
    for n in 0..200 {
        let (src, _, next) = numbers::generated_function_program(rng);
        rng = next;
        print(&format!("functions {n}"), &workspace(&[("t.rift", &src)]));
    }
    for n in 0..200 {
        let (src, next) = numbers::generated_owned_program(rng);
        rng = next;
        print(&format!("owned {n}"), &workspace(&[("t.rift", &src)]));
    }
    print(
        "shared",
        &workspace(&[(
            "t.rift",
            &program(&format!(
                "{SHARED}\nfunction main() -> Unit\neffects {{ io }}\n{{\n  print(late(3) + left(4))\n}}\n"
            )),
        )]),
    );
    print(
        "across",
        &workspace(&[(
            "t.rift",
            &program(&format!(
                "{ACROSS}\nfunction main() -> Unit\neffects {{ io }}\n{{\n  print(text_of_int(warm(2) + fresh(2)))\n}}\n"
            )),
        )]),
    );
}

//! Machine code keeps a borrowed value's address in a register, keeps an owned value's
//! address in a register for a while inside a block, and does each check of a list or a
//! record once in a block while nothing that could change the answer has run (plan 072).
//! These tests run programs in the `off`, `tir`, and `typed` modes and compare them: a
//! function that keeps more borrowed values than there are registers, borrowed values
//! held across calls and across a stop inside the callee at every step limit, and 2,000
//! generated programs of long blocks that read, write, push to, and pass on a few lists
//! and records. They count live allocations, so a leak or a double free fails here.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use common::modes::*;
use common::numbers::{Rng, SEED};
use common::owned::agree_typed;
use rift::store::Workspace;
use rift::vm::{self, Native};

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

/// Runs `main` of `ws` in every mode with `max_steps`, checks that the runs agree, and
/// returns the outcome.
fn agree_in_every_mode(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let main = vm::find_entry(ws, None).expect("the program has a main");
    let (off, _) = run_entry(ws, main, Vec::new(), Native::Off, max_steps);
    for mode in [Native::Tir, Native::Typed] {
        let (o, stats) = run_entry(ws, main, Vec::new(), mode, max_steps);
        assert_eq!(off, o, "{mode:?} differs from off: {what}");
        assert!(
            stats.entry_typed,
            "{mode:?} did not run `main` typed: {what}"
        );
    }
    off
}

/// Runs `main` of `ws` in `mode` with `max_steps` twice, then twice more, and checks that
/// the live allocations after the first two runs are those after the last two.
fn no_leak(ws: &Workspace, mode: Native, max_steps: Option<u64>, what: &str) {
    let main = vm::find_entry(ws, None).unwrap();
    let run = || {
        run_entry(ws, main, Vec::new(), mode, max_steps);
    };
    run();
    run();
    let before = live();
    run();
    run();
    assert_eq!(
        live(),
        before,
        "{what}: {mode:?} with limit {max_steps:?} leaks"
    );
}

/// `wide` borrows twenty records of a list at once and reads each again after all of
/// them, so more borrowed values are live than there are registers; `across` holds
/// borrowed records and fields across calls of `deep`, which can stop inside itself.
const MANY: &str = r#"module t

type P = record {
  n: I64
  f: F64
  q: List<I64>
}

function deep(k: I64, xs: List<I64>) -> I64 {
  if k <= 0 {
    return list_length<I64>(xs)
  }
  return deep(k - 1, xs) + 1
}

function wide(ps: List<P>) -> I64 {
  const a0 = ps[0]
  const a1 = ps[1]
  const a2 = ps[2]
  const a3 = ps[3]
  const a4 = ps[4]
  const a5 = ps[5]
  const a6 = ps[6]
  const a7 = ps[7]
  const a8 = ps[8]
  const a9 = ps[9]
  const a10 = ps[10]
  const a11 = ps[11]
  const a12 = ps[12]
  const a13 = ps[13]
  const a14 = ps[14]
  const a15 = ps[15]
  const a16 = ps[16]
  const a17 = ps[17]
  const a18 = ps[18]
  const a19 = ps[19]
  const s = a0.n + a1.n + a2.n + a3.n + a4.n + a5.n + a6.n + a7.n + a8.n + a9.n + a10.n + a11.n + a12.n + a13.n + a14.n + a15.n + a16.n + a17.n + a18.n + a19.n
  const t = a19.n * 2 + a18.n * 3 + a17.n * 5 + a16.n * 7 + a15.n + a14.n + a13.n + a12.n + a11.n + a10.n + a9.n + a8.n + a7.n + a6.n + a5.n + a4.n + a3.n + a2.n + a1.n + a0.n * 11
  return s * 1000 + t + list_length<I64>(a7.q) + list_length<I64>(a19.q)
}

function across(ps: List<P>, k: I64) -> I64 {
  const a = ps[0]
  const b = ps[1]
  const qa = a.q
  const before = a.n + b.n + list_length<I64>(qa)
  const d = deep(k, a.q)
  const e = deep(k, b.q)
  return before + d + e + a.n * 3 + b.n * 5 + list_length<I64>(qa) + qa[0] + b.q[1]
}

function main() -> Unit
effects { io }
{
  var ps: List<P> = []
  var i = 0
  while i < 20 {
    ps = list_push<P>(ps, P { n: i * 3 + 1, f: 0.5, q: list_range(0, i + 2) })
    i = i + 1
  }
  print(text_of_int(wide(ps)))
  print(text_of_int(across(ps, 3)))
  print(text_of_int(across(ps, 40)))
}
"#;

#[test]
fn twenty_borrowed_records_at_once_and_borrowed_values_across_calls_agree_in_every_mode() {
    let ws = workspace(&[("t.rift", MANY)]);
    let o = agree_in_every_mode(&ws, None, "many");
    assert!(o.result.is_ok(), "{o:?}");
    for mode in [Native::Tir, Native::Typed] {
        no_leak(&ws, mode, None, "many");
    }
}

#[test]
fn every_step_limit_agrees_and_leaks_nothing_on_borrowed_values_held_across_calls() {
    let ws = workspace(&[("t.rift", MANY)]);
    let full = agree_in_every_mode(&ws, None, "many");
    assert!(full.result.is_ok());
    let mut stopped = 0;
    for limit in (1..400).chain((400..2500).step_by(37)) {
        let o = agree_in_every_mode(&ws, Some(limit), &format!("limit {limit}"));
        if o.result.is_err() {
            stopped += 1;
        }
        no_leak(&ws, Native::Typed, Some(limit), "many");
    }
    assert!(stopped > 100, "{stopped}");
}

/// A generator of programs whose blocks are long runs of statements without a branch
/// that read, write, push to, and pass on two lists of numbers, a list of records, and a
/// record, with indexes that are sometimes outside the list, copies that make a list or a
/// record shared, calls between, and a generic function that reads lists of numbers
/// through the instructions of owned values.
struct Gen {
    rng: Rng,
    counters: u32,
}

const GENERATED_PRELUDE: &str = r#"module t

type R = record {
  n: I64
  f: F64
  xs: List<I64>
}

function poke(xs: List<I64>, k: I64) -> I64 {
  return list_length<I64>(xs) + k % 3
}

function grow(rs: List<R>, k: I64) -> List<R> {
  return list_push<R>(rs, R { n: k, f: 1.5, xs: [k] })
}

function first<T>(xs: List<T>, d: T) -> T {
  if list_length<T>(xs) == 0 {
    return d
  }
  return xs[0]
}

function swap_in<T>(xs: List<T>, i: I64, x: T) -> List<T> {
  return list_update<T>(xs, i, fn(old: T) -> T { return x })
}

"#;

impl Gen {
    fn fresh(&mut self, prefix: &str) -> String {
        self.counters += 1;
        format!("{prefix}{}", self.counters)
    }

    /// An index into list `l`: mostly inside it, sometimes just past its end or negative.
    fn index(&mut self, l: &str, len: &str) -> String {
        if self.rng.chance(6) {
            return match self.rng.below(3) {
                0 => "(0 - 1)".into(),
                1 => format!("list_length<{len}>({l})"),
                _ => format!("list_length<{len}>({l}) + 1"),
            };
        }
        match self.rng.below(4) {
            0 => "0".into(),
            1 => format!("(k + 1) % list_length<{len}>({l})"),
            2 => format!("list_length<{len}>({l}) - 1"),
            _ => format!("k % list_length<{len}>({l})"),
        }
    }

    /// One statement without a branch.
    fn statement(&mut self) -> String {
        let i = self.index("a", "I64");
        let j = self.index("rs", "R");
        let b = self.index("b", "F64");
        match self.rng.below(24) {
            0 => format!("  k = k + a[{i}] % 1000\n"),
            1 => format!("  k = k + a[{i}] % 1000 + a[{i}] % 7\n"),
            2 => format!("  a = list_set<I64>(a, {i}, k % 100)\n"),
            3 => "  a = list_push<I64>(a, k % 50)\n".into(),
            4 => format!("  b = list_set<F64>(b, {b}, b[{b}] * 0.5 + 1.0)\n"),
            5 => "  b = list_push<F64>(b, 0.25)\n".into(),
            6 => format!("  k = k + rs[{j}].n % 100 + list_length<I64>(rs[{j}].xs)\n"),
            7 => {
                let e = self.fresh("e");
                format!("  const {e} = rs[{j}]\n  k = k + {e}.n % 10 + {e}.xs[0] % 10\n")
            }
            8 => {
                let c = self.fresh("c");
                format!(
                    "  const {c} = k % 5\n  rs = list_update<R>(rs, {j}, fn(p: R) -> R {{ return R {{ ..p, n: p.n + {c}, f: p.f + 1.0 }} }})\n"
                )
            }
            9 => {
                let c = self.fresh("c");
                format!(
                    "  const {c} = k % 9\n  rs = list_update<R>(rs, {j}, fn(p: R) -> R {{ return R {{ ..p, xs: list_push<I64>(p.xs, {c}) }} }})\n"
                )
            }
            10 => "  rs = grow(rs, k)\n".into(),
            11 => "  r = R { ..r, n: r.n + 1, f: r.f * 2.0 }\n".into(),
            12 => "  r = R { ..r, n: r.n + k % 3, xs: list_push<I64>(r.xs, r.n % 10) }\n".into(),
            13 => "  k = k + r.n % 100 + list_length<I64>(r.xs)\n".into(),
            14 => "  kept = a\n".into(),
            15 => "  kept_r = r\n".into(),
            16 => "  kept_rs = rs\n".into(),
            17 => "  k = k + poke(a, k)\n".into(),
            18 => "  k = (k + first<I64>(a, 3) + first<I64>(kept, 4)) % 100000\n".into(),
            19 => format!("  a = swap_in<I64>(a, {i}, k % 11)\n"),
            20 => format!("  rs = swap_in<R>(rs, {j}, r)\n"),
            21 => "  k = k + list_length<I64>(r.xs) + r.xs[0] % 5\n".into(),
            22 => format!("  k = k + text_length(text_of_f64(b[{b}])) + list_length<F64>(b)\n"),
            _ => "  k = (k * 7 + 3) % 100003\n".into(),
        }
    }

    /// A block of statements without a branch, sometimes repeated by a loop around it.
    fn run(&mut self) -> String {
        let mut body = String::new();
        for _ in 0..4 + self.rng.below(12) {
            body.push_str(&self.statement());
        }
        if !self.rng.chance(40) {
            return body;
        }
        let n = self.fresh("n");
        let bound = self.rng.pick(&["2", "3", "7", "100000"]);
        let inner = body.replace("\n  ", "\n    ");
        format!("  var {n} = 0\n  while {n} < {bound} {{\n  {inner}    {n} = {n} + 1\n  }}\n")
    }
}

/// A generated program: the helpers, then `main` with the lists and records, a few runs
/// of statements, and a print of what they hold.
fn generated(rng: Rng) -> (String, Rng) {
    let mut g = Gen { rng, counters: 0 };
    let mut body = String::new();
    for _ in 0..1 + g.rng.below(3) {
        body.push_str(&g.run());
    }
    let src = format!(
        "{GENERATED_PRELUDE}function main() -> Unit
effects {{ io }}
{{
  var a: List<I64> = [1, 2, 3]
  var b: List<F64> = [0.5, 1.5]
  var rs: List<R> = [R {{ n: 1, f: 0.5, xs: [1] }}, R {{ n: 2, f: 2.5, xs: [2, 3] }}]
  var r = R {{ n: 5, f: 1.0, xs: [5] }}
  var kept = a
  var kept_r = r
  var kept_rs = rs
  var k = 0
{body}  var t = 0
  for x in a {{
    t = (t + x) % 100003
  }}
  for p in rs {{
    t = (t + p.n + list_length<I64>(p.xs)) % 100003
  }}
  print(text_of_int(k) + \" \" + text_of_int(t) + \" \" + text_of_int(list_length<I64>(kept)) + \" \" + text_of_int(kept_r.n) + \" \" + text_of_int(list_length<R>(kept_rs)) + \" \" + text_of_f64(b[0]) + \" \" + text_of_int(r.n + list_length<I64>(r.xs)))
}}
"
    );
    (src, g.rng)
}

#[test]
fn generated_programs_of_long_blocks_agree_in_tir_and_typed_mode() {
    let m = Modes {
        base: Native::Tir,
        new: Native::Typed,
    };
    let mut rng = Rng(SEED ^ 0x72);
    let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
    for n in 0..2000 {
        let (src, next) = generated(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        let (o, stats) = agree_typed(m, &ws, Some(4000), &format!("program {n}:\n{src}"));
        assert!(stats.entry_typed, "program {n}");
        match &o.result {
            Ok(_) => normal += 1,
            Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
            Err(_) => by_error += 1,
        }
        if n % 50 == 0 {
            no_leak(&ws, Native::Typed, Some(4000), &format!("program {n}"));
        }
    }
    println!("ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}");
    assert!(normal >= 100 && by_limit >= 100 && by_error >= 100);
}

#[test]
fn generated_programs_of_long_blocks_agree_with_bytecode() {
    let mut rng = Rng(SEED ^ 0x72);
    for n in 0..2000 {
        let (src, next) = generated(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        agree_in_every_mode(&ws, Some(4000), &format!("program {n}:\n{src}"));
    }
}

#[test]
fn an_index_checked_before_an_append_stays_valid_across_growth_and_copy_on_write() {
    let src = r#"module t
function grow(values: List<I64>, seed: I64) -> I64 {
  var items = values
  var total = 0
  var n = 0
  while n < 8192 {
    const index = (seed + n) % list_length(items)
    const earlier = items[index]
    items = list_push(items, earlier + 1)
    total += items[index]
    n += 1
  }
  return total
}

function main() -> Unit effects { io } {
  const xs = [2, 3, 5]
  print(text_of_int(grow(xs, 991)))
  print(text_of_int(xs[1]))
}
"#;
    let ws = workspace(&[("t.rift", src)]);
    let outcome = agree_in_every_mode(&ws, None, "append");
    assert!(outcome.result.is_ok(), "{outcome:?}");
    assert_eq!(outcome.output, "27883\n3\n");
}

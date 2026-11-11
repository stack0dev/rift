//! A list element, a record field, or a case value that is only read, while its holder
//! keeps it, is read without a reference of its own (plan 063): the typed form defines
//! it with `borrow`, and no reference is added or given up. These tests check which reads
//! are borrowed and which keep their copy; run each program in the `off`, `tir`, and
//! `typed` modes at every step limit; check that a read kept while its holder is written
//! in place sees the old value; check reference counts after many reads and on two
//! threads; count live allocations, so a leak or a double free fails here; and compare
//! 2,000 generated programs that read a holder and then write it.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use common::modes::*;
use common::numbers::{Rng, SEED};
use common::owned::agree_typed;
use rift::store::Workspace;
use rift::value::{Fields, Items, Value};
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

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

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

/// Functions whose reads are borrowed, functions where a use of the read keeps its copy,
/// and a `main` that calls each and prints the results. A read kept while its holder is
/// written in place must show the value from before the write.
const READS: &str = r#"module t

type Q = record {
  n: I64
  t: Text
}

type P = record {
  n: I64
  t: Text
  q: Q
}

type S = union {
  A
  B(I64, Q)
}

function weight(p: P) -> I64 {
  return p.n + p.q.n
}

function total(ps: List<P>) -> I64 {
  var t = 0
  for p in ps {
    t = t + p.n
  }
  return t
}

/// Writes its list in place: the caller gave up its reference.
function bump(ps: List<P>) -> List<P> {
  return list_update<P>(ps, 0, fn(p: P) -> P { return P { ..p, n: p.n + 50 } })
}

function weigh_case(s: S) -> I64 {
  return match s {
    S.A => 1
    S.B(n, q) => n + q.n
  }
}

/// `a` and `a.q` are only read, and `ps` holds them to the end: two borrowed reads.
function read_index(ps: List<P>, i: I64) -> I64 {
  const a = ps[i]
  return a.n + a.q.n
}

/// A `for` loop's element and a field of it: two borrowed reads.
function read_for(ps: List<P>) -> I64 {
  var t = 0
  for p in ps {
    t = t + p.n * 3 + p.q.n
  }
  return t
}

/// A field of a record, and a text field of that, compared: two borrowed reads.
function read_field(p: P) -> I64 {
  const q = p.q
  if q.t == "x" {
    return q.n
  }
  return q.n + 1
}

/// A case value bound in `match`: one borrowed read.
function read_case(s: S) -> I64 {
  return match s {
    S.A => 0
    S.B(n, q) => n * 10 + q.n
  }
}

/// A step and a call between the read and its last use.
function read_across_a_call(ps: List<P>, i: I64) -> I64 {
  const a = ps[i]
  const n = weight(ps[0])
  return a.n + n + a.q.n
}

/// Returned: the copy is kept.
function keep_returned(ps: List<P>) -> P {
  return ps[0]
}

/// Stored in a list: the copies are kept.
function keep_stored(ps: List<P>) -> List<P> {
  return [ps[1], ps[0]]
}

/// Captured by a function value that is made: the copy is kept.
function keep_captured(ps: List<P>) -> I64 {
  const a = ps[0]
  const f = fn(k: I64) -> I64 { return a.n + k }
  return f(1)
}

/// Passed to a call of a function that borrows it (plan 068): borrowed.
function keep_called(ps: List<P>) -> I64 {
  return weight(ps[1])
}

function stored(p: P) -> List<P> {
  return [p]
}

function stash(s: S) -> List<S> {
  return [s]
}

/// Passed to a call, which takes it: the copy is kept.
function keep_called_by_a_taker(ps: List<P>) -> I64 {
  return list_length<P>(stored(ps[1]))
}

/// The case is passed on to a function that takes it, before the last read of its value.
function keep_case_after_a_taker(s: S) -> I64 {
  return match s {
    S.A => 0
    S.B(n, q) => list_length<S>(stash(s)) * 100 + q.n
  }
}

/// A chain: `ps[0]` is borrowed, but `ps` is taken by a list before the last read of its
/// field, so the field keeps its copy.
function keep_chain_after_a_taker(ps: List<P>) -> I64 {
  const q = ps[0].q
  const n = list_length<List<P>>([ps])
  return q.n * 1000 + n
}

/// The holder is written in place by `list_set` before the last read: the copy is kept,
/// and the read shows the old value.
function keep_after_set(ps: List<P>) -> I64 {
  const a = ps[0]
  const changed = list_set<P>(ps, 0, ps[1])
  return a.n * 1000 + changed[0].n
}

/// The same with `list_update`.
function keep_after_update(ps: List<P>) -> I64 {
  const a = ps[0]
  const changed = list_update<P>(ps, 0, fn(p: P) -> P { return P { ..p, n: 100 } })
  return a.n * 1000 + changed[0].n
}

/// The same through a function that takes the list and writes it in place.
function keep_after_call(ps: List<P>) -> I64 {
  const a = ps[0]
  const changed = bump(ps)
  return a.n * 1000 + changed[0].n
}

/// The record is updated in place before the last read of its field.
function keep_field_after_update(p: P) -> I64 {
  const q = p.q
  const p2 = P { ..p, q: Q { n: 7, t: "y" } }
  return q.n * 10 + p2.q.n
}

/// The case is passed on, at its last use, before the last read of its value.
function keep_case_after_call(s: S) -> I64 {
  return match s {
    S.A => 0
    S.B(n, q) => weigh_case(s) * 100 + q.n
  }
}

/// A chain: `ps[0]` is borrowed, but `ps` is taken before the last read of its field,
/// so the field keeps its copy.
function keep_chain_after_call(ps: List<P>) -> I64 {
  const q = ps[0].q
  const n = total(ps)
  return q.n * 1000 + n
}

function main() -> Unit
effects { io }
{
  const q1 = Q { n: 1, t: "x" }
  const q2 = Q { n: 2, t: "yz" }
  const ps = [P { n: 10, t: "a", q: q1 }, P { n: 20, t: "b", q: q2 }]
  print(text_of_int(read_index(ps, 1)))
  print(text_of_int(read_for(ps)))
  print(text_of_int(read_field(ps[0])) + " " + text_of_int(read_field(ps[1])))
  print(text_of_int(read_case(S.B(4, q2))) + " " + text_of_int(read_case(S.A)))
  print(text_of_int(read_across_a_call(ps, 1)))
  print(text_of_int(keep_returned(ps).n))
  print(text_of_int(total(keep_stored(ps))))
  print(text_of_int(keep_captured(ps)))
  print(text_of_int(keep_called(ps)))
  print(text_of_int(keep_after_set(ps)))
  print(text_of_int(keep_after_update(ps)))
  print(text_of_int(keep_after_call(ps)))
  print(text_of_int(keep_field_after_update(ps[1])))
  print(text_of_int(keep_case_after_call(S.B(3, q1))))
  print(text_of_int(keep_chain_after_call(ps)))
  var mine = [P { n: 1, t: "m", q: q2 }, P { n: 2, t: "n", q: q1 }]
  print(text_of_int(keep_after_set(mine)))
  print(text_of_int(keep_after_update(mine)))
  print(text_of_int(keep_after_call(mine)))
  print(text_of_int(keep_chain_after_call(mine)))
  print(text_of_int(total(ps)) + " " + text_of_int(total(mine)))
}
"#;

/// What `main` of `READS` prints: a kept read shows the value from before the write.
const READS_OUTPUT: &str = "22
93
1 3
42 0
33
10
30
11
22
10020
10100
10060
27
401
1030
1002
1100
1051
2003
30 3
";

/// The borrowed reads and the reads that keep their copy in the printed form of `t.name`:
/// the lines `= borrow`, and the lines `= index`, `= field`, and `= payload` of an owned
/// value.
fn reads_of(ws: &Workspace, name: &str) -> (usize, usize, String) {
    let id = ws.lookup("t", name).expect("the function exists");
    let form = format!("{}", ws.typed(id).expect("the function has a typed form"));
    let lines = || form.lines().map(str::trim);
    let borrowed = lines().filter(|l| l.contains("= borrow ")).count();
    let copied = lines()
        .filter(|l| l.contains("= index ") || l.contains("= field v") || l.contains("= payload v"))
        .count();
    (borrowed, copied, form)
}

#[test]
fn the_printed_form_shows_which_reads_are_borrowed_and_which_keep_their_copy() {
    let ws = workspace(&[("t.rift", READS)]);
    // `weight`, `weigh_case`, and `total` borrow their parameters (plan 068), so a read
    // passed to them is borrowed too.
    let expected: [(&str, usize, usize); 19] = [
        ("read_index", 2, 0),
        ("read_for", 2, 0),
        ("read_field", 2, 0),
        ("read_case", 1, 0),
        ("read_across_a_call", 3, 0),
        ("keep_returned", 0, 1),
        ("keep_stored", 0, 2),
        ("keep_captured", 0, 1),
        ("keep_called", 1, 0),
        ("keep_called_by_a_taker", 0, 1),
        ("keep_after_set", 1, 2),
        ("keep_after_update", 1, 1),
        ("keep_after_call", 1, 1),
        ("keep_field_after_update", 1, 1),
        ("keep_case_after_call", 1, 0),
        ("keep_case_after_a_taker", 0, 1),
        ("keep_chain_after_call", 2, 0),
        ("keep_chain_after_a_taker", 1, 1),
        ("weight", 1, 0),
    ];
    for (name, borrowed, copied) in expected {
        let (b, c, form) = reads_of(&ws, name);
        assert_eq!((b, c), (borrowed, copied), "t.{name}:\n{form}");
    }
    // `list_update` at the last use of its list takes the list itself: no copy of it is
    // made and given up at once.
    for name in ["bump", "keep_after_update"] {
        let (_, _, form) = reads_of(&ws, name);
        assert!(!form.contains("= dup "), "t.{name}:\n{form}");
    }
}

#[test]
fn borrowed_and_kept_reads_print_the_same_in_every_mode_and_a_kept_read_sees_the_old_value() {
    let ws = workspace(&[("t.rift", READS)]);
    let o = agree_in_every_mode(&ws, None, "reads");
    assert_eq!(o.output, READS_OUTPUT);
    assert_eq!(o.result, Ok("Unit".into()));
}

#[test]
fn every_step_limit_from_1_to_300_agrees_on_borrowed_and_kept_reads() {
    let ws = workspace(&[("t.rift", READS)]);
    let mut stopped = 0;
    for limit in 1..=300 {
        let o = agree_in_every_mode(&ws, Some(limit), &format!("limit {limit}"));
        stopped += o.result.is_err() as u32;
    }
    // `main` counts 92 steps, so each lower limit stops it.
    assert_eq!(stopped, 92);
}

/// Reads that stop the program between the read and its last use: an index outside the
/// list, and a failed `requires` check of a callee.
const STOPS: &str = r#"module t

type P = record {
  n: I64
  t: Text
}

function small(n: I64) -> I64
requires n < 25
{
  return n
}

function pick(ps: List<P>, i: I64, j: I64) -> I64 {
  const a = ps[i]
  const b = ps[j]
  return a.n + small(b.n) + text_length(a.t)
}

function main() -> Unit
effects { io }
{
  const ps = [P { n: 10, t: "a" }, P { n: 30, t: "bb" }]
  print(text_of_int(pick(ps, 0, 0)))
  print(text_of_int(pick(ps, 1, 0)))
  print(text_of_int(pick(ps, 1, 1)))
}
"#;

const STOPS_OUT_OF_RANGE: &str = r#"module t

type P = record {
  n: I64
  t: Text
}

function pick(ps: List<P>, i: I64, j: I64) -> I64 {
  const a = ps[i]
  const b = ps[j]
  return a.n + b.n
}

function main() -> Unit
effects { io }
{
  const ps = [P { n: 10, t: "a" }, P { n: 30, t: "bb" }]
  print(text_of_int(pick(ps, 0, 1)))
  print(text_of_int(pick(ps, 1, 2)))
}
"#;

#[test]
fn a_stop_between_a_borrowed_read_and_its_last_use_agrees_and_leaks_nothing() {
    for src in [STOPS, STOPS_OUT_OF_RANGE] {
        let ws = workspace(&[("t.rift", src)]);
        let o = agree_in_every_mode(&ws, None, src);
        assert!(o.result.is_err(), "{src}");
        // `a`, `b`, and in `STOPS` also `a.t`, which `text_length` only reads (plan 073).
        let want = if src == STOPS { 3 } else { 2 };
        let (b, _, form) = reads_of(&ws, "pick");
        assert_eq!(b, want, "{form}");
        for mode in MODES {
            no_leak(&ws, mode, None, src);
            for limit in 1..=120 {
                no_leak(&ws, mode, Some(limit), src);
            }
        }
    }
}

#[test]
fn borrowed_and_kept_reads_leak_nothing_at_any_step_limit() {
    let ws = workspace(&[("t.rift", READS)]);
    for mode in MODES {
        no_leak(&ws, mode, None, "reads");
        for limit in 1..=300 {
            no_leak(&ws, mode, Some(limit), "reads");
        }
    }
}

/// `reads` reads elements, fields, and case values `n` times, each borrowed.
const MANY: &str = r#"module t

type Q = record {
  n: I64
  t: Text
}

type P = record {
  n: I64
  t: Text
  q: Q
}

type S = union {
  A
  B(I64, Q)
}

function reads(ps: List<P>, ss: List<S>, n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    const a = ps[i % 2]
    const q = a.q
    total = total + a.n + q.n
    if q.t == "x" {
      total = total + 1
    }
    match ss[i % 2] {
      S.B(w, r) => {
        total = total + w + r.n
      }
      S.A => {
        total = total + 2
      }
    }
    i = i + 1
  }
  return total
}
"#;

/// The lists `reads` takes, and the values they hold.
fn many_lists() -> (Vec<Value>, Vec<Value>) {
    let q1 = Value::Record(Fields::from(vec![Value::Int(1), Value::text("x")]));
    let q2 = Value::Record(Fields::from(vec![Value::Int(2), Value::text("yz")]));
    let p1 = Value::Record(Fields::from(vec![
        Value::Int(10),
        Value::text("a"),
        q1.clone(),
    ]));
    let p2 = Value::Record(Fields::from(vec![
        Value::Int(20),
        Value::text("b"),
        q2.clone(),
    ]));
    let s = Value::Variant(1, Some(Fields::from(vec![Value::Int(5), q2.clone()])));
    let lists = vec![
        Value::List(Items::from(vec![p1.clone(), p2.clone()])),
        Value::List(Items::from(vec![s.clone(), Value::Variant(0, None)])),
    ];
    (lists, vec![q1, q2, p1, p2, s])
}

fn counts(values: &[Value]) -> Vec<Option<usize>> {
    values.iter().map(|v| v.count()).collect()
}

/// What `reads` returns after `n` passes.
fn many_result(n: i64) -> i64 {
    let even = 10 + 1 + 1 + 5 + 2;
    let odd = 20 + 2 + 2;
    n / 2 * (even + odd) + (n % 2) * even
}

#[test]
fn a_million_borrowed_reads_leave_the_counts_where_they_started() {
    let ws = workspace(&[("t.rift", MANY)]);
    let reads = ws.lookup("t", "reads").unwrap();
    let (b, c, form) = reads_of(&ws, "reads");
    assert_eq!((b, c), (5, 0), "{form}");
    let (lists, held) = many_lists();
    let start = counts(&held);
    for mode in MODES {
        let n = if mode == Native::Off {
            10_000
        } else {
            1_000_000
        };
        let mut args = lists.clone();
        args.push(Value::Int(n));
        let (o, _) = run_entry(&ws, reads, args, mode, None);
        assert_eq!(counts(&held), start, "{mode:?}");
        assert_eq!(o.result, Ok(format!("Int({})", many_result(n))), "{mode:?}");
    }
}

#[test]
fn two_threads_that_borrow_from_a_shared_list_and_record_agree_with_one_thread() {
    let ws = workspace(&[("t.rift", MANY), ("u.rift", READS_ON_SHARED)]);
    let reads = ws.lookup("t", "reads").unwrap();
    let fields = ws.lookup("u", "fields").unwrap();
    let (lists, held) = many_lists();
    let record = held[2].clone();
    let start = counts(&held);
    let with_n = |n: i64| {
        let mut args = lists.clone();
        args.push(Value::Int(n));
        args
    };
    for mode in [Native::Tir, Native::Typed] {
        let alone = run_entry(&ws, reads, with_n(200_000), mode, None).0;
        let alone_fields = run_entry(
            &ws,
            fields,
            vec![record.clone(), Value::Int(200_000)],
            mode,
            None,
        )
        .0;
        let together: Vec<(Outcome, Outcome)> = std::thread::scope(|s| {
            let runs: Vec<_> = (0..2)
                .map(|_| {
                    let (args, r) = (with_n(200_000), record.clone());
                    let ws = &ws;
                    s.spawn(move || {
                        let a = run_entry(ws, reads, args, mode, None).0;
                        let b = run_entry(ws, fields, vec![r, Value::Int(200_000)], mode, None).0;
                        (a, b)
                    })
                })
                .collect();
            runs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for (a, b) in together {
            assert_eq!(a, alone, "{mode:?}");
            assert_eq!(b, alone_fields, "{mode:?}");
        }
        assert_eq!(counts(&held), start, "{mode:?}");
    }
}

/// `fields` borrows a field of a record many times.
const READS_ON_SHARED: &str = r#"module u

import t

function fields(p: t.P, n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    const q = p.q
    total = total + q.n + text_length(p.t)
    i = i + 1
  }
  return total
}
"#;

/// A generator of programs that read a list, a record, or a case, and then write the
/// holder, pass it on, or read it again, in loops and branches, so that some reads are
/// borrowed and some keep their copy.
struct Gen {
    rng: Rng,
    depth: u32,
    counters: u32,
}

const GENERATED_PRELUDE: &str = r#"module t

type Q = record {
  n: I64
  t: Text
}

type P = record {
  n: I64
  q: Q
}

type S = union {
  A
  B(I64, Q)
}

function sum(ps: List<P>) -> I64 {
  var t = 0
  for p in ps {
    t = t + p.n % 1000 + p.q.n % 100
  }
  return t
}

function bump(ps: List<P>, k: I64) -> List<P> {
  return list_update<P>(ps, k % list_length<P>(ps), fn(p: P) -> P { return P { ..p, n: p.n + 1 } })
}

function weigh(s: S) -> I64 {
  return match s {
    S.A => 1
    S.B(n, q) => n + q.n
  }
}

"#;

impl Gen {
    /// An index into `ps`: mostly inside it, sometimes past its end.
    fn index(&mut self) -> String {
        if self.rng.chance(4) {
            return self.rng.pick(&["(0 - 1)", "list_length<P>(ps)"]).into();
        }
        match self.rng.below(3) {
            0 => "0".into(),
            1 => "(i0 % 7 + 7) % list_length<P>(ps)".into(),
            _ => "list_length<P>(ps) - 1".into(),
        }
    }

    fn fresh(&mut self, prefix: &str) -> String {
        self.counters += 1;
        format!("{prefix}{}", self.counters)
    }

    /// Something done to the holder `ps`, `r`, or `s` between a read and its last use.
    fn write(&mut self, indent: &str) -> String {
        match self.rng.below(9) {
            0 => format!("{indent}ps = list_set<P>(ps, 0, P {{ n: i0, q: r.q }})\n"),
            1 => format!(
                "{indent}ps = list_update<P>(ps, {}, fn(p: P) -> P {{ return P {{ ..p, n: p.n + 7 }} }})\n",
                self.index()
            ),
            2 => format!("{indent}ps = bump(ps, i0)\n"),
            3 => format!("{indent}ps = list_push<P>(ps, r)\n"),
            4 => format!("{indent}r = P {{ ..r, q: Q {{ n: i0 % 9, t: \"w\" }} }}\n"),
            5 => format!("{indent}s = S.B(i0 % 5, r.q)\n"),
            6 => format!("{indent}saved = ps\n"),
            7 => format!("{indent}i0 = i0 + sum(ps) % 10\n"),
            _ => format!("{indent}i0 = i0 + weigh(s) % 10\n"),
        }
    }

    fn statement(&mut self, indent: &str) -> String {
        let inner = format!("{indent}  ");
        match self.rng.below(12) {
            0..=2 => {
                // A list element read, a write, and the read used again.
                let a = self.fresh("a");
                let i = self.index();
                let w = self.write(indent);
                format!(
                    "{indent}const {a} = ps[{i}]\n{indent}i0 = i0 + {a}.n % 100\n{w}{indent}i0 = i0 + {a}.q.n + text_length({a}.q.t)\n"
                )
            }
            3 | 4 => {
                // A record field read, a write, and the read used again.
                let q = self.fresh("q");
                let w = self.write(indent);
                format!(
                    "{indent}const {q} = r.q\n{w}{indent}if {q}.t == \"x\" {{\n{inner}i0 = i0 + 1\n{indent}}}\n{indent}i0 = i0 + {q}.n\n"
                )
            }
            5 => {
                // A case value read in `match`, a write, and the read used again.
                let w = self.write(&format!("{inner}  "));
                format!(
                    "{indent}match s {{\n{inner}S.A => {{\n{inner}  i0 = i0 + 1\n{inner}}}\n{inner}S.B(n, c) => {{\n{w}{inner}  i0 = i0 + n % 10 + c.n\n{inner}}}\n{indent}}}\n"
                )
            }
            6 => {
                let e = self.fresh("e");
                let w = if self.rng.chance(30) {
                    self.write(&format!("{inner}  "))
                } else {
                    String::new()
                };
                format!(
                    "{indent}for {e} in ps {{\n{inner}if {e}.n % 3 == 0 {{\n{w}{inner}  i0 = i0 + 1\n{inner}}}\n{inner}i0 = i0 + {e}.q.n % 4\n{indent}}}\n"
                )
            }
            7 => {
                // A read on one side of a branch, written on the other.
                let a = self.fresh("a");
                let i = self.index();
                let w = self.write(&inner);
                format!(
                    "{indent}const {a} = ps[{i}]\n{indent}if i0 % 2 == 0 {{\n{w}{indent}}} else {{\n{inner}i0 = i0 + {a}.n % 10\n{indent}}}\n{indent}i0 = i0 + {a}.q.n\n"
                )
            }
            8 => self.write(indent),
            9 => format!("{indent}i0 = (i0 + 3) % 1000\n"),
            _ if self.depth < 2 => self.while_loop(indent),
            _ => format!("{indent}i0 = i0 + list_length<P>(saved)\n"),
        }
    }

    fn while_loop(&mut self, indent: &str) -> String {
        let n = self.fresh("n");
        let bound = self.rng.pick(&["2", "3", "5", "40", "1000000"]);
        let inner = format!("{indent}  ");
        self.depth += 1;
        let mut out = format!("{indent}var {n} = 0\n{indent}while {n} < {bound} {{\n");
        for _ in 0..1 + self.rng.below(4) {
            out.push_str(&self.statement(&inner));
        }
        out.push_str(&format!("{inner}{n} = {n} + 1\n{indent}}}\n"));
        self.depth -= 1;
        out
    }
}

/// A generated program: the helpers, then `main` with the holders, statements, and a
/// print of what they hold.
fn generated(rng: Rng) -> (String, Rng) {
    let mut g = Gen {
        rng,
        depth: 0,
        counters: 0,
    };
    let mut body = String::new();
    for _ in 0..2 + g.rng.below(5) {
        body.push_str(&g.statement("  "));
    }
    let src = format!(
        "{GENERATED_PRELUDE}function main() -> Unit
effects {{ io }}
{{
  var ps: List<P> = [P {{ n: 1, q: Q {{ n: 2, t: \"x\" }} }}, P {{ n: 3, q: Q {{ n: 4, t: \"yz\" }} }}]
  var r = P {{ n: 5, q: Q {{ n: 6, t: \"x\" }} }}
  var s = S.B(7, Q {{ n: 8, t: \"s\" }})
  var saved = ps
  var i0 = 0
{body}  print(text_of_int(i0) + \" \" + text_of_int(sum(ps)) + \" \" + text_of_int(sum(saved)) + \" \" + text_of_int(r.n + r.q.n) + \" \" + text_of_int(weigh(s)))
}}
"
    );
    (src, g.rng)
}

#[test]
fn generated_programs_that_read_and_then_write_a_holder_agree_in_tir_and_typed_mode() {
    let m = Modes {
        base: Native::Tir,
        new: Native::Typed,
    };
    let mut rng = Rng(SEED ^ 0x63);
    let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
    let (mut borrowed, mut copied) = (0, 0);
    for n in 0..2000 {
        let (src, next) = generated(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        let (b, c, _) = reads_of(&ws, "main");
        borrowed += b;
        copied += c;
        let (o, stats) = agree_typed(m, &ws, Some(5000), &format!("program {n}:\n{src}"));
        assert!(stats.entry_typed, "program {n}");
        match &o.result {
            Ok(_) => normal += 1,
            Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
            Err(_) => by_error += 1,
        }
    }
    println!(
        "ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}; reads borrowed: {borrowed}, copied: {copied}"
    );
    assert!(normal >= 100 && by_limit >= 100 && by_error >= 100);
    assert!(borrowed >= 1000 && copied >= 1000, "{borrowed} {copied}");
}

#[test]
fn generated_programs_that_read_and_then_write_a_holder_agree_with_bytecode() {
    let mut rng = Rng(SEED ^ 0x63);
    for n in 0..2000 {
        let (src, next) = generated(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        agree_in_every_mode(&ws, Some(5000), &format!("program {n}:\n{src}"));
    }
}

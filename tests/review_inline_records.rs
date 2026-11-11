//! Machine code reads record fields and case values, updates a record with one
//! reference, takes a field out of one, and copies and drops counted values inline
//! (plan 059). These tests run each program in the `off`, `tir`, and `typed` modes, which
//! must print the same output, end the same way with the same message and frames, and
//! count the same steps; check that an update in place is never seen through another
//! holder of the record; run the paths that go to the runtime; check reference counts
//! after many reads and on two threads; and count live allocations, so a leak or a
//! double free fails here.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use common::modes::*;
use common::owned::agree_typed;
use common::{kinds, numbers, shapes};
use rift::store::Workspace;
use rift::value::{Fields, Items, Map, Value};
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

/// A record with a field of every kind, and a union with a case of each group of
/// kinds: read, updated one field at a time and several at once, matched, and bound.
const EVERY_KIND: &str = r#"type Inner = record {
  n: I64
  label: Text
}

type Shape = union {
  Empty
  Circle(F64)
  Box(I64, Text)
}

type All = record {
  a: I64
  b: I32
  c: U8
  d: U32
  e: U64
  f: F64
  g: Bool
  h: Unit
  t: Text
  xs: List<I64>
  m: Map<Text, I64>
  inner: Inner
  s: Shape
  fun: fn(I64) -> I64
}

type Case = union {
  Nothing
  Ints(I64, I32, U8, U32, U64)
  Floats(F64, Bool, Unit)
  Owned(Text, List<I64>, Map<Text, I64>, Inner, Shape, fn(I64) -> I64)
}

function shape(s: Shape) -> Text {
  return match s {
    Shape.Empty => "empty"
    Shape.Circle(r) => "circle " + text_of_f64(r)
    Shape.Box(w, name) => "box " + text_of_int(w) + " " + name
  }
}

function numbers(r: All) -> Text {
  return text_of_int(r.a) + " " + show_i32(r.b) + " " + show_u8(r.c) + " " + show_u32(r.d) + " " + show_u64(r.e) + " " + text_of_f64(r.f) + " " + if r.g { "yes" } else { "no" }
}

function owned(r: All) -> Text {
  const h: Unit = r.h
  return r.t + " " + text_of_int(list_length<I64>(r.xs)) + " " + text_of_int(map_get_or<Text, I64>(r.m, "k", 0 - 1)) + " " + text_of_int(r.inner.n) + " " + r.inner.label + " " + shape(r.s) + " " + text_of_int(r.fun(r.a))
}

function show(r: All) -> Text {
  return numbers(r) + " | " + owned(r)
}

function make(n: I64) -> All {
  const k = n * 3
  return All {
    a: n, b: 0 - 2147483647 - 1, c: 255, d: 4294967295, e: 18446744073709551615, f: 0.5 + f64_of_int(n), g: n > 1, h: (),
    t: "text", xs: [n, 2, 3], m: map_set<Text, I64>(map_empty<Text, I64>(), "k", n), inner: Inner { n: n + 1, label: "in" },
    s: Shape.Box(n, "b"), fun: fn(x: I64) -> I64 { return x + k }
  }
}

function case_text(c: Case) -> Text {
  match c {
    Case.Nothing => return "nothing"
    Case.Ints(a, b, u, w, e) => return text_of_int(a) + " " + show_i32(b) + " " + show_u8(u) + " " + show_u32(w) + " " + show_u64(e)
    Case.Floats(f, g, h) => {
      const unit: Unit = h
      return text_of_f64(f) + if g { " yes" } else { " no" }
    }
    Case.Owned(t, xs, m, inner, s, fun) => return t + " " + text_of_int(list_length<I64>(xs)) + " " + text_of_int(map_size<Text, I64>(m)) + " " + inner.label + " " + shape(s) + " " + text_of_int(fun(2))
  }
}

function update_each(r: All, i: I64) -> All {
  return match i % 14 {
    0 => All { ..r, a: r.a + 1 }
    1 => All { ..r, b: r.b + 1 }
    2 => All { ..r, c: r.c - 1 }
    3 => All { ..r, d: r.d - 1 }
    4 => All { ..r, e: r.e - 1 }
    5 => All { ..r, f: r.f * 2.0 }
    6 => All { ..r, g: !r.g }
    7 => All { ..r, h: () }
    8 => All { ..r, t: r.t + "!" }
    9 => All { ..r, xs: list_push<I64>(r.xs, i) }
    10 => All { ..r, m: map_set<Text, I64>(r.m, "k", i) }
    11 => All { ..r, inner: Inner { ..r.inner, n: r.inner.n * 2 } }
    12 => All { ..r, s: Shape.Circle(r.f) }
    _ => All { ..r, fun: fn(x: I64) -> I64 { return x * i } }
  }
}

function several(r: All) -> All {
  return All { ..r, a: r.a * 2, f: r.f + 1.0, t: r.t + "?", xs: [9], g: false, s: Shape.Empty, inner: Inner { n: 0, label: r.inner.label + "+" } }
}

function main() -> Unit
effects { io }
{
  var r = make(2)
  print(show(r))
  var i = 0
  while i < 28 {
    r = update_each(r, i)
    i = i + 1
  }
  print(show(r))
  const before = r
  r = several(r)
  print(show(r))
  print(show(before))
  const cases = [
    Case.Nothing,
    Case.Ints(0 - 9223372036854775807 - 1, 2147483647, 7, 65536, 9223372036854775808),
    Case.Floats(0.0 / 0.0, true, ()),
    Case.Owned("own", [1, 2], map_empty<Text, I64>(), Inner { n: 1, label: "inner" }, Shape.Circle(1.5), fn(x: I64) -> I64 { return x * x })
  ]
  for c in cases {
    print(case_text(c))
  }
}
"#;

const EVERY_KIND_OUTPUT: &str =
    "2 -2147483648 255 4294967295 18446744073709551615 2.5 yes | text 3 2 3 in box 2 b 8
4 -2147483646 253 4294967293 18446744073709551613 10.0 yes | text!! 5 24 12 in circle 10.0 108
8 -2147483646 253 4294967293 18446744073709551613 11.0 no | text!!? 1 24 0 in+ empty 216
4 -2147483646 253 4294967293 18446744073709551613 10.0 yes | text!! 5 24 12 in circle 10.0 108
nothing
-9223372036854775808 2147483647 7 65536 9223372036854775808
NaN yes
own 2 0 inner circle 1.5 4
";

fn every_kind() -> Workspace {
    let src = format!("module t\n\n{}{EVERY_KIND}", kinds::show_functions());
    workspace(&[("t.rift", &src)])
}

#[test]
#[ignore = "plan 059: runs once the inline code lands"]
fn every_kind_of_field_and_case_value_reads_updates_and_binds_the_same_in_every_mode() {
    let ws = every_kind();
    let o = agree_in_every_mode(&ws, None, "every kind");
    assert_eq!(o.result, Ok("Unit".into()));
    assert_eq!(o.output, EVERY_KIND_OUTPUT);
}

#[test]
#[ignore = "plan 059: runs once the inline code lands"]
fn every_step_limit_from_1_to_300_agrees_on_every_kind_of_field_and_case_value() {
    let ws = every_kind();
    let full = agree_in_every_mode(&ws, None, "every kind");
    assert!(full.steps > 300, "{} steps", full.steps);
    for limit in 1..=300 {
        let o = agree_in_every_mode(&ws, Some(limit), &format!("every kind at {limit}"));
        assert!(o.result.is_err(), "stopped at {limit}");
    }
}

/// A record held by two names, by a list, by another record, by a function value's
/// capture, and passed to a function that updates it. Each update after the record gains
/// another holder copies it.
const ALIASES: &str = r#"module t

type P = record {
  x: I64
  f: F64
  on: Bool
  t: Text
  xs: List<I64>
}

type Wrap = record {
  p: P
  n: I64
}

function show(p: P) -> Text {
  var s = text_of_int(p.x) + "/" + text_of_f64(p.f) + "/" + if p.on { "on" } else { "off" } + "/" + p.t + "/"
  for x in p.xs {
    s = s + text_of_int(x) + ","
  }
  return s
}

/// Updates its own record twice: in place when the caller gave its only reference.
function bump(p: P) -> P {
  var q = P { ..p, x: p.x + 1, f: p.f * 2.0 }
  q = P { ..q, t: q.t + "b", xs: list_push<I64>(q.xs, 7), on: !q.on }
  return q
}

function main() -> Unit
effects { io }
{
  var a = P { x: 1, f: 1.5, on: true, t: "a", xs: [1] }
  const b = a
  a = P { ..a, x: 10 }
  a = P { ..a, f: 2.5, t: "a2" }
  print(show(a) + " " + show(b))
  var list = [a, b]
  a = P { ..a, x: 20, on: false }
  print(show(a) + " " + show(list[0]))
  const w = Wrap { p: a, n: 1 }
  a = P { ..a, x: 30, xs: [3] }
  print(show(a) + " " + show(w.p))
  const snap = a
  const f = fn(k: I64) -> Text { return text_of_int(snap.x + k) + snap.t }
  a = P { ..a, x: 40, t: "a4" }
  print(show(a) + " " + f(1))
  const c = bump(a)
  print(show(a) + " " + show(c))
  const d0 = bump(bump(c))
  print(show(c) + " " + show(d0))
  var d = a
  var i = 0
  while i < 3 {
    d = P { ..d, x: d.x + i, f: d.f + 1.0 }
    i = i + 1
  }
  print(show(a) + " " + show(d))
  list = list_update<P>(list, 0, fn(p: P) -> P { return P { ..p, x: 99, t: p.t + "u" } })
  print(show(list[0]) + " " + show(list[1]) + " " + show(b))
  const both = [w, Wrap { ..w, n: 2 }]
  const moved = Wrap { ..both[0], p: P { ..both[0].p, x: 0 - 1 } }
  print(show(both[0].p) + " " + show(both[1].p) + " " + show(moved.p) + " " + text_of_int(moved.n))
}
"#;

const ALIASES_OUTPUT: &str = "10/2.5/on/a2/1, 1/1.5/on/a/1,
20/2.5/off/a2/1, 10/2.5/on/a2/1,
30/2.5/off/a2/3, 20/2.5/off/a2/1,
40/2.5/off/a4/3, 31a2
40/2.5/off/a4/3, 41/5.0/on/a4b/3,7,
41/5.0/on/a4b/3,7, 43/20.0/on/a4bbb/3,7,7,7,
40/2.5/off/a4/3, 43/5.5/off/a4/3,
99/2.5/on/a2u/1, 1/1.5/on/a/1, 1/1.5/on/a/1,
20/2.5/off/a2/1, 20/2.5/off/a2/1, -1/2.5/off/a2/1, 1
";

#[test]
#[ignore = "plan 059: runs once the inline code lands"]
fn an_update_of_a_record_with_another_holder_is_not_seen_through_the_holder() {
    let ws = workspace(&[("t.rift", ALIASES)]);
    let o = agree_in_every_mode(&ws, None, "aliases");
    assert_eq!(o.result, Ok("Unit".into()));
    assert_eq!(o.output, ALIASES_OUTPUT);
}

/// The paths that go to the runtime: an update of a shared record, reads of a map field
/// and a function value field, the empty list and a case without values in fields, and
/// a field taken out of a record with one reference and out of a shared one.
const SLOW: &str = r#"module t

type S = record {
  m: Map<Text, I64>
  fun: fn(I64) -> I64
  empty: List<I64>
  none: Option<I64>
  some: Option<Text>
  t: Text
  n: I64
}

type Holder = record {
  items: List<I64>
  count: I64
}

function fill(n: I64) -> Holder {
  var h = Holder { items: [], count: 0 }
  var i = 0
  while i < n {
    h = Holder { ..h, items: list_push<I64>(h.items, i), count: h.count + 1 }
    i = i + 1
  }
  return h
}

function kept(n: I64) -> I64 {
  var h = Holder { items: [1, 2], count: 2 }
  const saved = h
  h = Holder { ..h, items: list_push<I64>(h.items, n) }
  return list_length<I64>(saved.items) * 10 + list_length<I64>(h.items)
}

function main() -> Unit
effects { io }
{
  const s = S { m: map_set<Text, I64>(map_empty<Text, I64>(), "a", 1), fun: fn(x: I64) -> I64 { return x + 1 }, empty: [], none: None, some: Some("x"), t: "t", n: 1 }
  const shared = s
  var u = S { ..s, n: 2 }
  var i = 0
  var total = 0
  while i < 50 {
    const m = u.m
    const g = u.fun
    const e = u.empty
    const o = u.none
    const p = u.some
    const ov = match o {
      Some(v) => v
      None => 1
    }
    const pv = match p {
      Some(x) => text_length(x)
      None => 0
    }
    total = total + map_size<Text, I64>(m) + g(i) + list_length<I64>(e) + ov + pv
    u = S { ..u, n: u.n + 1, m: map_set<Text, I64>(u.m, text_of_int(i), i), empty: [], none: Some(i), some: None, t: u.t + "." }
    i = i + 1
  }
  print(text_of_int(total) + " " + text_of_int(u.n) + " " + text_of_int(map_size<Text, I64>(u.m)) + " " + u.t)
  print(text_of_int(shared.n) + " " + text_of_int(map_size<Text, I64>(shared.m)) + " " + shared.t + " " + text_of_int(s.fun(1)))
  const h = fill(1000)
  print(text_of_int(h.count) + " " + text_of_int(list_length<I64>(h.items)) + " " + text_of_int(kept(5)))
}
"#;

const SLOW_OUTPUT: &str = "3728 52 51 t..................................................
1 1 t 2
1000 1000 23
";

#[test]
#[ignore = "plan 059: runs once the inline code lands"]
fn shared_records_and_map_function_and_empty_fields_take_the_runtime_path_and_agree() {
    let ws = workspace(&[("t.rift", SLOW)]);
    let o = agree_in_every_mode(&ws, None, "slow paths");
    assert_eq!(o.result, Ok("Unit".into()));
    assert_eq!(o.output, SLOW_OUTPUT);
}

/// A record of `n` fields, of `I64`, `Bool`, `F64`, and `Text` in turn, whose last
/// fields are read and updated: their offsets are past the reach of a load's immediate.
fn wide(n: usize) -> String {
    let kinds = ["I64", "Bool", "F64", "Text"];
    let values = ["7", "true", "1.5", "\"t\""];
    let mut src = String::from("module t\n\ntype W = record {\n");
    for i in 0..n {
        src.push_str(&format!("  f{i}: {}\n", kinds[i % 4]));
    }
    src.push_str("}\n\nfunction main() -> Unit\neffects { io }\n{\n  var w = W { ");
    let fields: Vec<String> = (0..n).map(|i| format!("f{i}: {}", values[i % 4])).collect();
    src.push_str(&fields.join(", "));
    src.push_str(" }\n  var k = 0\n  while k < 3 {\n");
    let (a, b, c, d) = (n - 4, n - 3, n - 2, n - 1);
    src.push_str(&format!(
        "    w = W {{ ..w, f{a}: w.f{a} + k, f{b}: !w.f{b}, f{c}: w.f{c} * 2.0, f{d}: w.f{d} + \"!\", f0: w.f0 + 1 }}\n"
    ));
    src.push_str("    k = k + 1\n  }\n");
    src.push_str(&format!(
        "  print(text_of_int(w.f{a}) + \" \" + if w.f{b} {{ \"t\" }} else {{ \"f\" }} + \" \" + text_of_f64(w.f{c}) + \" \" + w.f{d} + \" \" + text_of_int(w.f0))\n}}\n"
    ));
    src
}

#[test]
#[ignore = "plan 059: runs once the inline code lands"]
fn the_last_fields_of_a_record_of_600_fields_read_and_update_the_same_in_every_mode() {
    let ws = workspace(&[("t.rift", &wide(600))]);
    let o = agree_in_every_mode(&ws, None, "wide");
    assert_eq!(o.output, "10 f 12.0 t!!! 10\n");
    for mode in MODES {
        no_leak(&ws, mode, None, "wide");
    }
}

#[test]
#[ignore = "plan 059: runs once the inline code lands"]
fn reading_updating_and_matching_records_and_cases_leaks_nothing_at_any_step_limit() {
    let programs = [
        ("every kind", every_kind()),
        ("aliases", workspace(&[("t.rift", ALIASES)])),
        ("slow paths", workspace(&[("t.rift", SLOW)])),
    ];
    for (what, ws) in &programs {
        for mode in MODES {
            no_leak(ws, mode, None, what);
            for limit in 1..=300 {
                no_leak(ws, mode, Some(limit), what);
            }
        }
    }
}

/// `reads` reads the owned fields of its record, and the values of a case in one, `n`
/// times, and drops each copy.
const READS: &str = r#"module t

type Inner = record {
  n: I64
  label: Text
}

type Shape = union {
  Empty
  Box(I64, Text)
}

type R = record {
  t: Text
  xs: List<I64>
  inner: Inner
  s: Shape
  m: Map<Text, I64>
  f: F64
}

function reads(r: R, n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    const t = r.t
    const xs = r.xs
    const inner = r.inner
    const m = r.m
    total = total + text_length(t) + list_length<I64>(xs) + inner.n + text_length(inner.label) + map_size<Text, I64>(m)
    match r.s {
      Shape.Box(w, name) => {
        total = total + w + text_length(name) + text_length("key")
      }
      Shape.Empty => {
        total = total + 1
      }
    }
    i = i + 1
  }
  return total
}
"#;

/// The record `reads` takes, and the text, inner record, and case it holds.
fn reads_record() -> (Value, Value, Value, Value) {
    let text = Value::text("hello");
    let inner = Value::Record(Fields::from(vec![Value::Int(3), Value::text("in")]));
    let shape = Value::Variant(1, Some(Fields::from(vec![Value::Int(4), text.clone()])));
    let list = Value::List(Items::from_ints(&[1, 2]));
    let record = Value::Record(Fields::from(vec![
        text.clone(),
        list,
        inner.clone(),
        shape.clone(),
        Value::Map(Map::default()),
        Value::F64(0.5),
    ]));
    (record, text, inner, shape)
}

/// The counts of `values`.
fn counts(values: &[&Value]) -> Vec<Option<usize>> {
    values.iter().map(|v| v.count()).collect()
}

#[test]
#[ignore = "plan 059: runs once the inline code lands"]
fn a_million_reads_of_owned_fields_and_case_values_leave_the_counts_where_they_started() {
    let ws = workspace(&[("t.rift", READS)]);
    let reads = ws.lookup("t", "reads").unwrap();
    let (record, text, inner, shape) = reads_record();
    let start = counts(&[&record, &text, &inner, &shape]);
    assert_eq!(start, [Some(1), Some(3), Some(2), Some(2)]);
    let mut results = Vec::new();
    for mode in MODES {
        let n = if mode == Native::Off {
            10_000
        } else {
            1_000_000
        };
        let args = vec![record.clone(), Value::Int(n)];
        let (o, _) = run_entry(&ws, reads, args, mode, None);
        assert_eq!(counts(&[&record, &text, &inner, &shape]), start, "{mode:?}");
        results.push((n, o.result));
    }
    let per_pass = 5 + 2 + 3 + 2 + 4 + 5 + 3;
    for (n, result) in results {
        assert_eq!(result, Ok(format!("Int({})", n * per_pass)));
    }
}

#[test]
#[ignore = "plan 059: runs once the inline code lands"]
fn two_threads_that_share_a_record_agree_with_one_thread_and_keep_the_counts() {
    let ws = workspace(&[("t.rift", READS)]);
    let reads = ws.lookup("t", "reads").unwrap();
    let (record, text, inner, shape) = reads_record();
    let start = counts(&[&record, &text, &inner, &shape]);
    for mode in [Native::Tir, Native::Typed] {
        let alone = run_entry(
            &ws,
            reads,
            vec![record.clone(), Value::Int(200_000)],
            mode,
            None,
        )
        .0;
        let together: Vec<Outcome> = std::thread::scope(|s| {
            let runs: Vec<_> = (0..2)
                .map(|_| {
                    let r = record.clone();
                    let ws = &ws;
                    s.spawn(move || {
                        run_entry(ws, reads, vec![r, Value::Int(200_000)], mode, None).0
                    })
                })
                .collect();
            runs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for o in together {
            assert_eq!(o, alone, "{mode:?}");
        }
        assert_eq!(counts(&[&record, &text, &inner, &shape]), start, "{mode:?}");
    }
}

#[test]
#[ignore = "plan 059: runs once the inline code lands"]
fn generated_record_and_union_programs_agree_in_tir_and_typed_mode() {
    let m = Modes {
        base: Native::Tir,
        new: Native::Typed,
    };
    let mut rng = numbers::Rng(numbers::SEED ^ 0x59);
    let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
    for n in 0..2000 {
        let (src, _, next) = shapes::generated_program(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        let (o, stats) = agree_typed(m, &ws, Some(5000), &format!("program {n}:\n{src}"));
        assert!(stats.entry_typed, "program {n}");
        match &o.result {
            Ok(_) => normal += 1,
            Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
            Err(_) => by_error += 1,
        }
    }
    println!("ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}");
    assert!(normal >= 100 && by_limit >= 100 && by_error >= 100);
}

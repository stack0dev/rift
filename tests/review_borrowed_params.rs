//! A parameter that a function only reads is borrowed (plan 068): its caller passes the
//! value without giving it up, and the callee neither copies nor drops it. These tests
//! check which parameters are borrowed and which are taken; run programs whose borrowing
//! functions are reached directly, through function values, as a run's entry, from
//! examples and laws, and from the prelude's list functions, in the `off`, `tir`, and
//! `typed` modes at every step limit, and count live allocations; pass one value twice to
//! one call; stop inside a borrowing callee; check reference counts after a million
//! calls and on two threads; edit a callee from reading its parameter to storing it;
//! check that an update in place stays in place; and compare 2,000 generated programs
//! whose helper functions read, return a part of, or store their arguments.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use common::modes::*;
use common::numbers::{Rng, SEED};
use common::owned::agree_typed;
use rift::host::LiveHost;
use rift::store::Workspace;
use rift::value::{Fields, Items, Value};
use rift::vm::{self, Limits, Native};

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
    agree_entry_in_every_mode(ws, main, &[], max_steps, what)
}

/// Runs `entry` with `args` in every mode with `max_steps`, checks that the runs agree,
/// and returns the outcome.
fn agree_entry_in_every_mode(
    ws: &Workspace,
    entry: rift::check::SymbolId,
    args: &[Value],
    max_steps: Option<u64>,
    what: &str,
) -> Outcome {
    let (off, _) = run_entry(ws, entry, args.to_vec(), Native::Off, max_steps);
    for mode in [Native::Tir, Native::Typed] {
        let (o, stats) = run_entry(ws, entry, args.to_vec(), mode, max_steps);
        assert_eq!(off, o, "{mode:?} differs from off: {what}");
        assert!(
            stats.entry_typed,
            "{mode:?} did not run the entry typed: {what}"
        );
    }
    off
}

/// Runs `entry` of `ws` with `args` in `mode` with `max_steps` twice, then twice more, and
/// checks that the live allocations after the first two runs are those after the last two.
fn no_leak(
    ws: &Workspace,
    entry: rift::check::SymbolId,
    args: &[Value],
    mode: Native,
    max_steps: Option<u64>,
    what: &str,
) {
    let run = || {
        run_entry(ws, entry, args.to_vec(), mode, max_steps);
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

/// Whether each owned parameter of `t.name`'s form is borrowed, in order; a number
/// parameter is left out.
fn borrowed(ws: &Workspace, name: &str) -> Vec<bool> {
    let id = ws.lookup("t", name).expect("the function exists");
    let f = ws.typed(id).expect("the function has a typed form");
    of_form(f)
}

fn of_form(f: &rift::tir::Func) -> Vec<bool> {
    (f.params.iter().enumerate())
        .filter(|&(_, &p)| f.kind(p) == rift::tir::Kind::Value)
        .map(|(i, _)| f.borrows.has(i))
        .collect()
}

fn form(ws: &Workspace, name: &str) -> String {
    let id = ws.lookup("t", name).expect("the function exists");
    format!("{}", ws.typed(id).expect("the function has a typed form"))
}

/// Functions with each use that borrows a parameter and each use that takes it.
const USES: &str = r#"module t

type Q = record {
  n: I64
  t: Text
}

type P = record {
  n: I64
  t: Text
  q: Q
}

type Tree = union {
  Leaf
  Node(Tree, Tree)
}

function read_field(p: P) -> I64 {
  return p.n + p.q.n
}

function same_text(a: Text, b: Text) -> Bool {
  return a == b
}

function joined(a: Text, b: Text) -> Text {
  return a + b
}

function length(xs: List<I64>) -> I64 {
  return list_length<I64>(xs)
}

function element(ps: List<P>, i: I64) -> I64 {
  return ps[i].n + ps[i].q.n
}

function looped(ps: List<P>) -> I64 {
  var t = 0
  for p in ps {
    t = t + p.n
  }
  return t
}

function check(t: Tree) -> I64 {
  match t {
    Tree.Leaf => return 1
    Tree.Node(l, r) => return 1 + check(l) + check(r)
  }
}

function forward(p: P, k: I64) -> I64 {
  if k == 0 {
    return read_field(p)
  }
  return forward(p, k - 1)
}

function part(p: P) -> Q {
  return p.q
}

function returned(p: P) -> P {
  return p
}

function stored(p: P) -> List<P> {
  return [p]
}

function in_record(t: Text) -> Q {
  return Q { n: 1, t: t }
}

function captured(p: P) -> I64 {
  const f = fn(k: I64) -> I64 { return p.n + k }
  return f(1)
}

function updated(p: P) -> P {
  return P { ..p, n: 1 }
}

function pushed(xs: List<I64>) -> List<I64> {
  return list_push<I64>(xs, 1)
}

function to_prelude(t: Text) -> I64 {
  return list_length<Text>(list_insert<Text>(["a", "b"], 0, t))
}

function without(m: Map<Text, I64>, key: Text) -> Map<Text, I64> {
  return map_remove<Text, I64>(m, key)
}

function to_prelude_reader(t: Text) -> I64 {
  return text_length(t)
}

function to_taker(p: P) -> List<P> {
  return stored(p)
}

function to_value(f: fn(P) -> I64, p: P) -> I64 {
  return f(p)
}

function joined_on_a_branch(a: Text, b: Text, c: Bool) -> Text {
  var t = a
  if c {
    t = b
  }
  return t + "!"
}

function even(p: P, n: I64) -> I64 {
  if n == 0 {
    return p.n
  }
  return odd(p, n - 1)
}

function odd(p: P, n: I64) -> I64 {
  if n == 0 {
    return p.n + 1
  }
  return even(p, n - 1)
}

function even_kept(p: P, n: I64) -> I64 {
  if n == 0 {
    return p.n
  }
  return odd_kept(p, n - 1)
}

function odd_kept(p: P, n: I64) -> I64 {
  if n == 0 {
    return list_length<P>([p])
  }
  return even_kept(p, n - 1)
}

function first<T>(xs: List<T>) -> T {
  return xs[0]
}

function size<T>(xs: List<T>, unused: T) -> I64 {
  return list_length<T>(xs)
}

function itself<T>(x: T) -> T {
  return x
}

function weigh_each(ps: List<P>) -> List<I64> {
  return list_map<P, I64>(ps, fn(p: P) -> I64 { return p.n + p.q.n })
}

function keep_each(ps: List<P>) -> List<List<P>> {
  return list_map<P, List<P>>(ps, fn(p: P) -> List<P> { return [p] })
}

function main() -> Unit
effects { io }
{
  const q = Q { n: 2, t: "q" }
  const p = P { n: 1, t: "p", q: q }
  const ps = [p, P { n: 3, t: "r", q: q }]
  const tree = Tree.Node(Tree.Node(Tree.Leaf, Tree.Leaf), Tree.Leaf)
  print(text_of_int(read_field(p) + length([1, 2]) + element(ps, 1) + looped(ps) + check(tree)))
  print(text_of_int(forward(p, 3) + part(p).n + returned(p).n + list_length<P>(stored(p))))
  print(in_record("x").t + joined("a", "b") + joined_on_a_branch("c", "d", true))
  print(text_of_int(captured(p) + updated(p).n + list_length<I64>(pushed([1])) + to_prelude("abc")))
  print(text_of_int(list_length<P>(to_taker(p)) + to_value(read_field, p) + even(p, 5) + even_kept(p, 6)))
  print(text_of_int(first<P>(ps).n + size<Text>(["a", "b", "a"], "a") + itself<P>(p).n))
  print(text_of_int(list_length<I64>(weigh_each(ps)) + list_length<List<P>>(keep_each(ps))))
  if same_text("a", "a") {
    print("same")
  }
}
"#;

#[test]
fn each_use_that_reads_a_parameter_borrows_it_and_each_use_that_keeps_or_changes_it_takes_it() {
    let ws = workspace(&[("t.rift", USES)]);
    let expected: [(&str, &[bool]); 33] = [
        ("read_field", &[true]),
        ("same_text", &[true, true]),
        ("joined", &[true, true]),
        ("length", &[true]),
        ("element", &[true]),
        ("looped", &[true]),
        // Recursion that passes a part of the parameter on.
        ("check", &[true]),
        // Recursion that passes the parameter itself on, then to a function that borrows.
        ("forward", &[true]),
        // A part that is returned keeps its copy; the parameter is borrowed.
        ("part", &[true]),
        ("returned", &[false]),
        ("stored", &[false]),
        ("in_record", &[false]),
        ("captured", &[false]),
        ("updated", &[false]),
        ("pushed", &[false]),
        // A built-in that stores its argument takes it; one that only reads it borrows it
        // (plan 073).
        ("to_prelude", &[false]),
        ("to_prelude_reader", &[true]),
        ("without", &[false, true]),
        ("to_taker", &[false]),
        ("to_value", &[false, false]),
        // A jump passes `a` and `b` on to the join.
        ("joined_on_a_branch", &[false, false]),
        // A cycle of calls that only reads borrows; one taker makes the whole cycle take.
        ("even", &[true]),
        ("odd", &[true]),
        ("even_kept", &[false]),
        ("odd_kept", &[false]),
        // A generic function has one form, which borrows as any other does.
        ("first", &[true]),
        // A parameter that is never used is borrowed.
        ("size", &[true, true]),
        ("itself", &[false]),
        // `list_map` only reads its list, so it borrows it, and so do these.
        ("weigh_each", &[true]),
        ("keep_each", &[true]),
        ("main", &[]),
        ("in_record", &[false]),
        ("part", &[true]),
    ];
    for (name, want) in expected {
        assert_eq!(borrowed(&ws, name), want, "t.{name}:\n{}", form(&ws, name));
    }
    // The function values written in `weigh_each` and `keep_each`: one reads its
    // parameter, the other stores it.
    let lambdas = |name: &str| -> Vec<Vec<bool>> {
        let f = ws.typed(ws.lookup("t", name).unwrap()).unwrap();
        f.lambdas.iter().map(of_form).collect()
    };
    assert_eq!(lambdas("weigh_each"), [vec![true]]);
    assert_eq!(lambdas("keep_each"), [vec![false]]);
    // A borrowed parameter prints with `&` before its kind, and so does an argument a
    // call passes borrowed. `check` changes no count: no `dup`, no `drop`, and its parts
    // are borrowed.
    let check = form(&ws, "check");
    assert!(
        check.starts_with("func t.check(v0: &Value) -> I64"),
        "{check}"
    );
    assert_eq!(check.matches("borrow payload v0").count(), 2, "{check}");
    assert_eq!(check.matches("call t.check(&v").count(), 2, "{check}");
    assert!(!check.contains("dup") && !check.contains("drop"), "{check}");
    let o = agree_in_every_mode(&ws, None, "uses");
    assert_eq!(o.output, "19\n7\nxabd!\n8\n7\n5\n4\nsame\n");
}

/// Functions that borrow, reached in every way a function can be: called directly, as a
/// function value, by the prelude's list functions, from a function value written in the
/// program, and with a capture that is borrowed.
const BOUNDARIES: &str = r#"module t

type P = record {
  n: I64
  t: Text
}

function weight(p: P) -> I64
example weight(P { n: 1, t: "ab" }) == 3
example weight(P { n: 1, t: "" }) == 1
{
  return p.n + text_length(p.t)
}

function less(a: P, b: P) -> Bool {
  return a.n < b.n || (a.n == b.n && a.t < b.t)
}

function odd(p: P) -> Bool {
  return p.n % 2 == 1
}

function add(total: I64, p: P) -> I64 {
  return total + weight(p)
}

function apply(f: fn(P) -> I64, p: P) -> I64 {
  return f(p)
}

function named(ps: List<P>) -> Text {
  var out = ""
  for p in ps {
    out = out + p.t
  }
  return out
}

law weight_is_at_least_n(n: I64, t: Text)
requires n > -1000
requires n < 1000
{
  return weight(P { n: n, t: t }) >= n
}

law named_has_every_name(ps: List<P>)
{
  return text_length(named(ps)) >= 0
}

function main() -> Unit
effects { io }
{
  const ps = [P { n: 3, t: "c" }, P { n: 1, t: "aa" }, P { n: 2, t: "b" }, P { n: 1, t: "a" }]
  print(text_of_int(weight(ps[0])) + " " + text_of_int(apply(weight, ps[1])))
  const w = weight
  print(text_of_int(w(ps[2])))
  print(text_of_int(list_fold<P, I64>(ps, 0, add)))
  print(named(list_sort_by<P>(ps, less)))
  print(named(list_filter<P>(ps, odd)))
  print(text_of_int(list_fold<I64, I64>(list_map<P, I64>(ps, weight), 0, fn(a: I64, b: I64) -> I64 { return a + b })))
  if list_any<P>(ps, odd) && !list_all<P>(ps, odd) {
    print("some")
  }
  match list_find<P>(ps, fn(p: P) -> Bool { return p.n == 2 }) {
    Some(p) => print(p.t)
    None => print("none")
  }
  match list_min_by<P>(ps, less) {
    Some(p) => print(p.t)
    None => print("none")
  }
  match list_max_by<P>(ps, less) {
    Some(p) => print(p.t)
    None => print("none")
  }
  const base = P { n: 5, t: "base" }
  const near = fn(p: P) -> I64 { return p.n - base.n + text_length(base.t) + weight(p) }
  print(text_of_int(list_fold<I64, I64>(list_map<P, I64>(ps, near), 0, fn(a: I64, b: I64) -> I64 { return a + b })))
  print(text_of_int(apply(near, base)))
}
"#;

const BOUNDARIES_OUTPUT: &str = "4 3\n3\n12\naaabc\ncaaa\n12\nsome\nb\na\nc\n15\n13\n";

#[test]
fn borrowing_functions_reached_in_every_way_agree_in_every_mode() {
    let ws = workspace(&[("t.rift", BOUNDARIES)]);
    for name in ["weight", "less", "odd", "named"] {
        assert!(
            borrowed(&ws, name).iter().all(|&b| b),
            "t.{name}:\n{}",
            form(&ws, name)
        );
    }
    assert_eq!(borrowed(&ws, "add"), [true]);
    assert_eq!(borrowed(&ws, "apply"), [false, false]);
    // `near` borrows its parameter and its capture `base`.
    let main = ws.typed(ws.lookup("t", "main").unwrap()).unwrap();
    let near = main
        .lambdas
        .iter()
        .find(|l| {
            l.params.len() == 2
                && l.params
                    .iter()
                    .all(|&p| l.kind(p) == rift::tir::Kind::Value)
        })
        .expect("`near` takes its parameter and its capture");
    assert_eq!(of_form(near), [true, true], "{near}");
    let o = agree_in_every_mode(&ws, None, "boundaries");
    assert_eq!(o.output, BOUNDARIES_OUTPUT);
}

/// Values that are only passed on: fields, case values, and elements that go to a call by
/// the address they have in their holder, elements of a list of numbers, which have none,
/// parameters passed on in another order and in memory, and the last arms of `match`es,
/// which have no tests.
const PASSED_ON: &str = r#"module t

type Q = record { n: I64, t: Text }

type P = record { a: Q, b: Q, ps: List<Q> }

type Shape = union {
  Empty
  One(Q)
  Two(Q, Q)
  Many(List<Shape>)
  Inside(Option<Shape>)
}

function read(q: Q) -> I64 { return q.n * 10 + text_length(q.t) }

function minus(a: Q, b: Q) -> I64 { return read(a) - read(b) }

function swapped(a: Q, b: Q, k: I64) -> I64 {
  if k == 0 { return minus(a, b) }
  return swapped(b, a, k - 1)
}

function parts(p: P) -> I64 { return minus(p.a, p.b) + minus(p.b, p.a) * 3 + minus(p.a, p.a) }

function elements(p: P, i: I64) -> I64 { return minus(p.ps[i], p.ps[0]) }

function second<T>(unread: T, n: I64) -> I64 { return n }

function counted<T>(xs: List<T>, i: I64) -> I64 { return second<T>(xs[i], i + 1) }

function ends(a: Q, b: Q, c: Q, d: Q, e: Q, f: Q, g: Q, h: Q, i: Q, j: Q, x: F64) -> I64 {
  return minus(a, j) + minus(i, b) * 2 + minus(j, c) * 3 + int_of_f64(x)
}

function many(a: Q, b: Q, c: Q, d: Q, e: Q, f: Q, g: Q, h: Q, i: Q, j: Q, k: I64) -> I64 {
  if k == 0 { return ends(a, b, c, d, e, f, g, h, i, j, 1.0) }
  return many(j, a, b, c, d, e, f, g, h, i, k - 1)
}

function size(s: Shape) -> I64 {
  return match s {
    Shape.Empty => 0
    Shape.One(q) => read(q)
    Shape.Two(a, b) => minus(a, b) * 7
    Shape.Many(list) => total(list, 0)
    Shape.Inside(Some(inner)) => 1 + size(inner)
    Shape.Inside(None) => 2
  }
}

function total(list: List<Shape>, from: I64) -> I64 {
  if from == list_length<Shape>(list) { return 0 }
  return size(list[from]) + total(list, from + 1)
}

function kind(s: Shape) -> Text {
  match s {
    Shape.Many(_) => return "list"
    Shape.Inside(None) => return "nothing"
    Shape.Empty | Shape.One(_) | Shape.Two(_, _) | Shape.Inside(Some(_)) => return "other"
  }
}

function truth(a: Option<Bool>) -> I64 {
  match a {
    None => return 0
    Some(false) => return 1
    Some(true) => return 2
  }
}

function weights(m: Map<Text, Q>) -> I64 {
  var t = 0
  for name in map_keys<Text, Q>(m) {
    match map_get<Text, Q>(m, name) {
      None => { t = t - 1 }
      Some(value) => { t = t * 3 + minus(value, value) + read(value) + text_length(name) }
    }
  }
  return t
}

function main() -> Unit effects { io } {
  const q = Q { n: 2, t: "q" }
  const r = Q { n: 5, t: "rrr" }
  const s = Q { n: 9, t: "" }
  const p = P { a: q, b: r, ps: [q, r, s] }
  print(text_of_int(parts(p)) + " " + text_of_int(swapped(q, r, 0)) + " " + text_of_int(swapped(q, r, 3)))
  print(text_of_int(elements(p, 1)) + " " + text_of_int(elements(p, 2)))
  print(text_of_int(counted<I64>([4, 5, 4], 1)) + " " + text_of_int(counted<Q>([q, r, q], 2)))
  print(text_of_int(many(q, r, s, q, r, s, q, r, s, s, 4)))
  const shapes = [Shape.Two(q, r), Shape.Empty, Shape.Inside(Some(Shape.One(r))), Shape.Inside(None)]
  const all = Shape.Many(list_push<Shape>(shapes, Shape.Many(shapes)))
  print(text_of_int(size(all)) + " " + kind(all))
  for x in shapes { print(kind(x)) }
  print(text_of_int(truth(None) + truth(Some(true)) * 10 + truth(Some(false)) * 100))
  print(text_of_int(weights(map_set<Text, Q>(map_set<Text, Q>(map_empty<Text, Q>(), "a", q), "b", r))))
  const c = channel<Q>(2)
  send<Q>(c, r)
  close<Q>(c)
  for _ in list_range(0, 2) {
    match receive<Q>(c) {
      Some(got) => print(text_of_int(minus(got, q)))
      None => print("closed")
    }
  }
}
"#;

#[test]
fn values_that_are_only_passed_on_agree_in_every_mode_at_every_step_limit_and_leak_nothing() {
    let ws = workspace(&[("t.rift", PASSED_ON)]);
    for name in ["swapped", "elements", "many", "size", "total"] {
        assert!(borrowed(&ws, name)[0], "t.{name}:\n{}", form(&ws, name));
    }
    let o = agree_in_every_mode(&ws, None, "passed on");
    assert_eq!(
        o.output,
        "64 -32 32\n32 69\n2 3\n-68\n-336 list\nother\nother\nother\nnothing\n120\n120\n32\nclosed\n"
    );
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        no_leak(&ws, main, &[], mode, None, "passed on");
    }
    let mut stopped = 0;
    for limit in 1..=600 {
        let what = format!("limit {limit}");
        let o = agree_in_every_mode(&ws, Some(limit), &what);
        if o.result.is_ok() {
            break;
        }
        stopped += 1;
        no_leak(&ws, main, &[], Native::Typed, Some(limit), &what);
    }
    assert!(stopped > 100 && stopped < 600, "{stopped}");
    // An index outside the list stops where the element's address would be taken.
    let outside = PASSED_ON.replace("elements(p, 2)", "elements(p, 3)");
    let ws = workspace(&[("t.rift", &outside)]);
    let o = agree_in_every_mode(&ws, None, "an element outside its list");
    assert!(o.result.is_err());
}

#[test]
fn every_step_limit_from_1_to_300_agrees_on_borrowing_functions_and_leaks_nothing() {
    let ws = workspace(&[("t.rift", BOUNDARIES)]);
    let main = vm::find_entry(&ws, None).unwrap();
    let mut stopped = 0;
    for limit in 1..=300 {
        let what = format!("limit {limit}");
        let o = agree_in_every_mode(&ws, Some(limit), &what);
        stopped += o.result.is_err() as u32;
        for mode in MODES {
            no_leak(&ws, main, &[], mode, Some(limit), &what);
        }
    }
    assert!(stopped > 100, "{stopped}");
    for mode in MODES {
        no_leak(&ws, main, &[], mode, None, "boundaries");
    }
}

/// A record `P { n, t }`.
fn p(n: i64, t: &str) -> Value {
    Value::Record(Fields::from(vec![Value::Int(n), Value::text(t)]))
}

#[test]
fn a_borrowing_function_as_the_entry_of_a_run_agrees_and_leaves_its_arguments_as_they_were() {
    let ws = workspace(&[("t.rift", BOUNDARIES)]);
    let weight = ws.lookup("t", "weight").unwrap();
    let less = ws.lookup("t", "less").unwrap();
    let named = ws.lookup("t", "named").unwrap();
    let (a, b) = (p(4, "abc"), p(4, "abd"));
    let list = Value::List(Items::from(vec![a.clone(), b.clone()]));
    let counts = || [a.count(), b.count(), list.count()];
    let start = counts();
    for limit in [None, Some(1), Some(2), Some(5)] {
        let o = agree_entry_in_every_mode(&ws, weight, std::slice::from_ref(&a), limit, "weight");
        if limit.is_none() {
            assert_eq!(o.result, Ok("Int(7)".into()));
        }
        let o = agree_entry_in_every_mode(&ws, less, &[a.clone(), b.clone()], limit, "less");
        if limit.is_none() {
            assert_eq!(o.result, Ok("Bool(true)".into()));
        }
        agree_entry_in_every_mode(&ws, named, std::slice::from_ref(&list), limit, "named");
        for mode in MODES {
            no_leak(&ws, weight, std::slice::from_ref(&a), mode, limit, "weight");
            no_leak(&ws, less, &[a.clone(), b.clone()], mode, limit, "less");
            no_leak(
                &ws,
                named,
                std::slice::from_ref(&list),
                mode,
                limit,
                "named",
            );
        }
    }
    assert_eq!(counts(), start);
}

/// What a check of `files` in mode `native` found: every diagnostic, and the counts of
/// examples and laws run and failed.
fn checked(files: &[(&str, &str)], native: Native) -> String {
    let files: Vec<(String, String)> = (files.iter())
        .map(|(n, t)| (n.to_string(), t.to_string()))
        .collect();
    let mut ws = Workspace::build(files, 1).0;
    assert!(ws.errors().is_empty(), "{:#?}", ws.errors());
    ws.examples_native = Some(native);
    ws.run_examples();
    let mut out = common::normalized_with_repairs(&ws).join("\n");
    out.push_str(&format!(
        "\nexamples {:?} laws {:?}",
        ws.example_counts(),
        ws.law_counts()
    ));
    out
}

#[test]
fn examples_and_laws_that_call_borrowing_functions_agree_in_every_mode_and_leak_nothing() {
    let files = [("t.rift", BOUNDARIES)];
    let off = checked(&files, Native::Off);
    assert!(off.contains("examples (2, 0) laws (2, 0)"), "{off}");
    for native in [Native::Tir, Native::Typed] {
        assert_eq!(checked(&files, native), off, "{native:?}");
    }
    for native in MODES {
        checked(&files, native);
        let before = live();
        checked(&files, native);
        checked(&files, native);
        assert_eq!(live(), before, "{native:?} leaks");
    }
}

/// One value passed twice to one call, at each pair of a borrowed and a taken position.
const TWICE: &str = r#"module t

type P = record {
  n: I64
  t: Text
}

function both(a: P, b: P) -> I64 {
  return a.n + b.n
}

function first_read(a: P, b: P) -> I64 {
  return a.n + list_length<P>([b, b])
}

function second_read(a: P, b: P) -> I64 {
  return list_length<P>([a]) + b.n
}

function neither(a: P, b: P) -> I64 {
  return list_length<P>([a, b])
}

function updates_one(a: P, b: P) -> I64 {
  const c = P { ..b, n: a.n + 10 }
  return c.n + a.n + b.n
}

function all(x: P) -> I64 {
  return both(x, x) * 10000 + first_read(x, x) * 1000 + second_read(x, x) * 100 + neither(x, x) * 10 + updates_one(x, x)
}

function main() -> Unit
effects { io }
{
  const ps = [P { n: 1, t: "a" }, P { n: 2, t: "b" }]
  print(text_of_int(all(ps[0])))
  const own = P { n: 3, t: "c" }
  print(text_of_int(both(own, own) + first_read(own, own) + second_read(own, own) + updates_one(own, own)))
  print(text_of_int(neither(ps[1], ps[1]) + updates_one(ps[1], ps[1])))
}
"#;

#[test]
fn one_value_passed_twice_to_one_call_agrees_in_every_combination_of_borrowed_and_taken() {
    let ws = workspace(&[("t.rift", TWICE)]);
    assert_eq!(borrowed(&ws, "both"), [true, true]);
    assert_eq!(borrowed(&ws, "first_read"), [true, false]);
    assert_eq!(borrowed(&ws, "second_read"), [false, true]);
    assert_eq!(borrowed(&ws, "neither"), [false, false]);
    assert_eq!(borrowed(&ws, "updates_one"), [true, false]);
    // A call that borrows one position and takes the other passes a copy at the one it
    // takes.
    let all = form(&ws, "all");
    for (callee, args) in [
        ("both", "(&v0, &v0)"),
        ("first_read", "(&v0, v"),
        ("neither", "(v"),
    ] {
        assert!(
            all.contains(&format!("call t.{callee}{args}")),
            "{callee}:\n{all}"
        );
    }
    let o = agree_in_every_mode(&ws, None, "twice");
    assert_eq!(o.output, "23233\n34\n18\n");
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for limit in [None, Some(3), Some(8), Some(14), Some(20)] {
            no_leak(&ws, main, &[], mode, limit, "twice");
        }
    }
    for limit in 1..=60 {
        agree_in_every_mode(&ws, Some(limit), &format!("limit {limit}"));
    }
}

/// A borrowing function that stops with an error, and one that nests past the limit.
const STOPS: &str = r#"module t

type P = record {
  n: I64
  t: Text
}

function divide(p: P, k: I64) -> I64 {
  if k == 0 {
    return 100 / (p.n - p.n)
  }
  return divide(p, k - 1) + text_length(p.t)
}

function deeper(p: P, k: I64) -> I64 {
  return deeper(p, k + 1) + p.n
}

function on_parts(ps: List<P>, k: I64) -> I64 {
  if k == 0 {
    return divide(ps[k], 3)
  }
  return on_parts(ps, k - 1) + ps[0].n
}

function main() -> Unit
effects { io }
{
  const ps = [P { n: 1, t: "a" }, P { n: 2, t: "bb" }]
  print(text_of_int(divide(ps[1], 1000) + on_parts(ps, 5)))
}
"#;

const DEPTH: &str = r#"module t

type P = record {
  n: I64
  t: Text
}

function deeper(p: P, k: I64) -> I64 {
  return deeper(p, k + 1) + p.n
}

function main() -> Unit
effects { io }
{
  const ps = [P { n: 1, t: "a" }]
  print(text_of_int(deeper(ps[0], 0)))
}
"#;

#[test]
fn an_error_or_the_depth_limit_inside_a_borrowing_callee_gives_the_same_trace_and_leaks_nothing() {
    for (src, message) in [(STOPS, "division by zero"), (DEPTH, "stack overflow")] {
        let ws = workspace(&[("t.rift", src)]);
        assert_eq!(borrowed(&ws, "deeper"), [true], "{}", form(&ws, "deeper"));
        let o = agree_in_every_mode(&ws, None, src);
        assert!(message_of(&o).contains(message), "{o:?}");
        let main = vm::find_entry(&ws, None).unwrap();
        for mode in MODES {
            no_leak(&ws, main, &[], mode, None, src);
            for limit in [1, 2, 7, 30, 500] {
                no_leak(&ws, main, &[], mode, Some(limit), src);
            }
        }
    }
    let ws = workspace(&[("t.rift", STOPS)]);
    assert_eq!(borrowed(&ws, "divide"), [true]);
    assert_eq!(borrowed(&ws, "on_parts"), [true]);
    for limit in 1..=300 {
        agree_in_every_mode(&ws, Some(limit), &format!("limit {limit}"));
    }
}

fn message_of(o: &Outcome) -> &str {
    &o.result.as_ref().expect_err("the run stops").message
}

/// A walk that passes a part of its borrowed parameter on at each of 50,000 nested calls,
/// so the typed interpreter's place of the argument reads more parts than it keeps
/// (`PATH`) many times over; and one that stops at the bottom.
const CHAIN: &str = r#"module t

type Chain = union {
  End
  Link(I64, Chain)
}

function build(n: I64) -> Chain {
  var c = Chain.End
  var i = 0
  while i < n {
    c = Chain.Link(i, c)
    i = i + 1
  }
  return c
}

function sum(c: Chain) -> I64 {
  match c {
    Chain.End => return 0
    Chain.Link(n, rest) => return n % 7 + sum(rest)
  }
}

function fails_at_end(c: Chain, d: I64) -> I64 {
  match c {
    Chain.End => return 1 / d
    Chain.Link(n, rest) => return n % 3 + fails_at_end(rest, d)
  }
}

function main() -> Unit
effects { io }
{
  const c = build(50000)
  print(text_of_int(sum(c)))
  print(text_of_int(fails_at_end(c, 0)))
}
"#;

#[test]
fn a_walk_that_passes_parts_on_through_fifty_thousand_calls_agrees_and_leaks_nothing() {
    let ws = workspace(&[("t.rift", CHAIN)]);
    assert_eq!(borrowed(&ws, "sum"), [true]);
    assert_eq!(borrowed(&ws, "fails_at_end"), [true]);
    let o = agree_in_every_mode(&ws, None, "chain");
    assert_eq!(o.output, "149997\n");
    assert!(message_of(&o).contains("division by zero"), "{o:?}");
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        no_leak(&ws, main, &[], mode, None, "chain");
        no_leak(&ws, main, &[], mode, Some(200_000), "chain");
    }
}

/// `calls` calls a borrowing function `n` times on its parameter and on a part of it.
const MANY: &str = r#"module t

type Q = record {
  n: I64
  t: Text
}

type P = record {
  n: I64
  q: Q
}

function weight(p: P) -> I64 {
  return p.n + p.q.n
}

function name_length(q: Q) -> I64 {
  if q.t == "x" {
    return 1
  }
  return 2
}

function calls(p: P, n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    total = total + weight(p) + name_length(p.q)
    i = i + 1
  }
  return total
}
"#;

fn many_args() -> (Value, Value) {
    let q = Value::Record(Fields::from(vec![Value::Int(2), Value::text("x")]));
    let p = Value::Record(Fields::from(vec![Value::Int(10), q.clone()]));
    (p, q)
}

#[test]
fn a_million_calls_of_a_borrowing_function_leave_the_counts_where_they_started() {
    let ws = workspace(&[("t.rift", MANY)]);
    assert_eq!(borrowed(&ws, "calls"), [true]);
    let calls = form(&ws, "calls");
    assert!(!calls.contains("dup") && !calls.contains("drop"), "{calls}");
    let entry = ws.lookup("t", "calls").unwrap();
    let (p, q) = many_args();
    let start = (p.count(), q.count());
    for mode in MODES {
        let n = if mode == Native::Off {
            10_000
        } else {
            1_000_000
        };
        let (o, _) = run_entry(&ws, entry, vec![p.clone(), Value::Int(n)], mode, None);
        assert_eq!(o.result, Ok(format!("Int({})", n * 13)), "{mode:?}");
        assert_eq!((p.count(), q.count()), start, "{mode:?}");
    }
}

#[test]
fn two_threads_that_call_a_borrowing_function_on_a_shared_value_agree_with_one_thread() {
    let ws = workspace(&[("t.rift", MANY)]);
    let entry = ws.lookup("t", "calls").unwrap();
    let (p, q) = many_args();
    let start = (p.count(), q.count());
    for mode in [Native::Tir, Native::Typed] {
        let args = || vec![p.clone(), Value::Int(200_000)];
        let alone = run_entry(&ws, entry, args(), mode, None).0;
        let together: Vec<Outcome> = std::thread::scope(|s| {
            let runs: Vec<_> = (0..2)
                .map(|_| {
                    let (ws, a) = (&ws, args());
                    s.spawn(move || run_entry(ws, entry, a, mode, None).0)
                })
                .collect();
            runs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for o in together {
            assert_eq!(o, alone, "{mode:?}");
        }
        assert_eq!((p.count(), q.count()), start, "{mode:?}");
    }
}

/// `reader` borrows its parameter until an edit makes it store it.
const EDITED: &str = r#"module t

type P = record {
  n: I64
  t: Text
}

function reader(p: P) -> I64 {
  return p.n
}

function caller(p: P, n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    total = total + reader(p)
    i = i + 1
  }
  return total
}

function main() -> Unit
effects { io }
{
  const ps = [P { n: 4, t: "a" }]
  print(text_of_int(caller(ps[0], 10) + reader(ps[0])))
}
"#;

#[test]
fn an_edit_that_makes_a_callee_store_its_parameter_rebuilds_its_callers() {
    let mut ws = workspace(&[("t.rift", EDITED)]);
    let caller = ws.lookup("t", "caller").unwrap();
    let main = vm::find_entry(&ws, None).unwrap();
    let (p, _) = (p(4, "a"), ());
    let start = p.count();
    let run_all = |ws: &Workspace, want: &str, result: &str| {
        let o = agree_in_every_mode(ws, None, "main");
        assert_eq!(o.output, want);
        let o =
            agree_entry_in_every_mode(ws, caller, &[p.clone(), Value::Int(1000)], None, "caller");
        assert_eq!(o.result, Ok(result.to_string()));
        for mode in MODES {
            no_leak(ws, main, &[], mode, None, "main");
            no_leak(
                ws,
                caller,
                &[p.clone(), Value::Int(1000)],
                mode,
                None,
                "caller",
            );
        }
    };
    run_all(&ws, "44\n", "Int(4000)");
    assert_eq!(borrowed(&ws, "reader"), [true]);
    assert_eq!(borrowed(&ws, "caller"), [true]);
    assert!(form(&ws, "caller").contains("call t.reader(&v0)"));
    // `reader` now stores its parameter in a list, so it takes it, and so does `caller`.
    let id = ws.lookup("t", "reader").unwrap();
    let text = ws
        .def_text(id)
        .replace("return p.n", "return list_length<P>([p]) + p.n");
    ws.replace_def(id, text);
    assert!(ws.errors().is_empty(), "{:#?}", ws.errors());
    run_all(&ws, "55\n", "Int(5000)");
    assert_eq!(borrowed(&ws, "reader"), [false]);
    assert_eq!(borrowed(&ws, "caller"), [false]);
    let after = form(&ws, "caller");
    assert!(!after.contains("&v"), "{after}");
    // And back.
    let text = ws
        .def_text(id)
        .replace("return list_length<P>([p]) + p.n", "return p.n");
    ws.replace_def(id, text);
    run_all(&ws, "44\n", "Int(4000)");
    assert_eq!(borrowed(&ws, "caller"), [true]);
    assert_eq!(p.count(), start);
}

/// A list is read by a function that borrows it, then changed by `list_set`: the caller
/// still holds the only reference, so the change is in place.
const IN_PLACE: &str = r#"module t

function total(xs: List<I64>) -> I64 {
  var t = 0
  for x in xs {
    t = t + x
  }
  return t
}

function bump(xs: List<I64>, n: I64) -> List<I64> {
  var out = xs
  var i = 0
  while i < n {
    out = list_set<I64>(out, 0, total(out) % 1000)
    i = i + 1
  }
  return out
}
"#;

#[test]
fn a_list_read_by_a_borrowing_function_and_then_set_changes_in_place() {
    let ws = workspace(&[("t.rift", IN_PLACE)]);
    assert_eq!(borrowed(&ws, "total"), [true]);
    assert_eq!(borrowed(&ws, "bump"), [false]);
    let bump = ws.lookup("t", "bump").unwrap();
    for mode in MODES {
        let xs = Value::List(Items::from(vec![
            Value::Int(1),
            Value::Int(2),
            Value::Int(3),
        ]));
        let at = xs.as_list().as_ptr();
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        let limits = Limits {
            max_steps: None,
            native: mode,
            tasks: 1,
        };
        let (r, _) = vm::run_with_stats(&ws, bump, vec![xs, Value::Int(100)], &mut host, limits);
        let r = r.expect("the run returns");
        assert_eq!(r.as_list().as_ptr(), at, "{mode:?} copied the list");
    }
}

/// A generator of programs whose helper functions read their arguments, return a part
/// of them, store them, or pass them to each other, called on lists, records, cases, and
/// parts of them, in loops and branches.
struct Gen {
    rng: Rng,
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

function read(p: P) -> I64 {
  return p.n % 1000 + p.q.n % 100 + text_length(p.q.t)
}

function read_q(q: Q) -> I64 {
  if q.t == "x" {
    return q.n + 1
  }
  return q.n
}

function part(p: P) -> Q {
  return p.q
}

function keep(p: P, ps: List<P>) -> List<P> {
  return list_push<P>(ps, p)
}

function pick(ps: List<P>, i: I64) -> P {
  return ps[i % list_length<P>(ps)]
}

function sum(ps: List<P>) -> I64 {
  var t = 0
  for p in ps {
    t = t + read(p)
  }
  return t
}

function weigh(s: S) -> I64 {
  return match s {
    S.A => 1
    S.B(n, q) => n % 100 + read_q(q)
  }
}

function pass(p: P, k: I64) -> I64 {
  if k <= 0 {
    return read(p)
  }
  return pass(p, k - 1) + read_q(p.q)
}

function both(a: P, b: P) -> I64 {
  return read(a) + read(b) % 7
}

function grow(q: Q, k: I64) -> Q {
  return Q { ..q, n: q.n + k }
}

"#;

impl Gen {
    fn fresh(&mut self, prefix: &str) -> String {
        self.counters += 1;
        format!("{prefix}{}", self.counters)
    }

    /// An expression of type `P`: a holder, a part of one, or a helper's result.
    fn record(&mut self) -> String {
        match self.rng.below(6) {
            0 => "r".into(),
            1 => "ps[0]".into(),
            2 => "pick(ps, i0)".into(),
            3 => "P { n: i0 % 50, q: r.q }".into(),
            4 => "ps[list_length<P>(ps) - 1]".into(),
            _ => "P { ..r, q: grow(r.q, 1) }".into(),
        }
    }

    fn statement(&mut self, indent: &str) -> String {
        let inner = format!("{indent}  ");
        match self.rng.below(14) {
            0 => format!("{indent}i0 = (i0 + read({})) % 100000\n", self.record()),
            1 => format!(
                "{indent}i0 = (i0 + read_q(part({}))) % 100000\n",
                self.record()
            ),
            2 => format!("{indent}ps = keep({}, ps)\n", self.record()),
            3 => format!("{indent}i0 = (i0 + sum(ps)) % 100000\n"),
            4 => format!("{indent}i0 = (i0 + weigh(s)) % 100000\n"),
            5 => format!("{indent}s = S.B(i0 % 9, part({}))\n", self.record()),
            6 => format!(
                "{indent}i0 = (i0 + pass({}, i0 % 4)) % 100000\n",
                self.record()
            ),
            7 => {
                let a = self.record();
                let b = if self.rng.chance(50) {
                    a.clone()
                } else {
                    self.record()
                };
                format!("{indent}i0 = (i0 + both({a}, {b})) % 100000\n")
            }
            8 => format!("{indent}r = pick(ps, i0 + 1)\n"),
            9 => format!("{indent}r = P {{ ..r, q: grow(part(r), i0 % 3) }}\n"),
            10 => {
                let e = self.fresh("e");
                format!(
                    "{indent}for {e} in ps {{\n{inner}i0 = (i0 + read({e}) + read_q({e}.q)) % 100000\n{indent}}}\n"
                )
            }
            11 => format!(
                "{indent}if i0 % 2 == 0 {{\n{inner}i0 = i0 + pass(r, 2)\n{indent}}} else {{\n{inner}ps = keep(r, ps)\n{indent}}}\n"
            ),
            12 => format!(
                "{indent}i0 = i0 + list_fold<P, I64>(ps, 0, fn(a: I64, p: P) -> I64 {{ return (a + read(p)) % 1000 }})\n"
            ),
            _ => {
                let n = self.fresh("n");
                let bound = self.rng.pick(&["2", "3", "5", "40", "1000000"]);
                let mut out = format!("{indent}var {n} = 0\n{indent}while {n} < {bound} {{\n");
                for _ in 0..1 + self.rng.below(3) {
                    let s = match self.rng.below(5) {
                        0 => format!(
                            "{inner}i0 = (i0 + read(ps[{n} % list_length<P>(ps)])) % 100000\n"
                        ),
                        1 => format!("{inner}i0 = (i0 + pass(pick(ps, {n}), 1)) % 100000\n"),
                        2 => format!("{inner}ps = keep(pick(ps, {n}), ps)\n"),
                        3 => format!("{inner}i0 = (i0 + both(r, pick(ps, {n}))) % 100000\n"),
                        _ => format!("{inner}i0 = (i0 + weigh(s) + read_q(r.q)) % 100000\n"),
                    };
                    out.push_str(&s);
                }
                out.push_str(&format!("{inner}{n} = {n} + 1\n{indent}}}\n"));
                out
            }
        }
    }
}

/// A generated program: the helpers, then `main` with the holders, statements, and a
/// print of what they hold.
fn generated(rng: Rng) -> (String, Rng) {
    let mut g = Gen { rng, counters: 0 };
    let mut body = String::new();
    for _ in 0..2 + g.rng.below(6) {
        body.push_str(&g.statement("  "));
    }
    let src = format!(
        "{GENERATED_PRELUDE}function main() -> Unit
effects {{ io }}
{{
  var ps: List<P> = [P {{ n: 1, q: Q {{ n: 2, t: \"x\" }} }}, P {{ n: 3, q: Q {{ n: 4, t: \"yz\" }} }}]
  var r = P {{ n: 5, q: Q {{ n: 6, t: \"x\" }} }}
  var s = S.B(7, Q {{ n: 8, t: \"s\" }})
  var i0 = 0
{body}  print(text_of_int(i0) + \" \" + text_of_int(sum(ps)) + \" \" + text_of_int(read(r)) + \" \" + text_of_int(weigh(s)))
}}
"
    );
    (src, g.rng)
}

#[test]
fn generated_programs_whose_helpers_borrow_return_parts_or_store_agree_in_tir_and_typed_mode() {
    let m = Modes {
        base: Native::Tir,
        new: Native::Typed,
    };
    let mut rng = Rng(SEED ^ 0x68);
    let (mut normal, mut by_limit) = (0, 0);
    for n in 0..2000 {
        let (src, next) = generated(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        if n == 0 {
            for name in [
                "read", "read_q", "part", "pick", "sum", "weigh", "pass", "both",
            ] {
                assert!(
                    borrowed(&ws, name).iter().all(|&b| b),
                    "t.{name}:\n{}",
                    form(&ws, name)
                );
            }
            assert_eq!(borrowed(&ws, "keep"), [false, false]);
            assert_eq!(borrowed(&ws, "grow"), [false]);
        }
        let (o, stats) = agree_typed(m, &ws, Some(5000), &format!("program {n}:\n{src}"));
        assert!(stats.entry_typed, "program {n}");
        match &o.result {
            Ok(_) => normal += 1,
            Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
            Err(f) => panic!("program {n} stops: {}\n{src}", f.message),
        }
    }
    println!("ended normally: {normal}, by the step limit: {by_limit}");
    assert!(normal >= 1000 && by_limit >= 100, "{normal} {by_limit}");
}

#[test]
fn generated_programs_whose_helpers_borrow_return_parts_or_store_agree_with_bytecode() {
    let mut rng = Rng(SEED ^ 0x68);
    for n in 0..2000 {
        let (src, next) = generated(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        agree_in_every_mode(&ws, Some(5000), &format!("program {n}:\n{src}"));
    }
}

#[test]
fn generated_programs_whose_helpers_borrow_leak_nothing() {
    let mut rng = Rng(SEED ^ 0x68);
    for n in 0..100 {
        let (src, next) = generated(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        let main = vm::find_entry(&ws, None).unwrap();
        for mode in MODES {
            for limit in [Some(40), Some(5000)] {
                no_leak(&ws, main, &[], mode, limit, &format!("program {n}:\n{src}"));
            }
        }
    }
}

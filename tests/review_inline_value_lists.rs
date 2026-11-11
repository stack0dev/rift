//! Machine code reads, takes, puts, sets, and pushes the elements of a list of texts,
//! records, cases, lists, maps, and function values inline (plan 061). These tests run
//! each program in the `off`, `tir`, and `typed` modes, which must print the same output,
//! end the same way with the same message and frames, and count the same steps; check
//! that a write in place is never seen through another holder of the list; check
//! reference counts after many reads and on two threads; count live allocations, so a
//! leak or a double free fails here; and compare 2,000 generated programs.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use common::modes::*;
use common::numbers::{Rng, SEED};
use common::owned::agree_typed;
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

/// An element type of the lists a program works on: its definitions, an expression of
/// `x` that shows it, three values of it, and an expression of `x` that makes another
/// value from it.
struct Elem {
    name: &'static str,
    defs: &'static str,
    show: &'static str,
    values: [&'static str; 3],
    change: &'static str,
}

const RECORD: &str = "type P = record {
  n: I64
  t: Text
}

";

fn elems() -> Vec<Elem> {
    vec![
        Elem {
            name: "Text",
            defs: "",
            show: "x",
            values: ["\"a\"", "\"bé\"", "\"\""],
            change: "x + \"!\"",
        },
        Elem {
            name: "P",
            defs: RECORD,
            show: "text_of_int(x.n) + x.t",
            values: [
                "P { n: 1, t: \"a\" }",
                "P { n: 0 - 2, t: \"\" }",
                "P { n: 3, t: \"cé\" }",
            ],
            change: "P { ..x, n: x.n + 1, t: x.t + \"!\" }",
        },
        Elem {
            name: "Shape",
            defs: "type Shape = union {
  Empty
  Circle(F64)
  Box(I64, Text)
}

function shape(s: Shape) -> Text {
  return match s {
    Shape.Empty => \"empty\"
    Shape.Circle(r) => \"circle \" + text_of_f64(r)
    Shape.Box(w, name) => \"box \" + text_of_int(w) + name
  }
}

",
            show: "shape(x)",
            values: ["Shape.Empty", "Shape.Circle(1.5)", "Shape.Box(2, \"b\")"],
            change: "Shape.Box(text_length(shape(x)), \"u\")",
        },
        Elem {
            name: "List<I64>",
            defs: "function ints(xs: List<I64>) -> Text {
  var s = \"[\"
  for x in xs {
    s = s + text_of_int(x) + \" \"
  }
  return s + \"]\"
}

",
            show: "ints(x)",
            values: ["[1, 2]", "[]", "[3]"],
            change: "list_push<I64>(x, list_length<I64>(x))",
        },
        Elem {
            name: "Map<Text, I64>",
            defs: "",
            show: "text_of_int(map_size<Text, I64>(x)) + \"/\" + text_of_int(map_get_or<Text, I64>(x, \"k\", 0 - 1))",
            values: [
                "map_empty<Text, I64>()",
                "map_set<Text, I64>(map_empty<Text, I64>(), \"k\", 5)",
                "map_set<Text, I64>(map_set<Text, I64>(map_empty<Text, I64>(), \"j\", 1), \"k\", 7)",
            ],
            change: "map_set<Text, I64>(x, \"k\", map_size<Text, I64>(x))",
        },
        Elem {
            name: "fn(I64) -> I64",
            defs: "",
            show: "text_of_int(x(3))",
            values: [
                "fn(v: I64) -> I64 { return v + 1 }",
                "fn(v: I64) -> I64 { return v * v }",
                "fn(v: I64) -> I64 { return 0 - v }",
            ],
            change: "fn(v: I64) -> I64 { return x(v) + 1 }",
        },
        Elem {
            name: "Wrapped",
            defs: "type P = record {
  n: I64
  t: Text
}

type Wrapped = nominal P

",
            show: "text_of_int(x.value.n) + x.value.t",
            values: [
                "Wrapped(P { n: 1, t: \"a\" })",
                "Wrapped(P { n: 0 - 2, t: \"\" })",
                "Wrapped(P { n: 3, t: \"cé\" })",
            ],
            change: "Wrapped(P { ..x.value, n: x.value.n * 2 })",
        },
    ]
}

/// The functions every program of `e` uses: `show`, `get` and `put` one call down, `all`
/// with a `for` loop, `grown`, which pushes from the empty list through several
/// capacities, and `bump`, which updates each element in turn. `main` follows.
fn defs_of(e: &Elem) -> String {
    let t = e.name;
    format!(
        "module t

{defs}function show(x: {t}) -> Text {{
  return {show}
}}

function get(xs: List<{t}>, i: I64) -> {t} {{
  return xs[i]
}}

function put(xs: List<{t}>, i: I64, x: {t}) -> List<{t}> {{
  return list_set<{t}>(xs, i, x)
}}

function all(xs: List<{t}>) -> Text {{
  var s = \"\"
  for x in xs {{
    s = s + show(x) + \",\"
  }}
  return s
}}

/// Pushes `n` elements one at a time from the empty list, taking them from `seed` in turn.
function grown(seed: List<{t}>, n: I64) -> List<{t}> {{
  var out: List<{t}> = []
  var i = 0
  while i < n {{
    out = list_push<{t}>(out, seed[i % list_length<{t}>(seed)])
    i = i + 1
  }}
  return out
}}

/// Changes every fourth element through `list_update`.
function bump(xs: List<{t}>) -> List<{t}> {{
  var out = xs
  var k = 0
  while k < list_length<{t}>(out) {{
    out = list_update<{t}>(out, k, fn(x: {t}) -> {t} {{ return {change} }})
    k = k + 4
  }}
  return out
}}

",
        defs = e.defs,
        show = e.show,
        change = e.change,
    )
}

/// A program on lists of `e` that reads, sets, pushes, updates, and loops over them and
/// prints what they hold.
fn program_of(e: &Elem) -> String {
    let t = e.name;
    let [a, b, c] = e.values;
    format!(
        "{defs}function main() -> Unit
effects {{ io }}
{{
  const seed: List<{t}> = [{a}, {b}, {c}]
  var xs = grown(seed, 37)
  var i = 0
  while i < list_length<{t}>(xs) {{
    xs = list_set<{t}>(xs, i, seed[(i * 7 + 1) % 3])
    i = i + 3
  }}
  xs = list_update<{t}>(xs, 5, fn(v: {t}) -> {t} {{ return seed[2] }})
  const before = xs
  xs = bump(xs)
  print(all(xs))
  print(text_of_int(list_length<{t}>(xs)))
  print(show(get(xs, 36)) + \" \" + show(xs[0]) + \" \" + show(xs[5]))
  const ys = put(xs, 1, seed[0])
  print(all(ys))
  print(all(xs))
  print(all(seed))
  print(all(before))
  var e: List<{t}> = []
  print(text_of_int(list_length<{t}>(e)))
  e = list_push<{t}>(e, {b})
  e = list_set<{t}>(e, 0, {c})
  e = list_update<{t}>(e, 0, fn(x: {t}) -> {t} {{ return {change} }})
  print(all(e))
}}
",
        defs = defs_of(e),
        change = e.change,
    )
}

#[test]
fn each_owned_element_type_reads_sets_pushes_updates_and_loops_the_same_in_every_mode() {
    for e in elems() {
        let src = program_of(&e);
        let ws = workspace(&[("t.rift", &src)]);
        let o = agree_in_every_mode(&ws, None, &src);
        assert_eq!(o.result, Ok("Unit".into()), "{}", e.name);
        let lines: Vec<&str> = o.output.lines().collect();
        assert_eq!(lines.len(), 9, "{}: {}", e.name, o.output);
        assert_eq!(lines[1], "37", "{}", e.name);
        assert_eq!(lines[7], "0", "{}", e.name);
        // `ys` is a copy: `xs` keeps its element 1. `before` saw none of the updates.
        assert_ne!(lines[3], lines[4], "{}", e.name);
        assert_ne!(lines[0], lines[6], "{}", e.name);
    }
}

#[test]
fn every_step_limit_from_1_to_300_agrees_on_each_owned_element_type() {
    for e in elems() {
        let src = program_of(&e);
        let ws = workspace(&[("t.rift", &src)]);
        let full = agree_in_every_mode(&ws, None, &src);
        assert!(full.steps > 300, "{}: {} steps", e.name, full.steps);
        for limit in 1..=300 {
            let o = agree_in_every_mode(&ws, Some(limit), &format!("{} at {limit}", e.name));
            assert!(o.result.is_err(), "{} stopped at {limit}", e.name);
        }
    }
}

/// Programs whose `main` reads, sets, or updates `seed`, a list of three, outside it,
/// directly and one call down.
fn outside(e: &Elem) -> Vec<String> {
    let t = e.name;
    let a = e.values[0];
    let mut calls = Vec::new();
    for i in ["0 - 1", "3", "9223372036854775807"] {
        calls.push(format!("print(show(seed[{i}]))"));
        calls.push(format!("print(show(get(seed, {i})))"));
        calls.push(format!("print(all(list_set<{t}>(seed, {i}, {a})))"));
        calls.push(format!("print(all(put(seed, {i}, {a})))"));
        calls.push(format!(
            "print(all(list_update<{t}>(seed, {i}, fn(v: {t}) -> {t} {{ return v }})))"
        ));
        // The list has one reference: the set and the update would be in place.
        calls.push(format!(
            "var own = grown(seed, 3)\n  own = list_set<{t}>(own, {i}, {a})\n  print(all(own))"
        ));
        calls.push(format!(
            "var own = grown(seed, 3)\n  own = list_update<{t}>(own, {i}, fn(v: {t}) -> {t} {{ return v }})\n  print(all(own))"
        ));
        calls.push(format!(
            "var own = grown(seed, 3)\n  for x in own {{\n    print(show(x))\n  }}\n  print(show(own[{i}]))"
        ));
    }
    calls
        .into_iter()
        .map(|call| {
            format!(
                "{}function main() -> Unit\neffects {{ io }}\n{{\n  const seed: List<{t}> = [{}, {}, {}]\n  print(\"before\")\n  {call}\n}}\n",
                defs_of(e),
                e.values[0],
                e.values[1],
                e.values[2],
            )
        })
        .collect()
}

#[test]
fn an_index_outside_a_list_of_owned_values_stops_with_the_same_message_and_frames() {
    for e in elems() {
        for src in outside(&e) {
            let ws = workspace(&[("t.rift", &src)]);
            let o = agree_in_every_mode(&ws, None, &src);
            assert!(o.output.starts_with("before\n"), "{src}");
            let failure = o.result.as_ref().expect_err("the run stops");
            assert!(
                failure.message.starts_with("index ")
                    && failure.message.ends_with(" is outside the list (length 3)"),
                "{}: {src}",
                failure.message
            );
            let one_call_down = src.contains("get(seed") || src.contains("put(seed");
            let frames: Vec<&str> = failure.frames.iter().map(|f| f.0.as_str()).collect();
            if one_call_down {
                assert_eq!(frames.len(), 2, "{src}");
            } else {
                assert_eq!(frames, ["t.main"], "{src}");
            }
        }
    }
}

/// Lists of texts and records held by two names, by a record field, by a function
/// value's capture, and passed to functions that write them. Each write after the list
/// gains another holder copies it.
const ALIASES: &str = r#"module t

type P = record {
  n: I64
  t: Text
}

type Holder = record {
  ps: List<P>
  ts: List<Text>
}

function texts(ts: List<Text>) -> Text {
  var s = ""
  for t in ts {
    s = s + t + ","
  }
  return s
}

function points(ps: List<P>) -> Text {
  var s = ""
  for p in ps {
    s = s + text_of_int(p.n) + p.t + ","
  }
  return s
}

/// Writes its own list: an update, a set, and a push.
function write(ps: List<P>) -> List<P> {
  var w = list_update<P>(ps, 0, fn(p: P) -> P { return P { ..p, n: p.n + 100 } })
  w = list_set<P>(w, 1, P { n: 0, t: "set" })
  w = list_push<P>(w, P { n: 9, t: "pushed" })
  return w
}

function main() -> Unit
effects { io }
{
  var a: List<P> = [P { n: 1, t: "a" }, P { n: 2, t: "b" }]
  a = list_push<P>(a, P { n: 3, t: "c" })
  const b = a
  a = list_update<P>(a, 0, fn(p: P) -> P { return P { ..p, t: p.t + "!" } })
  a = list_set<P>(a, 1, P { n: 20, t: "B" })
  a = list_push<P>(a, P { n: 4, t: "d" })
  print(points(a) + " " + points(b))
  var ts: List<Text> = ["x", "y"]
  const h = Holder { ps: a, ts: ts }
  a = list_update<P>(a, 1, fn(p: P) -> P { return P { ..p, n: p.n * 2 } })
  ts = list_update<Text>(ts, 0, fn(t: Text) -> Text { return t + t })
  ts = list_push<Text>(ts, "z")
  ts = list_set<Text>(ts, 1, "Y")
  print(points(a) + " " + points(h.ps) + " " + texts(ts) + " " + texts(h.ts))
  const snap = a
  const f = fn(i: I64) -> Text { return snap[i].t + text_of_int(list_length<P>(snap)) }
  a = list_update<P>(a, 2, fn(p: P) -> P { return P { ..p, t: "C" } })
  a = list_push<P>(a, P { n: 5, t: "e" })
  print(points(a) + " " + f(2) + " " + f(0))
  const w = write(a)
  print(points(a) + " " + points(w))
  var c = a
  var i = 0
  while i < 3 {
    const k = i
    c = list_update<P>(c, i, fn(p: P) -> P { return P { ..p, n: 0 - k } })
    i = i + 1
  }
  print(points(a) + " " + points(c))
  var nested: List<List<Text>> = [ts, ts]
  nested = list_update<List<Text>>(nested, 0, fn(l: List<Text>) -> List<Text> { return list_push<Text>(l, "n") })
  ts = list_set<Text>(ts, 0, "0")
  print(texts(ts) + " " + texts(nested[0]) + " " + texts(nested[1]))
  const read = a[0]
  a = list_update<P>(a, 0, fn(p: P) -> P { return P { ..p, n: 77 } })
  print(text_of_int(read.n) + read.t + " " + points(a))
}
"#;

const ALIASES_OUTPUT: &str = "1a!,20B,3c,4d, 1a,2b,3c,
1a!,40B,3c,4d, 1a!,20B,3c,4d, xx,Y,z, x,y,
1a!,40B,3C,4d,5e, c4 a!4
1a!,40B,3C,4d,5e, 101a!,0set,3C,4d,5e,9pushed,
1a!,40B,3C,4d,5e, 0a!,-1B,-2C,4d,5e,
0,Y,z, xx,Y,z,n, xx,Y,z,
1a! 77a!,40B,3C,4d,5e,
";

#[test]
fn a_write_to_a_list_of_owned_values_with_another_holder_is_not_seen_through_the_holder() {
    let ws = workspace(&[("t.rift", ALIASES)]);
    let o = agree_in_every_mode(&ws, None, "aliases");
    assert_eq!(o.result, Ok("Unit".into()));
    assert_eq!(o.output, ALIASES_OUTPUT);
}

/// The paths that go to the runtime: a push to the empty list, pushes past the
/// capacity, writes to a shared list, reads of a map element and a function value
/// element, and a generic function that reads, sets, pushes, and updates a list of
/// numbers through the instructions of owned values.
const SLOW: &str = r#"module t

function texts(ts: List<Text>) -> Text {
  var s = ""
  for t in ts {
    s = s + t + ","
  }
  return s
}

function shuffle<T>(xs: List<T>, x: T) -> List<T> {
  var out = list_push<T>(xs, x)
  out = list_set<T>(out, 0, out[list_length<T>(out) - 1])
  out = list_update<T>(out, 1, fn(v: T) -> T { return x })
  for v in xs {
    out = list_push<T>(out, v)
  }
  return out
}

function ints(xs: List<I64>) -> Text {
  var s = ""
  for x in xs {
    s = s + text_of_int(x) + ","
  }
  return s
}

function main() -> Unit
effects { io }
{
  var e: List<Text> = []
  const before = e
  e = list_push<Text>(e, "first")
  print(texts(e) + " " + texts(before))
  var full: List<Text> = ["1", "2", "3", "4"]
  var k = 0
  while k < 9 {
    full = list_push<Text>(full, text_of_int(k))
    k = k + 1
  }
  print(texts(full))
  var shared = full
  k = 0
  while k < 4 {
    shared = list_set<Text>(shared, k, "s")
    shared = list_push<Text>(shared, "p")
    k = k + 1
  }
  print(texts(shared) + " " + texts(full))
  const maps = [map_set<Text, I64>(map_empty<Text, I64>(), "a", 1), map_empty<Text, I64>()]
  const funs = [fn(x: I64) -> I64 { return x + 1 }, fn(x: I64) -> I64 { return x * 10 }]
  var total = 0
  var i = 0
  while i < 20 {
    const m = maps[i % 2]
    const f = funs[i % 2]
    total = total + map_size<Text, I64>(m) + f(i)
    i = i + 1
  }
  for f in funs {
    total = total + f(1)
  }
  print(text_of_int(total))
  print(ints(shuffle<I64>([1, 2, 3], 9)) + " " + texts(shuffle<Text>(["a", "b"], "z")))
  var mixed = shuffle<Bool>([true], false)
  print(text_of_int(list_length<Bool>(mixed)))
}
"#;

const SLOW_OUTPUT: &str = "first, \n\
1,2,3,4,0,1,2,3,4,5,6,7,8,\n\
s,s,s,s,0,1,2,3,4,5,6,7,8,p,p,p,p, 1,2,3,4,0,1,2,3,4,5,6,7,8,\n\
1122\n\
9,9,3,9,1,2,3, z,z,z,a,b,\n\
3\n";

#[test]
fn the_empty_full_shared_and_flat_lists_and_map_elements_take_the_runtime_path_and_agree() {
    let ws = workspace(&[("t.rift", SLOW)]);
    let o = agree_in_every_mode(&ws, None, "slow paths");
    assert_eq!(o.result, Ok("Unit".into()));
    assert_eq!(o.output, SLOW_OUTPUT);
}

#[test]
fn working_on_lists_of_owned_values_leaks_nothing_at_any_step_limit() {
    let mut programs: Vec<(String, Workspace)> = elems()
        .iter()
        .map(|e| (e.name.to_string(), workspace(&[("t.rift", &program_of(e))])))
        .collect();
    programs.push(("aliases".into(), workspace(&[("t.rift", ALIASES)])));
    programs.push(("slow paths".into(), workspace(&[("t.rift", SLOW)])));
    for (what, ws) in &programs {
        for mode in MODES {
            no_leak(ws, mode, None, what);
            for limit in 1..=300 {
                no_leak(ws, mode, Some(limit), what);
            }
        }
    }
    for e in elems() {
        for src in outside(&e).iter().step_by(5) {
            let ws = workspace(&[("t.rift", src)]);
            for mode in MODES {
                no_leak(&ws, mode, None, src);
            }
        }
    }
}

/// `reads` reads the elements of its lists `n` times, by index and in a `for` loop, and
/// drops each copy; `updates` takes each element of its list of records out and puts it
/// back changed `n` times.
const READS: &str = r#"module t

type P = record {
  n: I64
  t: Text
}

type Shape = union {
  Empty
  Box(I64, Text)
}

function reads(ps: List<P>, ts: List<Text>, ss: List<Shape>, ms: List<Map<Text, I64>>, n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    const p = ps[i % 2]
    const t = ts[1]
    const m = ms[0]
    total = total + p.n + text_length(t) + map_size<Text, I64>(m)
    match ss[i % 2] {
      Shape.Box(w, name) => {
        total = total + w + text_length(name)
      }
      Shape.Empty => {
        total = total + 1
      }
    }
    if i % 100 == 0 {
      for q in ps {
        total = total + text_length(q.t)
      }
    }
    i = i + 1
  }
  return total
}

function updates(ps: List<P>, n: I64) -> I64 {
  var out = ps
  var i = 0
  while i < n {
    out = list_update<P>(out, i % 2, fn(p: P) -> P { return P { ..p, n: p.n + 1 } })
    i = i + 1
  }
  return out[0].n + out[1].n
}
"#;

/// The lists `reads` takes, and the values they hold.
fn reads_lists() -> (Vec<Value>, Vec<Value>) {
    let text = Value::text("hello");
    let p0 = Value::Record(Fields::from(vec![Value::Int(3), text.clone()]));
    let p1 = Value::Record(Fields::from(vec![Value::Int(4), Value::text("in")]));
    let shape = Value::Variant(1, Some(Fields::from(vec![Value::Int(5), text.clone()])));
    let map = Value::Map(Map::default());
    let lists = vec![
        Value::List(Items::from(vec![p0.clone(), p1.clone()])),
        Value::List(Items::from(vec![Value::text("x"), text.clone()])),
        Value::List(Items::from(vec![shape.clone(), Value::Variant(0, None)])),
        Value::List(Items::from(vec![map.clone()])),
    ];
    (lists, vec![text, p0, p1, shape, map])
}

/// The counts of `values`.
fn counts(values: &[Value]) -> Vec<Option<usize>> {
    values.iter().map(|v| v.count()).collect()
}

/// What `reads` returns after `n` passes.
fn reads_result(n: i64) -> i64 {
    let per_pair = (3 + 5 + 10) + (4 + 5 + 1);
    let fors = (n + 99) / 100 * 7;
    n / 2 * per_pair + fors
}

#[test]
fn a_million_reads_of_owned_elements_leave_the_counts_where_they_started() {
    let ws = workspace(&[("t.rift", READS)]);
    let reads = ws.lookup("t", "reads").unwrap();
    let (lists, held) = reads_lists();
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
        assert_eq!(
            o.result,
            Ok(format!("Int({})", reads_result(n))),
            "{mode:?}"
        );
    }
}

#[test]
fn a_million_updates_of_a_list_of_records_change_it_and_leave_the_callers_list_alone() {
    let ws = workspace(&[("t.rift", READS)]);
    let updates = ws.lookup("t", "updates").unwrap();
    let (lists, held) = reads_lists();
    let start = counts(&held);
    for mode in MODES {
        let n = if mode == Native::Off {
            10_000
        } else {
            1_000_000
        };
        let args = vec![lists[0].clone(), Value::Int(n)];
        let (o, _) = run_entry(&ws, updates, args, mode, None);
        assert_eq!(o.result, Ok(format!("Int({})", 3 + 4 + n)), "{mode:?}");
        assert_eq!(counts(&held), start, "{mode:?}");
    }
    let (o, _) = run_entry(
        &ws,
        updates,
        vec![lists[0].clone(), Value::Int(3)],
        Native::Typed,
        None,
    );
    assert_eq!(o.result, Ok("Int(10)".into()));
    assert_eq!(lists[0].as_list().get(0), Some(held[1].clone()));
}

#[test]
fn two_threads_that_read_a_shared_list_of_owned_values_agree_with_one_thread() {
    let ws = workspace(&[("t.rift", READS)]);
    let reads = ws.lookup("t", "reads").unwrap();
    let updates = ws.lookup("t", "updates").unwrap();
    let (lists, held) = reads_lists();
    let start = counts(&held);
    for mode in [Native::Tir, Native::Typed] {
        let with_n = |n: i64| {
            let mut args = lists.clone();
            args.push(Value::Int(n));
            args
        };
        let alone = run_entry(&ws, reads, with_n(200_000), mode, None).0;
        let alone_updates = run_entry(
            &ws,
            updates,
            vec![lists[0].clone(), Value::Int(100_000)],
            mode,
            None,
        )
        .0;
        let together: Vec<(Outcome, Outcome)> = std::thread::scope(|s| {
            let runs: Vec<_> = (0..2)
                .map(|_| {
                    let (args, list) = (with_n(200_000), lists[0].clone());
                    let ws = &ws;
                    s.spawn(move || {
                        let r = run_entry(ws, reads, args, mode, None).0;
                        let u = run_entry(ws, updates, vec![list, Value::Int(100_000)], mode, None);
                        (r, u.0)
                    })
                })
                .collect();
            runs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for (r, u) in together {
            assert_eq!(r, alone, "{mode:?}");
            assert_eq!(u, alone_updates, "{mode:?}");
        }
        assert_eq!(counts(&held), start, "{mode:?}");
    }
}

/// A generator of programs on lists of records, texts, cases, and lists of numbers:
/// reads by index and in `for` loops, `list_update`, `list_set`, `list_push`, second
/// names, and functions that write the lists they are given.
struct Gen {
    rng: Rng,
    depth: u32,
    counters: u32,
}

const GENERATED_PRELUDE: &str = r#"module t

type P = record {
  n: I64
  t: Text
}

type S = union {
  A
  B(I64, Text)
}

function weight(s: S) -> I64 {
  return match s {
    S.A => 1
    S.B(n, t) => n + text_length(t)
  }
}

function sum(ps: List<P>) -> I64 {
  var t = 0
  for p in ps {
    t = t + p.n % 1000 + text_length(p.t)
  }
  return t
}

function grow(ps: List<P>, n: I64) -> List<P> {
  var out = list_push<P>(ps, P { n: n, t: "g" })
  out = list_update<P>(out, 0, fn(p: P) -> P { return P { ..p, n: p.n + n } })
  return out
}

"#;

impl Gen {
    /// An index into `list`, a list of `t`: mostly inside it, sometimes past either end.
    fn index(&mut self, list: &str, t: &str) -> String {
        if self.rng.chance(4) {
            return self.rng.pick(&["(0 - 1)", "9223372036854775807"]).into();
        }
        match self.rng.below(4) {
            0 => "0".into(),
            1 => format!("(i0 % 7 + 7) % list_length<{t}>({list})"),
            2 => format!("list_length<{t}>({list}) - 1"),
            _ => format!("list_length<{t}>({list}) / 2"),
        }
    }

    fn int(&mut self) -> String {
        match self.rng.below(7) {
            0 => "i0 + 1".into(),
            1 => format!("ps[{}].n", self.index("ps", "P")),
            2 => format!("{}", self.rng.below(100)),
            3 => format!("text_length(ts[{}])", self.index("ts", "Text")),
            4 => format!("weight(ss[{}])", self.index("ss", "S")),
            5 => format!("list_length<I64>(ls[{}])", self.index("ls", "List<I64>")),
            _ if self.rng.chance(10) => "9223372036854775807".into(),
            _ => "i0 % 1000".into(),
        }
    }

    fn statement(&mut self, indent: &str) -> String {
        let inner = format!("{indent}  ");
        match self.rng.below(22) {
            0 => format!(
                "{indent}ps = list_push<P>(ps, P {{ n: {}, t: \"p\" }})\n",
                self.int()
            ),
            1 => format!(
                "{indent}ts = list_push<Text>(ts, ts[{}] + \"t\")\n",
                self.index("ts", "Text")
            ),
            2 => format!("{indent}ss = list_push<S>(ss, S.B(i0 % 9, \"s\"))\n"),
            3 => format!("{indent}ls = list_push<List<I64>>(ls, [i0])\n"),
            4 => format!(
                "{indent}ps = list_set<P>(ps, {}, P {{ n: {}, t: \"set\" }})\n",
                self.index("ps", "P"),
                self.int()
            ),
            5 => format!(
                "{indent}ts = list_set<Text>(ts, {}, \"u\")\n",
                self.index("ts", "Text")
            ),
            6 => format!(
                "{indent}ps = list_update<P>(ps, {}, fn(p: P) -> P {{ return P {{ ..p, n: p.n % 1000 + 3, t: p.t + \"u\" }} }})\n",
                self.index("ps", "P")
            ),
            7 => format!(
                "{indent}ts = list_update<Text>(ts, {}, fn(t: Text) -> Text {{ return text_slice(t + \"ab\", 0, 6) }})\n",
                self.index("ts", "Text")
            ),
            8 => format!(
                "{indent}ls = list_update<List<I64>>(ls, {}, fn(l: List<I64>) -> List<I64> {{ return list_push<I64>(l, list_length<I64>(l)) }})\n",
                self.index("ls", "List<I64>")
            ),
            9 => format!(
                "{indent}ss = list_update<S>(ss, {}, fn(s: S) -> S {{ return S.B(weight(s) % 50, \"w\") }})\n",
                self.index("ss", "S")
            ),
            10 => format!("{indent}i0 = {}\n", self.int()),
            11 => format!("{indent}i0 = i0 + {}\n", self.int()),
            12 => format!("{indent}saved = ps\n"),
            13 => format!("{indent}saved = list_push<P>(saved, P {{ n: i0, t: \"v\" }})\n"),
            14 => format!("{indent}ps = grow(ps, i0 % 100)\n"),
            15 => format!("{indent}i0 = sum(ps) % 1000\n"),
            16 => {
                let e = format!("e{}", self.counters);
                self.counters += 1;
                format!("{indent}for {e} in ps {{\n{inner}i0 = i0 + {e}.n % 5\n{indent}}}\n")
            }
            17 => {
                let e = format!("e{}", self.counters);
                self.counters += 1;
                format!(
                    "{indent}for {e} in ts {{\n{inner}if text_length({e}) > 3 {{\n{inner}  i0 = i0 + 1\n{inner}}}\n{indent}}}\n"
                )
            }
            18 => {
                let e = format!("e{}", self.counters);
                self.counters += 1;
                format!("{indent}for {e} in ss {{\n{inner}i0 = i0 + weight({e}) % 3\n{indent}}}\n")
            }
            19 => {
                // A read kept while the list changes in place.
                let r = format!("r{}", self.counters);
                self.counters += 1;
                let i = self.index("ps", "P");
                format!(
                    "{indent}const {r} = ps[{i}]\n{indent}ps = list_update<P>(ps, 0, fn(p: P) -> P {{ return P {{ ..p, n: 1 }} }})\n{indent}i0 = i0 + {r}.n % 7\n"
                )
            }
            _ if self.depth < 3 => self.while_loop(indent),
            _ => format!("{indent}i0 = i0 + list_length<P>(saved)\n"),
        }
    }

    fn while_loop(&mut self, indent: &str) -> String {
        let n = format!("n{}", self.counters);
        self.counters += 1;
        let bound = self.rng.pick(&["2", "3", "5", "8", "40", "1000000"]);
        let inner = format!("{indent}  ");
        self.depth += 1;
        let mut out = format!("{indent}var {n} = 0\n{indent}while {n} < {bound} {{\n");
        for _ in 0..2 + self.rng.below(6) {
            out.push_str(&self.statement(&inner));
        }
        out.push_str(&format!("{inner}{n} = {n} + 1\n{indent}}}\n"));
        self.depth -= 1;
        out
    }
}

/// A generated program: the helpers, then `main` with the lists, statements, and a
/// print of everything the lists hold.
fn generated(rng: Rng) -> (String, Rng) {
    let mut g = Gen {
        rng,
        depth: 0,
        counters: 0,
    };
    let mut body = String::new();
    for _ in 0..3 + g.rng.below(6) {
        body.push_str(&g.statement("  "));
    }
    let src = format!(
        "{GENERATED_PRELUDE}function main() -> Unit
effects {{ io }}
{{
  var ps: List<P> = [P {{ n: 1, t: \"a\" }}, P {{ n: 2, t: \"b\" }}]
  var ts: List<Text> = [\"x\", \"yz\"]
  var ss: List<S> = [S.A, S.B(3, \"c\")]
  var ls: List<List<I64>> = [[1], []]
  var saved = ps
  var i0 = 0
{body}  var all = text_of_int(i0) + \" \" + text_of_int(sum(ps)) + \" \" + text_of_int(sum(saved))
  for t in ts {{
    all = all + \" \" + t
  }}
  for s in ss {{
    all = all + \" \" + text_of_int(weight(s))
  }}
  for l in ls {{
    all = all + \" \" + text_of_int(list_length<I64>(l))
  }}
  print(all)
}}
"
    );
    (src, g.rng)
}

#[test]
fn generated_programs_on_lists_of_records_and_texts_agree_in_tir_and_typed_mode() {
    let m = Modes {
        base: Native::Tir,
        new: Native::Typed,
    };
    let mut rng = Rng(SEED ^ 0x61);
    let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
    for n in 0..2000 {
        let (src, next) = generated(rng);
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

#[test]
fn generated_programs_on_lists_of_records_and_texts_agree_with_bytecode() {
    let mut rng = Rng(SEED ^ 0x62);
    for n in 0..300 {
        let (src, next) = generated(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        agree_in_every_mode(&ws, Some(5000), &format!("program {n}:\n{src}"));
    }
}

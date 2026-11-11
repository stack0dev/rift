//! Machine code reads, sets, and pushes the elements of lists stored flat, and reads the
//! length of every list, inline (plan 057). These tests run each program in the `off`,
//! `tir`, and `typed` modes, which must print the same output, end the same way with the
//! same message and frames, and count the same steps; check that a write in place is
//! never seen through another holder of the list; run the paths that go to the runtime;
//! and count live allocations, so a leak or a double free fails here.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use common::kinds;
use common::modes::*;
use common::numbers::{Rng, SEED};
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

/// One element type that lists store flat: its name, the definitions that `show` needs,
/// how `show` writes a value, and three values.
struct Elem {
    name: &'static str,
    defs: String,
    show: &'static str,
    values: [&'static str; 3],
}

fn elems() -> Vec<Elem> {
    let shows = kinds::show_functions();
    let int = |name: &'static str, show: &'static str, values| Elem {
        name,
        defs: shows.clone(),
        show,
        values,
    };
    vec![
        int(
            "I64",
            "show_i64(x)",
            ["3", "-9223372036854775808", "9223372036854775807"],
        ),
        int("I32", "show_i32(x)", ["-2147483648", "2147483647", "7"]),
        int("U8", "show_u8(x)", ["255", "0", "128"]),
        int("U32", "show_u32(x)", ["4294967295", "1", "65536"]),
        int(
            "U64",
            "show_u64(x)",
            ["18446744073709551615", "9223372036854775808", "2"],
        ),
        Elem {
            name: "F64",
            defs: String::new(),
            show: "text_of_f64(x)",
            values: ["2.5", "-0.0", "0.0 / 0.0"],
        },
        Elem {
            name: "Bool",
            defs: String::new(),
            show: "if x { \"t\" } else { \"f\" }",
            values: ["true", "false", "true"],
        },
        Elem {
            name: "Meters",
            defs: format!("{shows}type Meters = nominal I64\n\n"),
            show: "show_i64(x.value)",
            values: ["Meters(5)", "Meters(-1)", "Meters(9223372036854775807)"],
        },
    ]
}

/// The functions every program of `e` uses: `show`, `get` and `put` one call down, `all`
/// with a `for` loop, and `grown`, which pushes from the empty list through several
/// capacities. `main` follows.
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

",
        defs = e.defs,
        show = e.show,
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
  print(all(xs))
  print(text_of_int(list_length<{t}>(xs)))
  print(show(get(xs, 36)) + \" \" + show(xs[0]) + \" \" + show(xs[5]))
  const ys = put(xs, 1, seed[0])
  print(all(ys))
  print(all(xs))
  print(all(seed))
  var e: List<{t}> = []
  print(text_of_int(list_length<{t}>(e)))
  e = list_push<{t}>(e, {b})
  e = list_set<{t}>(e, 0, {c})
  print(all(e))
}}
",
        defs = defs_of(e),
    )
}

#[test]
fn each_element_type_reads_sets_pushes_updates_and_loops_the_same_in_every_mode() {
    for e in elems() {
        let src = program_of(&e);
        let ws = workspace(&[("t.rift", &src)]);
        let o = agree_in_every_mode(&ws, None, &src);
        assert_eq!(o.result, Ok("Unit".into()), "{}", e.name);
        let lines: Vec<&str> = o.output.lines().collect();
        assert_eq!(lines.len(), 8, "{}: {}", e.name, o.output);
        assert_eq!(lines[1], "37", "{}", e.name);
        assert_eq!(lines[6], "0", "{}", e.name);
        // `ys` is a copy: `xs` keeps its element 1.
        assert_ne!(lines[3], lines[4], "{}", e.name);
    }
}

#[test]
fn every_step_limit_from_1_to_300_agrees_on_each_element_type() {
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
    for i in ["-1", "3", "9223372036854775807"] {
        calls.push(format!("print(show(seed[{i}]))"));
        calls.push(format!("print(show(get(seed, {i})))"));
        calls.push(format!("print(all(list_set<{t}>(seed, {i}, {a})))"));
        calls.push(format!("print(all(put(seed, {i}, {a})))"));
        calls.push(format!(
            "print(all(list_update<{t}>(seed, {i}, fn(v: {t}) -> {t} {{ return v }})))"
        ));
        // The list has one reference: the set would be in place.
        calls.push(format!(
            "var own = grown(seed, 3)\n  own = list_set<{t}>(own, {i}, {a})\n  print(all(own))"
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
fn an_index_outside_the_list_stops_with_the_same_message_and_frames_in_every_mode() {
    for e in elems() {
        for src in outside(&e) {
            let ws = workspace(&[("t.rift", &src)]);
            let o = agree_in_every_mode(&ws, None, &src);
            assert_eq!(o.output, "before\n", "{src}");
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

/// A list held by two names, by a record field, by a function value's capture, and
/// passed to a function that writes it. Each write after the list gains another holder
/// copies it.
const ALIASES: &str = "module t

type Holder = record {
  xs: List<I64>
  flags: List<Bool>
}

function all(xs: List<I64>) -> Text {
  var s = \"\"
  for x in xs {
    s = s + text_of_int(x) + \",\"
  }
  return s
}

function flags(bs: List<Bool>) -> Text {
  var s = \"\"
  for b in bs {
    s = s + if b { \"t\" } else { \"f\" }
  }
  return s
}

function floats(fs: List<F64>) -> Text {
  var s = \"\"
  for f in fs {
    s = s + text_of_f64(f) + \",\"
  }
  return s
}

/// Writes its own list: a set and a push.
function write(xs: List<I64>) -> List<I64> {
  var w = list_set<I64>(xs, 0, 99)
  w = list_push<I64>(w, 100)
  return w
}

function scale(fs: List<F64>, by: F64) -> List<F64> {
  var out = fs
  var i = 0
  while i < list_length<F64>(out) {
    out = list_set<F64>(out, i, out[i] * by)
    i = i + 1
  }
  return out
}

function main() -> Unit
effects { io }
{
  var a: List<I64> = [1, 2, 3]
  a = list_push<I64>(a, 4)
  const b = a
  a = list_set<I64>(a, 0, 10)
  a = list_push<I64>(a, 5)
  print(all(a) + \" \" + all(b))
  var bs: List<Bool> = [true, false]
  const h = Holder { xs: a, flags: bs }
  a = list_set<I64>(a, 1, 20)
  a = list_push<I64>(a, 6)
  bs = list_set<Bool>(bs, 0, false)
  bs = list_push<Bool>(bs, true)
  print(all(a) + \" \" + all(h.xs) + \" \" + flags(bs) + \" \" + flags(h.flags))
  const snap = a
  const f = fn(i: I64) -> I64 { return snap[i] + list_length<I64>(snap) }
  a = list_set<I64>(a, 2, 30)
  a = list_push<I64>(a, 7)
  print(all(a) + \" \" + text_of_int(f(2)) + \" \" + text_of_int(f(0)))
  const w = write(a)
  print(all(a) + \" \" + all(w))
  var c = a
  var i = 0
  while i < 3 {
    c = list_set<I64>(c, i, 0 - i)
    i = i + 1
  }
  print(all(a) + \" \" + all(c))
  const fs: List<F64> = [1.5, -2.0]
  const doubled = scale(fs, 2.0)
  print(floats(fs) + \" \" + floats(doubled) + \" \" + floats(scale(doubled, 0.5)))
  var nested: List<List<I64>> = [a, a]
  a = list_set<I64>(a, 0, 0)
  print(all(a) + \" \" + all(nested[0]) + \" \" + all(nested[1]))
}
";

const ALIASES_OUTPUT: &str = "10,2,3,4,5, 1,2,3,4,
10,20,3,4,5,6, 10,2,3,4,5, fft tf
10,20,30,4,5,6,7, 9 16
10,20,30,4,5,6,7, 99,20,30,4,5,6,7,100,
10,20,30,4,5,6,7, 0,-1,-2,4,5,6,7,
1.5,-2.0, 3.0,-4.0, 1.5,-2.0,
0,20,30,4,5,6,7, 10,20,30,4,5,6,7, 10,20,30,4,5,6,7,
";

#[test]
fn a_write_to_a_list_with_another_holder_is_not_seen_through_the_holder() {
    let ws = workspace(&[("t.rift", ALIASES)]);
    let o = agree_in_every_mode(&ws, None, "aliases");
    assert_eq!(o.result, Ok("Unit".into()));
    assert_eq!(o.output, ALIASES_OUTPUT);
}

/// The paths that go to the runtime: a push to the empty list, pushes that fill a list to
/// its capacity and past it, sets and pushes on a shared list, and a set outside it.
const SLOW: &str = "module t

function all(xs: List<I64>) -> Text {
  var s = \"\"
  for x in xs {
    s = s + text_of_int(x) + \",\"
  }
  return s
}

function main() -> Unit
effects { io }
{
  var e: List<I64> = []
  var empty_twice: List<I64> = []
  const before = e
  e = list_push<I64>(e, 1)
  print(all(e) + \" \" + all(before) + \" \" + text_of_int(list_length<I64>(empty_twice)))
  var full: List<I64> = [1, 2, 3, 4]
  full = list_push<I64>(full, 5)
  full = list_push<I64>(full, 6)
  full = list_push<I64>(full, 7)
  full = list_push<I64>(full, 8)
  full = list_push<I64>(full, 9)
  print(all(full))
  var shared = full
  var k = 0
  while k < 4 {
    shared = list_set<I64>(shared, k, 0)
    shared = list_push<I64>(shared, k)
    k = k + 1
  }
  print(all(shared) + \" \" + all(full))
  var flags: List<Bool> = []
  var j = 0
  while j < 20 {
    flags = list_push<Bool>(flags, j % 3 == 0)
    j = j + 1
  }
  var t = 0
  for f in flags {
    if f {
      t = t + 1
    }
  }
  print(text_of_int(t) + \" \" + text_of_int(list_length<Bool>(flags)))
}
";

const SLOW_OUTPUT: &str = "1,  0
1,2,3,4,5,6,7,8,9,
0,0,0,0,5,6,7,8,9,0,1,2,3, 1,2,3,4,5,6,7,8,9,
7 20
";

#[test]
fn the_empty_full_and_shared_lists_take_the_runtime_path_and_agree() {
    let ws = workspace(&[("t.rift", SLOW)]);
    let o = agree_in_every_mode(&ws, None, "slow paths");
    assert_eq!(o.result, Ok("Unit".into()));
    assert_eq!(o.output, SLOW_OUTPUT);
}

/// A generator of list-heavy number programs: loops that push to, set, read, update,
/// and loop over lists of `I64`, `F64`, `Bool`, and `U8`, pass them to functions that
/// write them and return them, and give them second names.
struct Gen {
    rng: Rng,
    depth: u32,
    counters: u32,
}

impl Gen {
    /// An index into `list`, a list of `t`: mostly inside it, sometimes past either end.
    fn index(&mut self, list: &str, t: &str) -> String {
        if self.rng.chance(4) {
            return self.rng.pick(&["(0 - 1)", "9223372036854775807"]).into();
        }
        match self.rng.below(5) {
            0 => format!("{}", self.rng.below(2)),
            1 => format!("(i0 % 7 + 7) % list_length<{t}>({list})"),
            2 => format!("list_length<{t}>({list}) - 1"),
            3 => format!("(i1 % 3 + 3) % list_length<{t}>({list})"),
            _ => format!("list_length<{t}>({list}) / 2"),
        }
    }

    fn int(&mut self) -> String {
        let pick = self.rng.below(7);
        match pick {
            0 => "i0 + 1".into(),
            1 => "i1 * 3".into(),
            2 => format!("{}", self.rng.below(100)),
            3 => format!("xs[{}]", self.index("xs", "I64")),
            4 => "list_length<I64>(xs)".into(),
            5 => "i0 - i1".into(),
            _ if self.rng.chance(10) => "9223372036854775807".into(),
            _ => "i0 % 1000".into(),
        }
    }

    fn statement(&mut self, indent: &str) -> String {
        let inner = format!("{indent}  ");
        match self.rng.below(22) {
            0 | 1 => format!("{indent}xs = list_push<I64>(xs, {})\n", self.int()),
            2 => format!("{indent}fs = list_push<F64>(fs, f64_of_int(i0) / 2.0)\n"),
            3 => format!("{indent}bs = list_push<Bool>(bs, i0 > i1)\n"),
            4 => format!("{indent}us = list_push<U8>(us, 200)\n"),
            5 => {
                let k = self.rng.below(6);
                let i = self.index("xs", "I64");
                format!(
                    "{indent}if list_length<I64>(xs) > {k} {{\n{inner}xs = list_set<I64>(xs, {i}, {})\n{indent}}}\n",
                    self.int()
                )
            }
            6 => format!(
                "{indent}xs = list_set<I64>(xs, {}, {})\n",
                self.index("xs", "I64"),
                self.int()
            ),
            7 => format!("{indent}i0 = {}\n", self.int()),
            8 => format!("{indent}i1 = i1 + {}\n", self.int()),
            9 => format!(
                "{indent}if bs[{}] {{\n{inner}i0 = i0 + 1\n{indent}}}\n",
                self.index("bs", "Bool")
            ),
            10 => format!(
                "{indent}fs = list_set<F64>(fs, {}, fs[0] * 1.5)\n",
                self.index("fs", "F64")
            ),
            11 => format!(
                "{indent}us = list_set<U8>(us, {}, us[0] + 1)\n",
                self.index("us", "U8")
            ),
            12 => format!("{indent}ys = xs\n"),
            13 => format!("{indent}ys = list_push<I64>(ys, i0)\n"),
            14 => format!("{indent}xs = rewrite(xs, i0)\n"),
            15 => format!("{indent}i1 = total(xs) % 1000\n"),
            16 => format!(
                "{indent}xs = list_update<I64>(xs, {}, fn(v: I64) -> I64 {{ return v % 1000 + 1 }})\n",
                self.index("xs", "I64")
            ),
            17 => {
                let e = format!("e{}", self.counters);
                self.counters += 1;
                format!("{indent}for {e} in xs {{\n{inner}i0 = i0 + {e} % 5\n{indent}}}\n")
            }
            18 => {
                let e = format!("e{}", self.counters);
                self.counters += 1;
                format!(
                    "{indent}for {e} in bs {{\n{inner}if {e} {{\n{inner}  fs = list_push<F64>(fs, 0.5)\n{inner}}}\n{indent}}}\n"
                )
            }
            19 => format!("{indent}fs = halve(fs)\n"),
            _ if self.depth < 3 => self.while_loop(indent),
            _ => format!("{indent}i0 = i0 + list_length<I64>(ys)\n"),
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

/// A generated program: the helpers, then `main` with the lists and a loop.
fn generated(rng: Rng) -> (String, Rng) {
    let mut g = Gen {
        rng,
        depth: 0,
        counters: 0,
    };
    let body = g.while_loop("  ");
    let src = format!(
        "module t

function rewrite(xs: List<I64>, at: I64) -> List<I64> {{
  var out = xs
  if list_length<I64>(out) > 0 {{
    out = list_set<I64>(out, 0, at % 97)
  }}
  return list_push<I64>(out, at % 89)
}}

function total(xs: List<I64>) -> I64 {{
  var t = 0
  for x in xs {{
    t = (t + x % 1000) % 1000000
  }}
  return t
}}

function halve(fs: List<F64>) -> List<F64> {{
  var out = fs
  var i = 0
  while i < list_length<F64>(out) {{
    out = list_set<F64>(out, i, out[i] / 2.0)
    i = i + 1
  }}
  return out
}}

function main() -> Unit
effects {{ io }}
{{
  var xs: List<I64> = [1, 2, 3]
  var ys = xs
  var fs: List<F64> = []
  var bs: List<Bool> = [true]
  var us: List<U8> = [1]
  var i0 = 0
  var i1 = 1
{body}  print(text_of_int(total(xs)) + \" \" + text_of_int(list_length<I64>(xs)) + \" \" + text_of_int(list_length<I64>(ys)))
  print(text_of_int(i0) + \" \" + text_of_int(i1) + \" \" + text_of_int(list_length<F64>(fs)) + \" \" + text_of_int(list_length<Bool>(bs)) + \" \" + text_of_int(list_length<U8>(us)))
}}
"
    );
    (src, g.rng)
}

#[test]
fn generated_list_heavy_number_programs_agree_in_every_mode() {
    let mut rng = Rng(SEED ^ 0x57);
    let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
    for n in 0..1000 {
        let (src, next) = generated(rng);
        rng = next;
        let ws = workspace(&[("t.rift", &src)]);
        let o = agree_in_every_mode(&ws, Some(20_000), &format!("program {n}:\n{src}"));
        match &o.result {
            Ok(_) => normal += 1,
            Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
            Err(_) => by_error += 1,
        }
    }
    println!("ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}");
    assert!(normal >= 100 && by_limit >= 50 && by_error >= 100);
}

/// Loops that build lists of each flat kind by pushes, change them by sets, share some,
/// and drop them, in a function called many times.
const CHURN: &str = "module t

function churn(n: I64) -> I64 {
  var ints: List<I64> = []
  var floats: List<F64> = []
  var flags: List<Bool> = []
  var kept: List<List<I64>> = []
  var i = 0
  while i < n {
    ints = list_push<I64>(ints, i)
    floats = list_push<F64>(floats, f64_of_int(i))
    flags = list_push<Bool>(flags, i % 2 == 0)
    if i % 4 == 0 {
      kept = list_push<List<I64>>(kept, ints)
    }
    ints = list_set<I64>(ints, i / 2, 0 - i)
    floats = list_set<F64>(floats, 0, floats[i] + 1.0)
    flags = list_set<Bool>(flags, i, !flags[i])
    i = i + 1
  }
  var t = 0
  for k in kept {
    t = t + list_length<I64>(k)
  }
  return t + list_length<I64>(ints) + list_length<F64>(floats) + list_length<Bool>(flags)
}

function main() -> Unit
effects { io }
{
  var total = 0
  var round = 0
  while round < 30 {
    total = total + churn(round)
    round = round + 1
  }
  print(text_of_int(total))
}
";

/// Runs `main` of `ws` in `mode` with `max_steps` twice, then twice more, and checks that
/// the live allocations after the first two runs are those after the last two.
fn no_leak(ws: &Workspace, mode: Native, max_steps: Option<u64>) {
    let main = vm::find_entry(ws, None).unwrap();
    let mut run = || {
        run_entry(ws, main, Vec::new(), mode, max_steps);
    };
    run();
    run();
    let before = live();
    run();
    run();
    assert_eq!(live(), before, "{mode:?} with limit {max_steps:?} leaks");
}

#[test]
fn pushing_setting_and_dropping_flat_lists_leaks_nothing_at_any_step_limit() {
    let ws = workspace(&[("t.rift", CHURN)]);
    let o = agree_in_every_mode(&ws, None, "churn");
    assert_eq!(o.output, "2433\n");
    assert!(o.steps > 300);
    for mode in MODES {
        no_leak(&ws, mode, None);
        for limit in 1..=300 {
            no_leak(&ws, mode, Some(limit));
        }
    }
    for limit in [1, 7, 50, 120, 299] {
        agree_in_every_mode(&ws, Some(limit), &format!("churn at {limit}"));
    }
}

/// A function that indexes outside a list deep in calls, after building lists of each
/// kind in every frame: the stop drops every frame's lists.
const DEEP_STOP: &str = "module t

function dive(xs: List<I64>, fs: List<F64>, depth: I64) -> I64 {
  var mine = list_push<I64>(xs, depth)
  var floats = list_push<F64>(fs, 0.5)
  mine = list_set<I64>(mine, 0, depth)
  if depth == 0 {
    return mine[list_length<I64>(mine)]
  }
  return dive(mine, floats, depth - 1) + mine[0]
}

function main() -> Unit
effects { io }
{
  print(text_of_int(dive([1, 2], [1.0], 6)))
}
";

#[test]
fn a_stop_deep_in_calls_that_hold_flat_lists_drops_them_all() {
    let ws = workspace(&[("t.rift", DEEP_STOP)]);
    let o = agree_in_every_mode(&ws, None, "deep stop");
    let failure = o.result.as_ref().expect_err("the run stops");
    assert_eq!(failure.message, "index 9 is outside the list (length 9)");
    assert_eq!(failure.frames.len(), 8);
    for mode in MODES {
        no_leak(&ws, mode, None);
    }
}

//! Machine code puts the body of a small function in place of a call of it
//! (`src/tir/inline.rs`), and that of a small function value in the loop of a list
//! function. These tests run each program in the `off`, `tir`, and `typed` modes, which
//! must print the same output, end the same way with the same message and frames, and
//! count the same steps: at every step limit, on errors inside bodies several deep, at
//! each depth around the nesting limit, on contracts, in tasks, after edits of a function
//! whose body is in another's code, and on generated programs. They count live
//! allocations, so a value that is given up twice or never fails here.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::*;
use common::numbers::Rng;
use counting::live;
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Native};

fn agree(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let main = vm::find_entry(ws, None).expect("the program has a main");
    let (off, _) = run_entry(ws, main, Vec::new(), Native::Off, max_steps);
    for mode in [Native::Tir, Native::Typed] {
        let (o, stats) = run_entry(ws, main, Vec::new(), mode, max_steps);
        assert_eq!(off, o, "{mode:?} differs from off at {max_steps:?}: {what}");
        assert!(stats.entry_typed, "{mode:?}: {what}");
        if mode == Native::Typed {
            let machine = (stats.owned_machine_entries, stats.owned_entries);
            assert_eq!(machine.0, machine.1, "no machine code: {what}");
        }
    }
    off
}

fn no_leak(ws: &Workspace, max_steps: Option<u64>, what: &str) {
    let main = vm::find_entry(ws, None).unwrap();
    let run = || {
        run_entry(ws, main, Vec::new(), Native::Typed, max_steps);
    };
    run();
    run();
    let before = live();
    run();
    run();
    assert_eq!(live(), before, "limit {max_steps:?} leaks: {what}");
}

/// Runs `src` in every mode with no limit and at every step limit up to its steps.
fn agree_at_every_limit(src: &str) -> Outcome {
    let ws = workspace(&[("t.rift", src)]);
    let full = agree(&ws, None, src);
    no_leak(&ws, None, src);
    for limit in 0..=full.steps {
        agree(&ws, Some(limit), src);
        no_leak(&ws, Some(limit), src);
    }
    full
}

/// Functions of each shape whose body goes in place of a call: numbers, a parameter it
/// borrows, one it takes and one it returns, several `return`s, `match`, `?`, a constant
/// text, a body of a function value, and calls of the others.
const HELPERS: &str = r#"
type Row = record {
  n: I64
  name: Text
  tags: List<Text>
}

type Shape = union {
  Dot
  Bar(I64, Text)
}

function twice(x: I64) -> I64 {
  return x * 2
}

function clamp(x: I64, lo: I64, hi: I64) -> I64 {
  if x < lo {
    return lo
  }
  if x > hi {
    return hi
  }
  return x
}

function half(x: F64) -> F64 {
  return x / 2.0
}

function at(xs: List<I64>, i: I64) -> I64 {
  return xs[i]
}

function word(ws: List<Text>, i: I64) -> Text {
  return ws[i]
}

function same<T>(x: T) -> T {
  return x
}

function add(xs: List<I64>, x: I64) -> List<I64> {
  return list_push<I64>(xs, x)
}

function put(xs: List<I64>, i: I64, x: I64) -> List<I64> {
  return list_set<I64>(xs, i, x)
}

function bump(xs: List<I64>, i: I64) -> List<I64> {
  return list_update<I64>(xs, i, fn(x: I64) -> I64 { return x + i })
}

function named(r: Row) -> Text {
  return r.name + ":" + text_of_int(r.n)
}

function renamed(r: Row, name: Text) -> Row {
  return Row { ..r, name: name, n: r.n + 1 }
}

function label(s: Shape) -> Text {
  match s {
    Shape.Dot => {
      return "dot"
    }
    Shape.Bar(n, t) => {
      return t + text_of_int(n)
    }
  }
}

function digit(t: Text) -> Result<I64, Text> {
  match int_of_text(t) {
    Some(n) => {
      return Ok(n)
    }
    None => {
      return Err("no number: " + t)
    }
  }
}

function sum_of(a: Text, b: Text) -> Result<I64, Text> {
  return Ok(digit(a)? + digit(b)?)
}

function inner(xs: List<I64>, i: I64) -> I64 {
  return at(xs, i) + 1
}

function middle(xs: List<I64>, i: I64) -> I64 {
  return inner(xs, twice(i)) * 2
}

function outer(xs: List<I64>, i: I64) -> I64 {
  return clamp(middle(xs, i), 0, 40) - inner(xs, i)
}

function say(t: Text) -> Unit
effects { io }
{
  print("> " + t)
}

function share(num: I64, den: I64) -> I64
requires den != 0
{
  return num / den
}
"#;

fn with_helpers(main: &str) -> String {
    format!("module t\n{HELPERS}\nfunction main() -> Unit\neffects {{ io }}\n{{\n{main}\n}}\n")
}

#[test]
fn small_functions_give_the_same_results_steps_and_errors_in_every_mode_at_every_limit() {
    for (body, message) in [
        ("print(text_of_int(twice(twice(3)) + twice(4)))", None),
        (
            "for i in [0, 5, 50] { print(text_of_int(clamp(i, 1, 9) + clamp(3, i, i))) }",
            None,
        ),
        ("print(text_of_f64(half(half(3.0)) + half(1.0)))", None),
        (
            "const xs = [3, 1, 2]
             var s = 0
             for i in [0, 1, 2] { s += at(xs, i) * at(xs, 2 - i) }
             print(text_of_int(s))",
            None,
        ),
        (
            "const ws = [\"a\", \"b\"]
             var t = \"\"
             for i in [0, 1, 0] { t = t + word(ws, i) + same<Text>(t) }
             print(t + word(ws, 1))",
            None,
        ),
        (
            "var xs: List<I64> = []
             for i in [4, 5, 6] { xs = add(xs, i) }
             const kept = xs
             xs = put(bump(xs, 1), 0, 9)
             print(text_of_int(at(xs, 0) + at(xs, 1) * 10 + at(kept, 0) * 100 + at(kept, 1) * 1000))",
            None,
        ),
        (
            "var r = Row { n: 1, name: \"x\", tags: [\"p\"] }
             const old = r
             for i in [1, 2] { r = renamed(r, named(r)) }
             print(named(r) + named(old) + word(r.tags, 0))",
            None,
        ),
        (
            "for s in [Shape.Dot, Shape.Bar(3, \"b\"), Shape.Dot] { print(label(s)) }",
            None,
        ),
        (
            "for t in [\"4\", \"x\"] {
               match sum_of(\"1\", t) {
                 Ok(n) => { say(text_of_int(n)) }
                 Err(e) => { say(e) }
               }
             }",
            None,
        ),
        (
            "const xs = [7, 30, 9]
             for i in [0, 1] { print(text_of_int(outer(xs, i))) }",
            None,
        ),
        ("print(text_of_int(share(9, 3) + share(twice(4), twice(1))))", None),
        // Errors in bodies one to four deep.
        (
            "const xs = [7, 30, 9]
             for i in [0, 1, 2] { print(text_of_int(outer(xs, i))) }",
            Some("index"),
        ),
        (
            "var n = 4611686018427387903
             for i in [1, 2] { n = twice(n) }
             print(text_of_int(n))",
            Some("overflow"),
        ),
        (
            "for d in [2, 1, 0] { print(text_of_int(share(4, d))) }",
            Some("requires"),
        ),
        (
            "var xs = [1, 2]
             const kept = xs
             for i in [0, 2] { xs = put(xs, i, 5) }
             print(text_of_int(at(kept, 0) + at(xs, 0)))",
            Some("index"),
        ),
    ] {
        let full = agree_at_every_limit(&with_helpers(body));
        match (message, full.result) {
            (None, r) => assert!(r.is_ok(), "{body}: {r:?}"),
            (Some(m), Err(e)) => assert!(e.message.contains(m), "{body}: {e:?}"),
            (Some(_), Ok(_)) => panic!("{body} ends well"),
        }
    }
}

#[test]
fn small_function_values_in_the_loops_of_list_functions_agree_at_every_limit() {
    for (body, stops) in [
        (
            "const k = 3
             print(text_of_int(list_fold<I64, I64>([1, 2, 3], 0, fn(a: I64, x: I64) -> I64 { return a + x * k })))",
            false,
        ),
        // Captures that are constants of the caller, before, between, and after captures
        // that are not.
        (
            "const k = 7
             const m = 1000
             var from = 0
             for i in list_range(0, 3) {
               const n = i * 10 + 1
               from = from + list_fold<I64, I64>([1, 2, 3], from, fn(a: I64, x: I64) -> I64 { return (a * k + x * n) % m })
             }
             print(text_of_int(from))",
            false,
        ),
        (
            "const half = 0.5
             const flip = true
             for i in list_range(1, 4) {
               const word = \"w\" + text_of_int(i * i * i)
               const g = f64_of_int(i)
               const ys = list_map<I64, F64>([i, 2], fn(x: I64) -> F64 { return f64_of_int(x) * half + g })
               const zs = list_map<I64, Text>([i, 2], fn(x: I64) -> Text { return if flip { word } else { text_of_int(x) } })
               print(text_of_f64(ys[0] + ys[1]) + zs[1])
             }",
            false,
        ),
        (
            "const names = list_map<I64, Text>([1, 2], fn(x: I64) -> Text { return \"n\" + text_of_int(twice(x)) })
             print(text_join(names, \",\"))",
            false,
        ),
        (
            "const ys = [5, 6]
             print(text_of_int(list_length(list_map<I64, I64>([0, 1, 2], fn(i: I64) -> I64 { return at(ys, i) }))))",
            true,
        ),
        (
            "const long = list_filter<Text>([\"a\", \"bcd\", \"ef\"], fn(t: Text) -> Bool { return text_length(t) > 1 })
             print(text_join(long, \",\"))
             if list_any<Text>(long, fn(t: Text) -> Bool { return t == \"ef\" }) { print(\"found\") }",
            false,
        ),
        (
            "const rows = [Row { n: 2, name: \"b\", tags: [] }, Row { n: 1, name: \"a\", tags: [] }]
             print(text_join(list_map<Row, Text>(rows, named), \" \"))",
            false,
        ),
        (
            "print(text_of_int(list_fold<I64, I64>([4611686018427387904, 1], 0, fn(a: I64, x: I64) -> I64 { return twice(a) + x })))",
            true,
        ),
    ] {
        let full = agree_at_every_limit(&with_helpers(body));
        assert_eq!(full.result.is_err(), stops, "{body}: {:?}", full.result);
    }
}

#[test]
fn small_function_values_that_are_called_by_name_agree_at_every_limit() {
    for (body, stops) in [
        (
            "const xs = [4, 5, 6]
             const at = fn(i: I64) -> I64 { return xs[i % 3] + i % 7 }
             var out: List<I64> = []
             for i in list_range(0, 5) { out = list_push<I64>(out, at(i)) }
             print(text_of_int(out[4] + at(2)))",
            false,
        ),
        // The value it captures, and the one the caller passes, are texts.
        (
            "const mark = \"<\" + text_of_int(twice(4))
             const tag = fn(t: Text, i: I64) -> Text { return if i > 1 { mark + t } else { t } }
             var all = \"\"
             for i in list_range(0, 4) { all = all + tag(word([\"a\", \"b\", \"c\", \"d\"], i), i) }
             print(all + mark)",
            false,
        ),
        // Stops in the body, with the definition's name in its frame.
        (
            "const xs = [1, 2]
             const at = fn(i: I64) -> I64 { return at(xs, i) + xs[i] }
             var s = 0
             for i in list_range(0, 4) { s = s + at(i) }
             print(text_of_int(s))",
            true,
        ),
        // Its body calls a small function that has a function value in its own.
        (
            "const grown = fn(ys: List<I64>, i: I64) -> List<I64> { return bump(ys, i) }
             var ys = [1, 2, 3]
             const kept = ys
             for i in list_range(0, 4) { ys = grown(ys, i % 2) }
             print(text_of_int(ys[0] * 100 + ys[1] * 10 + kept[1]))",
            false,
        ),
        // It has a function value of its own, which it calls by name or passes on.
        (
            "const k = 3
             const pre = fn(x: I64) -> I64 { return x + 100 }
             const outer = fn(n: I64) -> I64 {
               const g = fn(x: I64) -> I64 { return x * k + n }
               return g(n) + g(1)
             }
             var s = 0
             for i in list_range(0, 4) { s = s + outer(i) + pre(i) }
             print(text_of_int(s))",
            false,
        ),
        (
            "const pre = fn(x: I64) -> I64 { return x + 100 }
             const outer = fn(n: I64) -> List<I64> {
               return list_map<I64, I64>([1, 2], fn(x: I64) -> I64 { return x * n })
             }
             var s = 0
             for i in list_range(0, 4) { s = s + outer(i)[1] + pre(i) }
             print(text_of_int(s))",
            false,
        ),
        // One branch calls it, and one passes it on.
        (
            "const k = 3
             const times = fn(x: I64) -> I64 { return x * k }
             var s = 0
             for i in list_range(0, 3) {
               if i == 1 { s = s + list_length(list_map<I64, I64>([1, 2], times)) } else { s = s + times(i) }
             }
             print(text_of_int(s))",
            false,
        ),
    ] {
        let full = agree_at_every_limit(&with_helpers(body));
        assert_eq!(full.result.is_err(), stops, "{body}: {:?}", full.result);
    }
}

#[test]
fn a_small_function_stops_at_the_nesting_limit_at_the_depth_its_call_would() {
    // `down` nests `n` calls and then calls `three`, whose body has two calls inside it.
    let src = |n: u32| {
        format!(
            "module t
function one(x: I64) -> I64 {{
  return x + 1
}}

function two(x: I64) -> I64 {{
  return one(x) * 2
}}

function three(x: I64) -> I64 {{
  return two(x) + one(x)
}}

function down(n: I64) -> I64 {{
  if n == 0 {{
    return three(n)
  }}
  const below = down(n - 1)
  return below + 1
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(down({n})))
}}
"
        )
    };
    let mut depths = std::collections::BTreeSet::new();
    for n in 99_990..100_001 {
        let ws = workspace(&[("t.rift", &src(n))]);
        if let Err(e) = agree(&ws, None, &format!("down({n})")).result {
            assert!(e.message.contains("nested"), "{e:?}");
            depths.insert(e.frames[0].0.to_string());
        }
    }
    // The limit is reached at the calls of each function in turn.
    assert!(depths.len() >= 3, "{depths:?}");
}

#[test]
fn a_function_that_calls_itself_through_small_functions_agrees_in_every_mode() {
    let src = "module t
function even(n: I64) -> Bool {
  if n == 0 {
    return true
  }
  return odd(n - 1)
}

function odd(n: I64) -> Bool {
  if n == 0 {
    return false
  }
  return even(n - 1)
}

function join(t: Text, n: I64) -> Text {
  if n == 0 {
    return t
  }
  return join(t + text_of_int(n), n - 1)
}

function main() -> Unit
effects { io }
{
  for i in list_range(0, 9) {
    print(if even(i) { \"even\" } else { \"odd\" })
  }
  print(join(\"\", 7))
}
";
    assert!(agree_at_every_limit(src).result.is_ok());
}

#[test]
fn tasks_and_channels_in_small_functions_agree_in_every_mode() {
    let src = "module t
function work(c: Channel<I64>, n: I64) -> Unit {
  give(c, n)
  give(c, n + 1)
}

function give(c: Channel<I64>, n: I64) -> Unit {
  send<I64>(c, n * 2)
}

function take(c: Channel<I64>) -> I64 {
  match receive<I64>(c) {
    Some(n) => {
      return n
    }
    None => {
      return 0
    }
  }
}

function start(c: Channel<I64>, n: I64) -> Task<Unit> {
  return spawn work(c, n)
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  const a = start(c, 1)
  const b = start(c, 10)
  var s = 0
  for i in [1, 2, 3, 4] { s += take(c) }
  wait<Unit>(a)
  wait<Unit>(b)
  print(text_of_int(s))
}
";
    assert!(agree_at_every_limit(src).result.is_ok());
}

#[test]
fn an_edit_of_a_function_in_the_code_of_others_changes_what_they_compute() {
    let src = "module t
function deep(n: I64) -> I64 {
  return n + 1
}

function mid(n: I64) -> I64 {
  return deep(n) * 2
}

function high(n: I64) -> I64 {
  return mid(n) + 3
}

function each(xs: List<I64>) -> I64 {
  return list_fold<I64, I64>(xs, 0, fn(a: I64, x: I64) -> I64 { return a + deep(x) })
}

function main() -> Unit
effects { io }
{
  print(text_of_int(high(5)))
  print(text_of_int(each([1, 2])))
}
";
    let mut ws = workspace(&[("t.rift", src)]);
    let prints = |ws: &Workspace| agree(ws, None, "after an edit").output;
    let first = prints(&ws);
    // `main` and `high` name `mid` or `high`, and never `deep`, whose body is in theirs.
    let edits = [
        ("deep", "n + 1", "n + 100"),
        ("mid", "* 2", "* 7"),
        ("deep", "n + 100", "mid_free(n)"),
        ("deep", "mid_free(n)", "n - 1"),
    ];
    let mut seen = vec![first];
    for (name, from, to) in edits {
        let id = ws.lookup("t", name).unwrap();
        let text = ws.def_text(id).replace(from, to);
        ws.replace_def(id, text);
        if to.contains("mid_free") {
            // The program has an error until the next edit.
            continue;
        }
        let now = prints(&ws);
        let cold = workspace(&[("t.rift", &ws.file_text(1))]);
        assert_eq!(now, prints(&cold), "{name}: {to}");
        assert!(!seen.contains(&now), "{name}: {to} changes the output");
        seen.push(now);
    }
}

/// `far` has a loop, so it stays a call: `near` calls it, and its body goes into `above`.
const FAR: &str = "module t
function far(n: I64) -> I64 {
  var s = 0
  for i in list_range(0, n) { s += i }
  return s
}

function near(n: I64) -> I64 {
  return far(n) + 1
}

function above(n: I64) -> I64 {
  return near(n) * 2
}

function main() -> Unit
effects { io }
{
  var s = 0
  for _ in list_range(0, 250000) { s += above(3) }
  print(text_of_int(s))
}
";

#[test]
fn a_body_in_place_calls_a_function_whose_code_is_of_an_earlier_batch() {
    let ws = workspace(&[("t.rift", FAR)]);
    let run = |name: &str| {
        let entry = ws.lookup("t", name).unwrap();
        let (o, _) = run_entry(&ws, entry, vec![Value::Int(4)], Native::Typed, None);
        o.result
    };
    for (name, result) in [("far", "Int(6)"), ("near", "Int(7)"), ("above", "Int(14)")] {
        assert_eq!(run(name), Ok(result.to_string()), "{name}");
    }
}

#[test]
fn calls_in_bodies_in_place_leave_the_depth_as_they_found_it() {
    // More passes than calls may nest: a pass that lost one would reach the limit.
    let ws = workspace(&[("t.rift", FAR)]);
    let o = agree(&ws, None, "a loop of bodies with a call in them");
    assert_eq!((o.result.is_ok(), o.output.as_str()), (true, "2000000\n"));
}

/// A program of eight functions, each of which calls some before it, on numbers, a text,
/// and a list that the functions read, hold, change, and return, and a `main` that calls
/// them in a loop.
fn generated(rng: &mut Rng) -> String {
    let mut out = String::from("module t\n");
    let number = |rng: &mut Rng, k: usize| -> String {
        let atom = |rng: &mut Rng| match rng.below(7) {
            0 => "x".to_string(),
            1 => "text_length(t)".into(),
            2 => "list_length<I64>(xs)".into(),
            3 => "xs[0]".into(),
            4 => "xs[x % 3]".into(),
            5 => "xs[x]".into(),
            _ => format!("{}", rng.below(5)),
        };
        let a = atom(rng);
        let op = ["+", "-", "*"][rng.below(3) as usize];
        if k > 0 && rng.below(2) == 0 {
            let f = rng.below(k as u64);
            let b = atom(rng);
            return format!("({a} {op} num{f}({b}, t, xs))");
        }
        format!("({a} {op} {})", atom(rng))
    };
    for k in 0..8usize {
        let mut num = String::new();
        if rng.below(2) == 0 {
            let (a, b) = (number(rng, k), number(rng, k));
            num.push_str(&format!("  if {a} > x {{\n    return {b} % 1000\n  }}\n"));
        }
        if rng.below(3) == 0 {
            num.push_str("  const held = xs\n  const more = list_push<I64>(xs, x)\n");
            num.push_str("  return (more[3] + held[1]) % 1000\n");
        } else {
            num.push_str(&format!("  return {} % 1000\n", number(rng, k)));
        }
        out.push_str(&format!(
            "function num{k}(x: I64, t: Text, xs: List<I64>) -> I64 {{\n{num}}}\n\n"
        ));
        let n = number(rng, k + 1);
        let list = match rng.below(4) {
            0 => format!("list_set<I64>(xs, 1, {n} % 1000)"),
            1 if k > 0 => format!("list{}({n} % 1000, t, xs)", rng.below(k as u64)),
            2 => {
                format!("list_update<I64>(xs, 2, fn(y: I64) -> I64 {{ return (y + {n}) % 1000 }})")
            }
            _ => "xs".to_string(),
        };
        out.push_str(&format!(
            "function list{k}(x: I64, t: Text, xs: List<I64>) -> List<I64> {{\n  return {list}\n}}\n\n"
        ));
        let n = number(rng, k + 1);
        let text = match rng.below(4) {
            0 => format!("t + text_of_int({n} % 1000)"),
            1 if k > 0 => format!("text{}(x, t, xs)", rng.below(k as u64)),
            2 => "if x > 2 { t } else { \"s\" }".to_string(),
            _ => "\"c\" + t".to_string(),
        };
        out.push_str(&format!(
            "function text{k}(x: I64, t: Text, xs: List<I64>) -> Text {{\n  return {text}\n}}\n\n"
        ));
    }
    out.push_str("function main() -> Unit\neffects { io }\n{\n");
    out.push_str("  var xs = [3, 1, 2]\n  const first = xs\n  var t = \"\"\n  var s = 0\n");
    out.push_str("  for x in list_range(0, 5) {\n");
    for _ in 0..5 {
        let k = rng.below(8);
        out.push_str(&match rng.below(4) {
            0 => format!("    xs = list{k}(x, t, xs)\n"),
            1 => format!("    t = text_slice(text{k}(x, t, xs), 0, 1)\n"),
            _ => format!("    s = (s + num{k}(x, t, xs)) % 100000\n"),
        });
    }
    out.push_str("  }\n  print(t + text_of_int(s + xs[0] + xs[1] + xs[2] * 7 + first[1]))\n}\n");
    out
}

#[test]
fn generated_programs_of_small_functions_agree_in_every_mode() {
    let mut rng = Rng(0x5EED_CA11);
    let (mut well, mut stopped) = (0, 0);
    for _ in 0..2_000 {
        let src = generated(&mut rng);
        let ws = workspace(&[("t.rift", &src)]);
        let full = agree(&ws, None, &src);
        no_leak(&ws, None, &src);
        for _ in 0..4 {
            let limit = rng.below(full.steps + 1);
            agree(&ws, Some(limit), &src);
            no_leak(&ws, Some(limit), &src);
        }
        if full.result.is_ok() {
            well += 1;
        } else {
            stopped += 1;
        }
    }
    assert!(well > 300 && stopped > 300, "{well} {stopped}");
}

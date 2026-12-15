//! A function value written as the argument of `list_update` or `map_update` is called
//! without being made: its code is known where it is written (plan 062). These tests run
//! each program in the `off`, `tir`, and `typed` modes, which must print the same output,
//! end the same way with the same message and frames, and count the same steps; at every
//! step limit from 1 to 300; on errors inside the function value, the depth limit through
//! it, and `return` in its loops and `match`es; and count live allocations, so a capture
//! that is given up twice or never fails here. The higher-order prelude functions take
//! the same literals and keep making function values.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::*;
use counting::live;
use rift::store::Workspace;
use rift::vm::{self, Native};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

/// Runs `main` of `ws` in every mode with `max_steps`, checks that the runs agree and that
/// `tir` and `typed` ran `main` in the typed form, and returns the outcome.
fn agree_in_every_mode(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let main = vm::find_entry(ws, None).expect("the program has a main");
    let (off, _) = run_entry(ws, main, Vec::new(), Native::Off, max_steps);
    for mode in [Native::Tir, Native::Typed] {
        let (o, stats) = run_entry(ws, main, Vec::new(), mode, max_steps);
        assert_eq!(off, o, "{mode:?} differs from off at {max_steps:?}: {what}");
        assert!(
            stats.entry_typed,
            "{mode:?} did not run `main` typed: {what}"
        );
        if mode == Native::Typed {
            assert_eq!(
                stats.owned_machine_entries, stats.owned_entries,
                "{what} ran in the typed interpreter"
            );
        }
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

/// A type that a function value takes, returns, or captures: its name, a value of it,
/// an expression of `x` and the `I64` `@` that makes another value of it, and an `I64`
/// expression of `x` that depends on all of `x`.
struct Kind {
    ty: &'static str,
    value: &'static str,
    mix: &'static str,
    size: &'static str,
}

fn kinds() -> Vec<Kind> {
    vec![
        Kind {
            ty: "I64",
            value: "7",
            mix: "x + @",
            size: "x",
        },
        Kind {
            ty: "F64",
            value: "1.5",
            mix: "x + f64_of_int(@)",
            size: "int_of_f64(x)",
        },
        Kind {
            ty: "Bool",
            value: "true",
            mix: "x == (@ % 2 == 0)",
            size: "if x { 1 } else { 2 }",
        },
        Kind {
            ty: "Text",
            value: "\"ab\"",
            mix: "x + text_of_int(@)",
            size: "text_length(x)",
        },
        Kind {
            ty: "P",
            value: "P { n: 3, t: \"p\" }",
            mix: "P { ..x, n: x.n + @ }",
            size: "x.n + text_length(x.t)",
        },
        Kind {
            ty: "List<I64>",
            value: "[1, 2]",
            mix: "list_push<I64>(x, @)",
            size: "list_length<I64>(x) + x[0]",
        },
        Kind {
            ty: "Map<Text, I64>",
            value: "map_set<Text, I64>(map_empty<Text, I64>(), \"a\", 4)",
            mix: "map_set<Text, I64>(x, text_of_int(@), @)",
            size: "map_size<Text, I64>(x) + map_get_or<Text, I64>(x, \"a\", 0)",
        },
        Kind {
            ty: "fn(I64) -> I64",
            value: "fn(v: I64) -> I64 { return v + 5 }",
            mix: "fn(v: I64) -> I64 { return x(v) + @ }",
            size: "apply(x)",
        },
    ]
}

/// `template` with each `name` that stands as a word of its own replaced by `e`, in
/// parentheses unless it is a name.
fn put(template: &str, name: u8, e: &str) -> String {
    let e = match e.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
        true => e.to_string(),
        false => format!("({e})"),
    };
    let b = template.as_bytes();
    let word = |k: usize| k < b.len() && (b[k].is_ascii_alphanumeric() || b[k] == b'_');
    let mut out = String::new();
    for (i, &ch) in b.iter().enumerate() {
        if ch == name && (i == 0 || !word(i - 1)) && !word(i + 1) {
            out.push_str(&e);
        } else {
            out.push(ch as char);
        }
    }
    out
}

const RECORD: &str = "type P = record {
  n: I64
  t: Text
}

function apply(f: fn(I64) -> I64) -> I64 {
  return f(1)
}

";

/// A program whose function values take and return `e` and capture a constant of `c`:
/// in a loop of `list_update`, with a capture moved at its last read, with a capture
/// that a nested literal captures again, in a loop of `map_update`, and in the
/// higher-order prelude functions; the captures are read again after the calls.
fn program(e: &Kind, c: &Kind) -> String {
    let et = e.ty;
    let mix = |x: &str, n: &str| put(&e.mix.replace('@', n), b'x', x);
    let esize = |x: &str| put(e.size, b'x', x);
    let csize = |x: &str| put(c.size, b'x', x);
    format!(
        "module t

{RECORD}function work(k: I64) -> I64 {{
  const c = {cv}
  var xs = [{ev}, {ev}, {ev}]
  var i = 0
  while i < 3 {{
    xs = list_update<{et}>(xs, i, fn(x: {et}) -> {et} {{
      const n = {cs} + k
      return {m1}
    }})
    i = i + 1
  }}
  const d = {cv}
  xs = list_update<{et}>(xs, 0, fn(x: {et}) -> {et} {{
    const n = {ds}
    return {m2}
  }})
  const e = {cv}
  xs = list_update<{et}>(xs, 1, fn(x: {et}) -> {et} {{
    const ys = list_map<I64, I64>([1, 2], fn(v: I64) -> I64 {{ return v + {es} }})
    return {m3}
  }})
  var m = map_empty<Text, {et}>()
  var j = 0
  while j < 3 {{
    const jj = j
    m = map_update<Text, {et}>(m, text_of_int(j % 2), {ev}, fn(x: {et}) -> {et} {{
      const n = {cs} + jj
      return {m1}
    }})
    j = j + 1
  }}
  var total = {cs} + {es}
  for x in xs {{
    total = total + {xsize}
  }}
  const got = map_get_or<Text, {et}>(m, \"0\", {ev})
  total = total + {gsize}
  const sizes = list_map<{et}, I64>(xs, fn(x: {et}) -> I64 {{ return {xsize} + {cs} }})
  total = total + list_fold<I64, I64>(sizes, 0, fn(a: I64, b: I64) -> I64 {{ return a + b }})
  const kept = list_filter<{et}>(xs, fn(x: {et}) -> Bool {{ return {xsize} > {cs} }})
  total = total + list_length<{et}>(kept)
  if list_any<{et}>(xs, fn(x: {et}) -> Bool {{ return {xsize} == {cs} }}) {{
    total = total + 1
  }}
  return total
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(work(1)))
  print(text_of_int(work(2)))
}}
",
        cv = c.value,
        ev = e.value,
        cs = csize("c"),
        ds = csize("d"),
        es = csize("e"),
        m1 = mix("x", "n"),
        m2 = mix("x", "n"),
        m3 = mix("x", "ys[1]"),
        xsize = esize("x"),
        gsize = esize("got"),
    )
}

fn workspace_of(src: &str) -> Workspace {
    workspace(&[("t.rift", src)])
}

#[test]
fn every_kind_of_parameter_and_capture_agrees_in_the_three_modes() {
    for e in kinds() {
        for c in kinds() {
            let src = program(&e, &c);
            let ws = workspace_of(&src);
            let o = agree_in_every_mode(&ws, None, &src);
            assert!(o.result.is_ok(), "{src}\n{o:?}");
        }
    }
}

#[test]
fn every_kind_of_parameter_and_capture_agrees_at_every_step_limit_from_1_to_300() {
    for e in kinds() {
        for c in kinds() {
            let src = program(&e, &c);
            let ws = workspace_of(&src);
            for limit in 1..=300 {
                agree_in_every_mode(&ws, Some(limit), &src);
            }
        }
    }
}

#[test]
fn no_capture_or_argument_leaks_at_any_step_limit() {
    for (e, c) in kinds().iter().zip(kinds().iter().rev()) {
        let src = program(e, c);
        let ws = workspace_of(&src);
        for mode in MODES {
            for limit in (1..=300).chain([100_000]) {
                no_leak(&ws, mode, Some(limit), &src);
            }
        }
    }
}

/// Errors inside a function value at `list_update` and `map_update`: an index outside a
/// list, a division by zero, and the depth limit through recursion of the function that
/// writes it, each with the trace of `off`.
const ERRORS: &str = "module t

function index(xs: List<I64>, at: I64) -> List<I64> {
  const ys = [1, 2, 3]
  return list_update<I64>(xs, 0, fn(x: I64) -> I64 {
    return x + ys[at]
  })
}

function divide(m: Map<Text, I64>, by: I64) -> Map<Text, I64> {
  return map_update<Text, I64>(m, \"a\", 1, fn(x: I64) -> I64 {
    return x / by
  })
}

function deep(n: I64) -> I64 {
  if n == 0 {
    return 0
  }
  const xs = list_update<I64>([n], 0, fn(x: I64) -> I64 {
    return x + deep(n - 1)
  })
  return xs[0]
}

function outside() -> List<I64> {
  return list_update<I64>([1], 4, fn(x: I64) -> I64 { return x })
}
";

fn error_main(body: &str) -> String {
    format!("{ERRORS}\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n")
}

#[test]
fn an_error_inside_a_function_value_has_the_same_message_and_frames_in_every_mode() {
    let cases = [
        (
            "  print(text_of_int(index([5], 1)[0]))\n  print(text_of_int(index([5], 3)[0]))",
            "index 3 is outside the list (length 3)",
            vec!["t.index", "t.index", "t.main"],
        ),
        (
            "  const m = map_set<Text, I64>(map_empty<Text, I64>(), \"a\", 6)\n  print(text_of_int(map_size<Text, I64>(divide(m, 2))))\n  print(text_of_int(map_size<Text, I64>(divide(m, 0))))",
            "division by zero",
            vec!["t.divide", "t.divide", "t.main"],
        ),
        (
            "  print(text_of_int(outside()[0]))",
            "index 4 is outside the list (length 1)",
            vec!["t.outside", "t.main"],
        ),
    ];
    for (body, message, frames) in cases {
        let src = error_main(body);
        let ws = workspace_of(&src);
        let o = agree_in_every_mode(&ws, None, &src);
        let failure = o.result.as_ref().expect_err("the run stops");
        assert!(failure.message.starts_with(message), "{failure:?}");
        assert_eq!(frame_names(&o), frames, "{src}");
        for limit in 1..=300 {
            agree_in_every_mode(&ws, Some(limit), &src);
        }
    }
}

#[test]
fn recursion_through_a_function_value_stops_at_the_same_depth_with_the_same_frames() {
    // Each level is two calls: `deep` and its function value.
    for (n, stops) in [
        (1_000, false),
        (49_000, false),
        (50_100, true),
        (1_000_000, true),
    ] {
        let src = error_main(&format!("  print(text_of_int(deep({n})))"));
        let ws = workspace_of(&src);
        let o = agree_in_every_mode(&ws, None, &src);
        assert_eq!(o.result.is_err(), stops, "deep({n}): {o:?}");
        if stops {
            let failure = o.result.as_ref().unwrap_err();
            assert!(failure.message.contains("nested"), "{failure:?}");
            assert!(failure.omitted > 0, "{failure:?}");
        }
    }
}

/// A function value that returns a `Result` through `?` inside `list_update`, and a
/// `main` that passes the `Err` on.
const TRY: &str = "module t

function parse(r: Result<I64, Text>) -> Result<I64, Text> {
  const v = r?
  return Ok(v + 1)
}

function bump(rs: List<Result<I64, Text>>, at: I64) -> List<Result<I64, Text>> {
  const tag = \"!\"
  return list_update<Result<I64, Text>>(rs, at, fn(r: Result<I64, Text>) -> Result<I64, Text> {
    const v = parse(r)?
    if v > 100 {
      return Err(tag)
    }
    return Ok(v * 2)
  })
}

function first(rs: List<Result<I64, Text>>) -> Result<I64, Text> {
  const v = rs[0]?
  const w = rs[1]?
  return Ok(v + w)
}

function main() -> Result<Unit, Text>
effects { io }
{
  const start: List<Result<I64, Text>> = [Ok(1), Err(\"no\"), Ok(60)]
  var rs = bump(start, 1)
  rs = bump(rs, 0)
  print(text_of_int(first([rs[0], rs[2]])?))
  rs = bump(rs, 2)
  print(text_of_int(first([rs[0], rs[2]])?))
  rs = bump(rs, 2)
  print(text_of_int(first([rs[0], rs[2]])?))
  return Ok(())
}
";

#[test]
fn an_err_passed_by_question_mark_inside_a_function_value_ends_the_same_way() {
    let ws = workspace_of(TRY);
    let o = agree_in_every_mode(&ws, None, TRY);
    assert_eq!(o.output, "64\n126\n");
    assert!(o.result.is_ok(), "`main` returns its `Err`: {o:?}");
    for limit in 1..=300 {
        agree_in_every_mode(&ws, Some(limit), TRY);
    }
    for mode in MODES {
        for limit in (1..=120).chain([100_000]) {
            no_leak(&ws, mode, Some(limit), "try");
        }
    }
}

/// Function values that return from inside a loop, from a `match`, and early.
const RETURNS: &str = "module t

function root(xs: List<I64>) -> List<I64> {
  return list_update<I64>(xs, 0, fn(x: I64) -> I64 {
    var i = 0
    while i < 1000 {
      if i * i >= x {
        return i
      }
      i = i + 1
    }
    return -1
  })
}

function pick(xs: List<I64>, o: Option<I64>) -> List<I64> {
  return list_update<I64>(xs, 1, fn(x: I64) -> I64 {
    match o {
      Some(v) => return v + x
      None => return 0
    }
  })
}

function early(m: Map<I64, Text>, k: I64) -> Map<I64, Text> {
  return map_update<I64, Text>(m, k, \"\", fn(t: Text) -> Text {
    if text_length(t) > 2 {
      return t
    }
    for c in [\"a\", \"b\"] {
      if c == t {
        return t + t
      }
    }
    return t + \"a\"
  })
}

function main() -> Unit
effects { io }
{
  var xs = [50, 3, 9]
  xs = root(xs)
  xs = pick(xs, Some(4))
  xs = pick(xs, None)
  print(text_of_int(xs[0] * 100 + xs[1]))
  var m = map_empty<I64, Text>()
  var i = 0
  while i < 5 {
    m = early(m, i % 2)
    i = i + 1
  }
  print(map_get_or<I64, Text>(m, 0, \"?\") + map_get_or<I64, Text>(m, 1, \"?\"))
}
";

#[test]
fn a_function_value_that_returns_in_a_loop_in_a_match_and_early_agrees() {
    let ws = workspace_of(RETURNS);
    let o = agree_in_every_mode(&ws, None, RETURNS);
    assert_eq!(o.output, "800\naaaaa\n");
    for limit in 1..=300 {
        agree_in_every_mode(&ws, Some(limit), RETURNS);
    }
    for mode in MODES {
        for limit in (1..=200).step_by(7).chain([100_000]) {
            no_leak(&ws, mode, Some(limit), "returns");
        }
    }
}

/// A program whose function value at `list_update` holds another, `depth` deep, on lists
/// of lists; the innermost calls a function that divides by `d`. Lowering puts four
/// bodies one inside another and calls the ones inside those (`MAX_INLINED` in
/// `src/tir/lower.rs`).
fn nested(depth: usize) -> String {
    let ty = |n: usize| (0..n).fold("I64".to_string(), |t, _| format!("List<{t}>"));
    // The function value of level `k`, the innermost first, takes `a{k}`.
    let mut body = "return a1 + divide(a1, d)".to_string();
    for k in 1..=depth {
        let inner = ty(k - 1);
        body = format!(
            "return list_update<{inner}>(a{}, 0, fn(a{k}: {inner}) -> {inner} {{\n  {body}\n}})",
            k + 1
        );
    }
    let outer = ty(depth);
    let value = (0..depth).fold("5".to_string(), |v, _| format!("[{v}, {v}]"));
    let first = (0..depth).fold("ys".to_string(), |v, _| format!("{v}[0]"));
    format!(
        "module t

function divide(a: I64, b: I64) -> I64 {{
  return a / b
}}

function nest(a{top}: {outer}, d: I64) -> {outer} {{
  {body}
}}

function main() -> Unit
effects {{ io }}
{{
  const ys = nest({value}, 5)
  print(text_of_int({first}))
  const zs = nest(ys, 0)
  print(text_of_int(list_length<{inner}>(zs)))
}}
",
        inner = ty(depth - 1),
        top = depth + 1,
    )
}

#[test]
fn function_values_inside_function_values_report_every_frame_at_every_depth() {
    for depth in 1..=7 {
        let src = nested(depth);
        let ws = workspace_of(&src);
        let o = agree_in_every_mode(&ws, None, &src);
        assert_eq!(o.output, "6\n", "{src}");
        let frames = frame_names(&o);
        // `divide`, then `nest` for each function value and for itself, then `main`.
        assert_eq!(frames.len(), depth + 3, "{frames:?}");
        for limit in 1..=120 {
            agree_in_every_mode(&ws, Some(limit), &src);
        }
        for mode in MODES {
            for limit in [5, 30, 60, 100_000] {
                no_leak(&ws, mode, Some(limit), &src);
            }
        }
    }
}

#[test]
fn local_calls_and_list_callbacks_keep_the_original_capture_and_stop_locations() {
    for (body, stops) in [
        (
            r#"
  var xs = [2, 3, 5]
  const before = xs
  const offset = 10
  const read = fn(i: I64) -> I64 { return before[i] + offset }
  xs = list_set<I64>(xs, 1, 99)
  var sum = 0
  for i in [0, 1, 2] {
    if i == 1 { sum = sum + read(i) }
    else { sum = sum + read(0) }
  }
  print(text_of_int(sum + xs[1] + read(2)))
"#,
            false,
        ),
        (
            r#"
  const yes = true
  const ratio = 2.5
  const multiply = fn(x: F64, up: Bool) -> F64 {
    if yes && up { return ratio * x }
    return x / ratio
  }
  print(text_of_f64(multiply(5.0, true) + multiply(10.0, false)))
"#,
            false,
        ),
        (
            r#"
  const names = ["東京","Paris"]
  const label = fn(name: Text) -> Text { return names[0] + name }
  for name in names { print(label(name)) }
  print(label("end"))
"#,
            false,
        ),
        (
            r#"
  const numbers = [10,20]
  const at = fn(i: I64) -> I64 { return numbers[i] }
  for i in [1, 0, 2] { print(text_of_int(at(i))) }
"#,
            true,
        ),
        (
            r#"
  const weights = [4,0]
  const divide = fn(i: I64) -> I64 { return 48 / weights[i] }
  print(text_of_int(divide(0)))
  print(text_of_int(divide(1)))
"#,
            true,
        ),
        (
            r#"
  const table = [4,1,2,3,0]
  const mask = [false,true,true,false,true]
  const delta = 1
  const indices = list_filter<I64>(table, fn(i: I64) -> Bool { return mask[i] })
  const ys = list_map<I64,I64>(indices, fn(i: I64) -> I64 { return table[i] + delta })
  const counts = [7,11,13,17,19]
  const sum = list_fold<I64,I64>(ys, 0, fn(a: I64, x: I64) -> I64 { return a + counts[x] })
  print(text_of_int(sum))
"#,
            false,
        ),
        (
            r#"
  const table = [1,0]
  const a = list_any<I64>([1,0,3], fn(i: I64) -> Bool { return table[i] == 1 })
  const b = list_all<I64>([0,1,3], fn(i: I64) -> Bool { return table[i] == 1 })
  const c = list_find<I64>([1,0,3], fn(i: I64) -> Bool { return table[i] == 1 })
  if a && !b { print(text_of_int(option_unwrap_or<I64>(c, -1))) }
"#,
            false,
        ),
        (
            r#"
  const table = [true, true]
  const b = list_all<I64>([1,0,2], fn(i: I64) -> Bool { return table[i] })
  if b { print("unexpected") }
"#,
            true,
        ),
        (
            r#"
  const table = ["ignored"]
  const out = list_map<I64,I64>([], fn(i: I64) -> I64 { return text_length(table[i]) })
  print(text_of_int(list_length<I64>(out)))
"#,
            false,
        ),
    ] {
        let src = format!("module t\nfunction main() -> Unit effects {{ io }} {{\n{body}\n}}\n");
        let ws = workspace_of(&src);
        let full = agree_in_every_mode(&ws, None, body);
        assert_eq!(full.result.is_err(), stops, "{body} {full:?}");
        for limit in 0..=full.steps {
            agree_in_every_mode(&ws, Some(limit), body);
            no_leak(&ws, Native::Typed, Some(limit), body);
        }
    }
}

#[test]
fn a_direct_local_call_still_counts_toward_the_nesting_limit() {
    for (n, stops) in [(1_000, false), (50_100, true)] {
        let src = format!(
            r#"module t
function visit(n: I64) -> I64 {{
  if n == 0 {{ return 7 }}
  const next = fn(x: I64) -> I64 {{ return visit(x - 1) }}
  return next(n)
}}
function main() -> Unit effects {{ io }} {{
  print(text_of_int(visit({n})))
}}
"#
        );
        let ws = workspace_of(&src);
        let result = agree_in_every_mode(&ws, None, "recursive local call");
        assert_eq!(result.result.is_err(), stops);
        if let Err(error) = result.result {
            assert!(error.message.contains("nested"));
            assert!(error.omitted > 0);
        }
    }
}

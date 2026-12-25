//! Moving a list or map out of a record field when the statement replaces the record.
//! The speed tests count the bytes a run allocates, which a copy on every pass makes grow
//! with the square of the passes. The other tests are cases where a wrong rule would
//! print a different answer.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::Modes;
use common::*;
use rift::host::LiveHost;
use rift::vm::{self, Limits, Native};

const HOLDER: &str = "type Holder = record {\n  items: List<I64>\n  count: I64\n}\n\n";

fn run(src: &str) -> Result<String, String> {
    let ws = build(&[("t.rift", src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "the program has errors: {errors:#?}");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let main = ws.lookup("t", "main").unwrap();
    let r = vm::run(&ws, main, Vec::new(), &mut host, Limits::default());
    drop(host);
    let text = String::from_utf8(out).unwrap();
    r.map(|_| text).map_err(|t| t.message)
}

/// A program with `Holder`, the extra definitions, and a `main` with this body.
fn program(extra: &str, body: &str) -> String {
    format!(
        "module t\n\n{HOLDER}{extra}function main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n"
    )
}

/// Runs the program `make` writes for `n` passes, with the output it expects, at two
/// sizes, and checks that the bytes the run allocates grow in proportion to the passes.
/// A copy on each pass allocates the whole list or map again, so the bytes would grow
/// with the square of the passes.
fn in_place(make: impl Fn(u64) -> (String, String)) {
    assert_linear("bytes allocated", 50_000, |n| {
        let (src, expected) = make(n);
        let (out, bytes) = counting::allocated_by(|| run(&src).unwrap());
        assert_eq!(out, expected);
        bytes
    });
}

#[test]
fn a_list_field_changes_in_place_when_the_update_copies_the_rest() {
    in_place(|n| {
        let src = program(
            "",
            &format!(
                r#"  var h = Holder {{ items: [], count: 0 }}
  var i = 0
  while i < {n} {{
    h = Holder {{ ..h, items: list_push<I64>(h.items, i) }}
    i = i + 1
  }}
  print(text_of_int(list_length<I64>(h.items)))"#
            ),
        );
        (src, format!("{n}\n"))
    });
}

#[test]
fn a_list_field_changes_in_place_when_every_field_is_written() {
    in_place(|n| {
        let src = program(
            "",
            &format!(
                r#"  var h = Holder {{ items: [], count: 0 }}
  var i = 0
  while i < {n} {{
    h = Holder {{ items: list_push<I64>(h.items, i), count: h.count + 1 }}
    i = i + 1
  }}
  print(text_of_int(list_length<I64>(h.items)) + " " + text_of_int(h.count))"#
            ),
        );
        (src, format!("{n} {n}\n"))
    });
}

#[test]
fn a_list_field_changes_in_place_through_a_helper_function() {
    in_place(|n| {
        let src = program(
            "function add(h: Holder, i: I64) -> Holder {\n  return Holder { ..h, items: list_push<I64>(h.items, i) }\n}\n\n",
            &format!(
                r#"  var h = Holder {{ items: [], count: 0 }}
  var i = 0
  while i < {n} {{
    h = add(h, i)
    i = i + 1
  }}
  print(text_of_int(list_length<I64>(h.items)))"#
            ),
        );
        (src, format!("{n}\n"))
    });
}

#[test]
fn a_map_field_changes_in_place_when_the_update_copies_the_rest() {
    in_place(|n| {
        let src = program(
            "type Book = record {\n  entries: Map<I64, I64>\n  count: I64\n}\n\n",
            &format!(
                r#"  var b = Book {{ entries: map_empty<I64, I64>(), count: 0 }}
  var i = 0
  while i < {n} {{
    b = Book {{ ..b, entries: map_set<I64, I64>(b.entries, i, i) }}
    i = i + 1
  }}
  print(text_of_int(map_size<I64, I64>(b.entries)))"#
            ),
        );
        (src, format!("{n}\n"))
    });
}

#[test]
fn an_alias_made_before_the_update_sees_the_old_list() {
    let out = run(&program(
        "",
        r#"  var h = Holder { items: [1, 2], count: 0 }
  const old = h
  h = Holder { ..h, items: list_push<I64>(h.items, 1) }
  print(text_of_int(list_length<I64>(old.items)) + " " + text_of_int(list_length<I64>(h.items)))"#,
    ))
    .unwrap();
    assert_eq!(out, "2 3\n");
}

#[test]
fn an_alias_of_the_list_itself_keeps_its_value() {
    let out = run(&program(
        "",
        r#"  var h = Holder { items: [1, 2], count: 0 }
  const xs = h.items
  h = Holder { ..h, items: list_push<I64>(h.items, 1) }
  print(text_of_int(list_length<I64>(xs)) + " " + text_of_int(list_length<I64>(h.items)))"#,
    ))
    .unwrap();
    assert_eq!(out, "2 3\n");
}

#[test]
fn a_variable_read_after_the_statement_keeps_its_list() {
    let out = run(&program(
        "",
        r#"  const h = Holder { items: [1, 2], count: 0 }
  const bigger = Holder { ..h, items: list_push<I64>(h.items, 1) }
  print(text_of_int(list_length<I64>(h.items)) + " " + text_of_int(list_length<I64>(bigger.items)))"#,
    ))
    .unwrap();
    assert_eq!(out, "2 3\n");
}

#[test]
fn the_same_field_read_twice_in_one_statement_gives_both_reads_the_list() {
    let out = run(&program(
        "",
        r#"  var h = Holder { items: [1, 2], count: 0 }
  h = Holder { ..h, items: list_concat<I64>(list_push<I64>(h.items, 1), h.items) }
  print(text_join(list_map<I64, Text>(h.items, text_of_int), ","))"#,
    ))
    .unwrap();
    assert_eq!(out, "1,2,1,1,2\n");
}

#[test]
fn a_list_field_changes_in_place_when_an_earlier_read_only_looks_at_it() {
    in_place(|n| {
        let src = program(
            "",
            &format!(
                r#"  var h = Holder {{ items: [], count: 0 }}
  var i = 0
  while i < {n} {{
    h = Holder {{ ..h, count: h.count + list_length<I64>(h.items) % 2, items: list_push<I64>(h.items, i) }}
    i = i + 1
  }}
  print(text_of_int(list_length<I64>(h.items)) + " " + text_of_int(h.count))"#
            ),
        );
        (src, format!("{n} {}\n", n / 2))
    });
}

#[test]
fn every_read_of_a_field_before_the_last_one_keeps_its_list() {
    let source = r#"module t

type Box = record {
  xs: List<I64>
  n: I64
  f: fn(List<I64>, List<I64>) -> List<I64>
}

type Chain = record { next: fn(List<I64>) -> List<I64>, n: I64 }

function show(xs: List<I64>) -> Text {
  return "[" + text_join(list_map<I64, Text>(xs, text_of_int), " ") + "]"
}

function both(a: List<I64>, b: List<I64>) -> List<I64> {
  return list_concat<I64>(a, list_push<I64>(b, -1))
}

/// The function value is a field too, and it is read before its arguments.
function wrap(f: fn(List<I64>) -> List<I64>, xs: List<I64>) -> fn(List<I64>) -> List<I64> {
  return fn(ys: List<I64>) -> List<I64> { return list_concat<I64>(f(ys), xs) }
}

function main() -> Unit
effects { io }
{
  var b = Box { xs: [1, 2], n: 0, f: both }
  const first = b
  for i in list_range(0, 4) {
    b = Box { ..b, n: list_length<I64>(list_push<I64>(b.xs, i)) * 10 + b.xs[0], xs: list_push<I64>(b.xs, i) }
    b = Box { ..b, xs: list_concat<I64>([list_length<I64>(b.xs)], list_set<I64>(b.xs, 0, b.n)) }
    b = Box { ..b, xs: b.f(list_push<I64>(b.xs, i), b.xs) }
    print(show(b.xs) + " " + text_of_int(b.n))
  }
  print(show(first.xs))
  var c = Chain { next: fn(xs: List<I64>) -> List<I64> { return list_push<I64>(xs, 5) }, n: 0 }
  for i in list_range(0, 3) {
    c = Chain { ..c, next: wrap(c.next, c.next([i])) }
  }
  print(show(c.next([])))
}
"#;
    let ws = build(&[("t.rift", source)]);
    for new in [Native::Tir, Native::Typed] {
        let modes = Modes {
            base: Native::Off,
            new,
        };
        let out = modes::agree_ws(modes, &ws, None, "reads of one field");
        assert!(out.result.is_ok(), "{:?}", out.result);
    }
}

#[test]
fn an_update_that_does_not_write_the_field_keeps_the_list() {
    let out = run(&program(
        "",
        r#"  var h = Holder { items: [1, 2], count: 0 }
  const n = list_length<I64>(list_push<I64>(h.items, 1))
  h = Holder { ..h, count: list_length<I64>(list_push<I64>(h.items, 1)) }
  print(text_of_int(n) + " " + text_of_int(h.count) + " " + text_of_int(list_length<I64>(h.items)))"#,
    ))
    .unwrap();
    assert_eq!(out, "3 3 2\n");
}

#[test]
fn a_function_value_in_the_statement_that_captures_the_variable_sees_it() {
    let out = run(&program(
        "",
        r#"  const h = Holder { items: [1, 2], count: 10 }
  const g = Holder { ..h, items: list_map<I64, I64>(list_push<I64>(h.items, 1), fn(x: I64) -> I64 { return x + h.count }) }
  print(text_join(list_map<I64, Text>(g.items, text_of_int), ","))
  print(text_join(list_map<I64, Text>(h.items, text_of_int), ","))"#,
    ))
    .unwrap();
    assert_eq!(out, "11,12,11\n1,2\n");
}

#[test]
fn a_conditional_read_of_the_field_leaves_the_list_in_place() {
    let out = run(&program(
        "function step(h: Holder, c: Bool) -> Holder {\n  return Holder { ..h, items: if c { list_push<I64>(h.items, 1) } else { h.items } }\n}\n\n",
        r#"  const h = Holder { items: [1, 2], count: 0 }
  const a = step(h, true)
  const b = step(h, false)
  print(text_of_int(list_length<I64>(h.items)) + " " + text_of_int(list_length<I64>(a.items)) + " " + text_of_int(list_length<I64>(b.items)))
  var g = Holder { items: [1, 2], count: 0 }
  g = Holder { ..g, items: if g.count == 0 { list_push<I64>(g.items, 1) } else { g.items } }
  print(text_of_int(list_length<I64>(g.items)))"#,
    ))
    .unwrap();
    assert_eq!(out, "2 3 2\n3\n");
}

#[test]
fn a_parameter_read_by_ensures_keeps_its_list() {
    let out = run(&program(
        "function grow(h: Holder) -> Holder\nensures list_length<I64>(h.items) + 1 == list_length<I64>(result.items)\n{\n  return Holder { ..h, items: list_push<I64>(h.items, 1) }\n}\n\n",
        r#"  const h = Holder { items: [1, 2], count: 0 }
  const g = grow(h)
  print(text_of_int(list_length<I64>(h.items)) + " " + text_of_int(list_length<I64>(g.items)))"#,
    ))
    .unwrap();
    assert_eq!(out, "2 3\n");
}

#[test]
fn a_run_time_error_after_the_field_read_stops_the_program() {
    let err = run(&program(
        "",
        r#"  var h = Holder { items: [1, 2], count: 0 }
  const zero = 0
  h = Holder { ..h, items: list_push<I64>(h.items, 1), count: 1 / zero }
  print(text_of_int(list_length<I64>(h.items)))"#,
    ))
    .unwrap_err();
    assert_eq!(err, "division by zero");
}

#[test]
fn a_record_shared_through_a_list_keeps_its_list() {
    let out = run(&program(
        "",
        r#"  var h = Holder { items: [1, 2], count: 0 }
  const all = [h]
  h = Holder { ..h, items: list_push<I64>(h.items, 1) }
  print(text_of_int(list_length<I64>(all[0].items)) + " " + text_of_int(list_length<I64>(h.items)))"#,
    ))
    .unwrap();
    assert_eq!(out, "2 3\n");
}

#[test]
fn the_last_read_of_a_record_still_releases_its_other_fields() {
    in_place(|n| {
        let src = format!(
            "module t\n\ntype Pair = record {{\n  items: List<I64>\n  other: List<I64>\n}}\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n  var o = list_range(0, 0)\n  var total = 0\n  for i in list_range(0, {n}) {{\n    const h = Pair {{ items: [1], other: o }}\n    var p = h.other\n    const xs = list_push<I64>(h.items, 2)\n    p = list_push<I64>(p, i)\n    total = total + list_length<I64>(xs)\n    o = p\n  }}\n  print(text_of_int(list_length<I64>(o) + total))\n}}\n"
        );
        (src, format!("{}\n", 3 * n))
    });
}

#[test]
fn a_record_with_one_list_field_changes_in_place() {
    in_place(|n| {
        let src = program(
            "type Bag = record {\n  items: List<I64>\n}\n\n",
            &format!(
                r#"  var b = Bag {{ items: [] }}
  var i = 0
  while i < {n} {{
    b = Bag {{ items: list_push<I64>(b.items, i) }}
    i = i + 1
  }}
  print(text_of_int(list_length<I64>(b.items)))"#
            ),
        );
        (src, format!("{n}\n"))
    });
}

#[test]
fn match_arms_can_extend_the_only_list_without_copying_it() {
    for update in [
        "match Some(items) {
      None => { return }
      Some(xs) => { items = list_push<I64>(xs, i) }
    }",
        "items = match Some(items) {
      None => []
      Some(xs) => list_push<I64>(xs, i)
    }",
    ] {
        in_place(|n| {
            let src = program(
                "",
                &format!(
                    r#"  var items: List<I64> = []
  var i = 0
  while i < {n} {{
    {update}
    i = i + 1
  }}
  print(text_of_int(list_length<I64>(items)))"#
                ),
            );
            (src, format!("{n}\n"))
        });
    }
}

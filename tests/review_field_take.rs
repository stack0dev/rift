//! Moving a list or map out of a record field when the statement replaces the record.
//! The speed tests loop long enough that a copy on every pass takes minutes. The other
//! tests are cases where a wrong rule would print a different answer.

mod common;

use common::*;
use rift::host::LiveHost;
use rift::vm::{self, Limits};
use std::time::{Duration, Instant};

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

/// Runs the program and checks the output and that it finished within 10 seconds.
fn fast(src: &str, expected: &str) {
    let start = Instant::now();
    let out = run(src).unwrap();
    assert_eq!(out, expected);
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "the run took {:?}",
        start.elapsed()
    );
}

#[test]
fn a_list_field_changes_in_place_when_the_update_copies_the_rest() {
    fast(
        &program(
            "",
            r#"  var h = Holder { items: [], count: 0 }
  var i = 0
  while i < 300000 {
    h = Holder { ..h, items: list_push<I64>(h.items, i) }
    i = i + 1
  }
  print(text_of_int(list_length<I64>(h.items)))"#,
        ),
        "300000\n",
    );
}

#[test]
fn a_list_field_changes_in_place_when_every_field_is_written() {
    fast(
        &program(
            "",
            r#"  var h = Holder { items: [], count: 0 }
  var i = 0
  while i < 300000 {
    h = Holder { items: list_push<I64>(h.items, i), count: h.count + 1 }
    i = i + 1
  }
  print(text_of_int(list_length<I64>(h.items)) + " " + text_of_int(h.count))"#,
        ),
        "300000 300000\n",
    );
}

#[test]
fn a_list_field_changes_in_place_through_a_helper_function() {
    fast(
        &program(
            "function add(h: Holder, i: I64) -> Holder {\n  return Holder { ..h, items: list_push<I64>(h.items, i) }\n}\n\n",
            r#"  var h = Holder { items: [], count: 0 }
  var i = 0
  while i < 300000 {
    h = add(h, i)
    i = i + 1
  }
  print(text_of_int(list_length<I64>(h.items)))"#,
        ),
        "300000\n",
    );
}

#[test]
fn a_map_field_changes_in_place_when_the_update_copies_the_rest() {
    fast(
        &program(
            "type Book = record {\n  entries: Map<I64, I64>\n  count: I64\n}\n\n",
            r#"  var b = Book { entries: map_empty<I64, I64>(), count: 0 }
  var i = 0
  while i < 300000 {
    b = Book { ..b, entries: map_set<I64, I64>(b.entries, i, i) }
    i = i + 1
  }
  print(text_of_int(map_size<I64, I64>(b.entries)))"#,
        ),
        "300000\n",
    );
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
    let src = "module t\n\ntype Pair = record {\n  items: List<I64>\n  other: List<I64>\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  var o = list_range(0, 0)\n  var total = 0\n  for i in list_range(0, 300000) {\n    const h = Pair { items: [1], other: o }\n    var p = h.other\n    const xs = list_push<I64>(h.items, 2)\n    p = list_push<I64>(p, i)\n    total = total + list_length<I64>(xs)\n    o = p\n  }\n  print(text_of_int(list_length<I64>(o) + total))\n}\n";
    fast(src, "900000\n");
}

#[test]
fn a_record_with_one_list_field_changes_in_place() {
    fast(
        &program(
            "type Bag = record {\n  items: List<I64>\n}\n\n",
            r#"  var b = Bag { items: [] }
  var i = 0
  while i < 300000 {
    b = Bag { items: list_push<I64>(b.items, i) }
    i = i + 1
  }
  print(text_of_int(list_length<I64>(b.items)))"#,
        ),
        "300000\n",
    );
}

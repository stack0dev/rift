//! Moving a variable's value out at its last read. A read moved out too early leaves
//! `Unit` in the slot, and the next read panics in the VM, so each test reads the
//! variable again on a path the analysis must see.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::*;
use rift::host::LiveHost;
use rift::vm::{self, Limits};

fn run(src: &str) -> String {
    let ws = build(&[("t.rift", src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "the program has errors: {errors:#?}");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let main = ws.lookup("t", "main").unwrap();
    vm::run(&ws, main, Vec::new(), &mut host, Limits::default()).unwrap();
    drop(host);
    String::from_utf8(out).unwrap()
}

fn main_body(body: &str) -> String {
    format!("module t\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n")
}

#[test]
fn a_read_in_a_loop_is_not_the_last_when_the_loop_repeats() {
    let out = run(&main_body(
        r#"  const items = [1, 2, 3]
  var total = 0
  var i = 0
  while i < 3 {
    total = total + list_length<I64>(items)
    i = i + 1
  }
  for _ in [0, 0] {
    total = total + items[0]
  }
  print(text_of_int(total))"#,
    ));
    assert_eq!(out, "11\n");
}

#[test]
fn continue_and_break_paths_keep_variables_live() {
    let out = run(&main_body(
        r#"  const names = ["a", "b"]
  var seen: List<Text> = []
  var i = 0
  while true {
    i = i + 1
    if i == 1 {
      seen = list_push<Text>(seen, names[0])
      continue
    }
    if i > 3 {
      break
    }
    seen = list_push<Text>(seen, names[1])
  }
  print(text_join(seen, ","))
  print(names[0])"#,
    ));
    assert_eq!(out, "a,b,b\na\n");
}

#[test]
fn a_variable_read_after_a_match_or_if_stays_live_in_every_branch() {
    let out = run(&main_body(
        r#"  const items = [5, 6]
  const pick: Option<I64> = Some(1)
  match pick {
    Some(i) => print(text_of_int(items[i]))
    None => print("none")
  }
  if list_length<I64>(items) > 1 {
    print("long")
  } else {
    print(text_of_int(items[0]))
  }
  print(text_of_int(items[0]))"#,
    ));
    assert_eq!(out, "6\nlong\n5\n");
}

#[test]
fn ensures_can_read_a_parameter_after_its_last_body_read() {
    let src = "module t\n\nfunction grow(items: List<I64>) -> List<I64>\nensures list_length<I64>(result) == list_length<I64>(items) + 1\n{\n  return list_push<I64>(items, 0)\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_int(list_length<I64>(grow([1, 2]))))\n}\n";
    assert_eq!(run(src), "3\n");
}

#[test]
fn short_circuit_operands_and_reused_names() {
    let out = run(&main_body(
        r#"  const items = [1]
  if false && list_length<I64>(items) == 1 {
    print("never")
  }
  print(text_of_int(items[0]))
  for x in [[1], [2, 3]] {
    print(text_of_int(list_length<I64>(x)))
  }
  for x in [[4]] {
    print(text_of_int(x[0]))
  }"#,
    ));
    assert_eq!(out, "1\n1\n2\n4\n");
}

#[test]
fn a_moved_parameter_changes_in_place() {
    // `add` holds the only reference after main moves `items` into it, so each push
    // is in place: a million pushes through a helper stay linear.
    // A copy on each push allocates the list again: the bytes grow with the square of the
    // pushes.
    assert_linear("bytes allocated", 250_000, |n| {
        let src = format!(
            "module t\n\nfunction add(items: List<I64>, n: I64) -> List<I64> {{\n  return list_push<I64>(items, n + list_length<I64>(items) - list_length<I64>(items))\n}}\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n  var items: List<I64> = []\n  var i = 0\n  while i < {n} {{\n    items = add(items, i)\n    i = i + 1\n  }}\n  print(text_of_int(list_length<I64>(items)))\n}}\n"
        );
        let (out, bytes) = counting::allocated_by(|| run(&src));
        assert_eq!(out, format!("{n}\n"));
        bytes
    });
}

#[test]
fn deeply_nested_loops_compile_quickly() {
    // Each loop settles from its previous result, so 12 nested loops do not take
    // 3^12 passes.
    let depth = 12;
    let mut body = String::from("  var x = [0]\n");
    for d in 0..depth {
        body.push_str(&format!(
            "{}while list_length<I64>(x) < {} {{\n",
            "  ".repeat(d + 1),
            d + 2
        ));
    }
    body.push_str(&format!(
        "{}x = list_push<I64>(x, 0)\n",
        "  ".repeat(depth + 1)
    ));
    for d in (0..depth).rev() {
        body.push_str(&format!("{}}}\n", "  ".repeat(d + 1)));
    }
    body.push_str("  print(text_of_int(list_length<I64>(x)))");
    let src = main_body(&body);
    assert_eq!(run(&src), "13\n");
    let visits = statements_visited(&build(&[("t.rift", &src)]), "t", "main");
    eprintln!("{visits} statements visited");
    // The analysis visits the 15 statements 93 times. A loop that made a second pass
    // while the loop around it is still settling would double the visits at each of the
    // 12 levels, to over 8,000.
    assert!(visits < 1_000, "{visits} statements visited");
}

#[test]
fn early_returns_preserve_all_fields_of_an_inout_record() {
    let out = run(r#"module t
type State = record { items: List<I64>, count: I64 }

function append(items: List<I64>, fail: Bool) -> Result<List<I64>, Text> {
  if fail { return Err("append") }
  return Ok(list_push<I64>(items, 8))
}

function update(inout st: State, mode: I64) -> Result<Unit, Text> {
  if mode == 0 {
    st = State { ..st, items: append(st.items, true)?, count: st.count + 1 }
  } else {
    st = State {
      ..st,
      items: list_push<I64>(st.items, 8),
      count: if mode == 1 { return Err("count") } else { 11 }
    }
  }
  return Ok(())
}

function maybe(inout st: State, count: Option<I64>) -> Option<I64> {
  st = State { ..st, items: list_push<I64>(st.items, 13), count: count? }
  return Some(st.count)
}

function main() -> Unit effects { io } {
  var st = State { items: [3, 5], count: 10 }
  for mode in [0, 1, 2] {
    match update(inout st, mode) {
      Err(e) => print(e)
      Ok(_) => print("ok")
    }
    print(text_of_int(list_length<I64>(st.items)) + "/" + text_of_int(st.count))
  }
  match maybe(inout st, None) {
    None => print(if st.items == [3, 5, 8] && st.count == 11 { "kept" } else { "changed" })
    Some(_) => print("unexpected")
  }
}
"#);
    assert_eq!(out, "append\n2/10\ncount\n2/10\nok\n3/11\nkept\n");
}

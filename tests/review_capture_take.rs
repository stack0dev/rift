//! Moving a variable into a function value when the capture is its last read. A capture
//! moved too early leaves `Unit` in the slot, so the value tests read the variable again
//! on a path the analysis must see.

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

fn program(extra: &str, body: &str) -> String {
    format!("module t\n\n{extra}function main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n")
}

/// Runs the program `make` writes for `n` passes, with the output it expects, at two
/// sizes, and checks that the bytes the run allocates grow in proportion to the passes.
/// A copy on each pass allocates the whole list or map again, so the bytes would grow
/// with the square of the passes.
fn in_place(make: impl Fn(u64) -> (String, String)) {
    assert_linear("bytes allocated", 50_000, |n| {
        let (src, expected) = make(n);
        let (out, bytes) = counting::allocated_by(|| run(&src));
        assert_eq!(out, expected);
        bytes
    });
}

#[test]
fn a_list_changes_in_place_when_its_last_read_is_a_capture() {
    in_place(|n| {
        let src = program(
            "",
            &format!(
                r#"  var items: List<I64> = []
  var total = 0
  var i = 0
  while i < {n} {{
    const held = items
    const f = fn(x: I64) -> I64 {{
      return x + list_length<I64>(held)
    }}
    total = total + f(i)
    items = list_push<I64>(items, i)
    i = i + 1
  }}
  print(text_of_int(total))"#
            ),
        );
        (src, format!("{}\n", n * (n - 1)))
    });
}

#[test]
fn a_map_changes_in_place_when_its_last_read_is_a_capture() {
    in_place(|n| {
        let src = program(
            "",
            &format!(
                r#"  var m: Map<I64, I64> = map_empty<I64, I64>()
  var total = 0
  var i = 0
  while i < {n} {{
    const held = m
    const f = fn(x: I64) -> I64 {{
      return x + map_size<I64, I64>(held)
    }}
    total = total + f(i)
    m = map_set<I64, I64>(m, i, i)
    i = i + 1
  }}
  print(text_of_int(total))"#
            ),
        );
        (src, format!("{}\n", n * (n - 1)))
    });
}

#[test]
fn a_constant_captured_and_then_read_still_holds_its_value() {
    let out = run(&program(
        "",
        r#"  const held = [1, 2, 3]
  const f = fn(x: I64) -> I64 {
    return x + list_length<I64>(held)
  }
  print(text_of_int(list_length<I64>(held)))
  print(text_of_int(f(10)))"#,
    ));
    assert_eq!(out, "3\n13\n");
}

#[test]
fn two_function_values_can_capture_the_same_constant() {
    let out = run(&program(
        "",
        r#"  const held = [1, 2, 3]
  const f = fn(x: I64) -> I64 {
    return x + list_length<I64>(held)
  }
  const g = fn(x: I64) -> I64 {
    return x * list_length<I64>(held)
  }
  print(text_of_int(f(10)))
  print(text_of_int(g(10)))"#,
    ));
    assert_eq!(out, "13\n30\n");
}

#[test]
fn function_values_made_in_a_loop_keep_a_constant_declared_before_the_loop() {
    let out = run(&program(
        "",
        r#"  const held = [1, 2, 3]
  var fs: List<fn() -> I64> = []
  for i in list_range(0, 3) {
    fs = list_push<fn() -> I64>(fs, fn() -> I64 {
      return i * 10 + list_length<I64>(held)
    })
  }
  for f in fs {
    print(text_of_int(f()))
  }"#,
    ));
    assert_eq!(out, "3\n13\n23\n");
}

#[test]
fn a_parameter_that_ensures_reads_can_be_captured() {
    let out = run(&program(
        "function make(items: List<I64>) -> fn() -> I64\nensures list_length<I64>(items) == 3\n{\n  return fn() -> I64 {\n    return list_length<I64>(items) + 100\n  }\n}\n\nfunction call(items: List<I64>) -> I64\nensures list_length<I64>(items) == 3\n{\n  const f = fn() -> I64 {\n    return items[0]\n  }\n  return f()\n}\n\n",
        r#"  const g = make([4, 5, 6])
  print(text_of_int(g()))
  print(text_of_int(call([7, 8, 9])))"#,
    ));
    assert_eq!(out, "103\n7\n");
}

#[test]
fn a_function_value_that_captures_a_list_can_be_captured_by_another() {
    let out = run(&program(
        "",
        r#"  const held = [1, 2, 3]
  const inner = fn() -> I64 {
    return list_length<I64>(held)
  }
  const outer = fn() -> I64 {
    return inner() + 1
  }
  print(text_of_int(outer()))
  print(text_of_int(outer()))"#,
    ));
    assert_eq!(out, "4\n4\n");
}

fn if_value_program(c: &str, read_after: bool) -> String {
    let after = if read_after {
        "\n  print(text_of_int(list_length<I64>(held)))"
    } else {
        ""
    };
    program(
        "",
        &format!(
            r#"  const held = [1, 2, 3]
  const c = {c}
  const f = if c {{
    fn(x: I64) -> I64 {{
      return x + list_length<I64>(held)
    }}
  }} else {{
    fn(x: I64) -> I64 {{
      return x
    }}
  }}
  print(text_of_int(f(10))){after}"#
        ),
    )
}

#[test]
fn a_capture_in_an_if_value_arm_keeps_the_list_when_it_is_read_later() {
    assert_eq!(run(&if_value_program("true", true)), "13\n3\n");
    assert_eq!(run(&if_value_program("false", true)), "10\n3\n");
}

#[test]
fn a_capture_in_an_if_value_arm_works_when_it_is_not_read_later() {
    assert_eq!(run(&if_value_program("true", false)), "13\n");
    assert_eq!(run(&if_value_program("false", false)), "10\n");
}

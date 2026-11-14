//! `if` expressions and record updates (`Item { ..item, name: n }`).

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::*;
use rift::host::LiveHost;
use rift::vm::{self, Limits};

fn module(items: &str) -> String {
    format!("module t\n\n{items}")
}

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

fn codes(items: &str) -> Vec<String> {
    let ws = build(&[("t.rift", &module(items))]);
    diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .map(|d| d.code.to_string())
        .collect()
}

const TASK: &str = "type Task = record {\n  text: Text\n  done: Bool\n  tags: List<Text>\n}\n\n";

#[test]
fn if_expressions_choose_a_value() {
    let src = module(
        "function sign(n: I64) -> Text {\n  return if n < 0 { \"-\" } else if n == 0 { \"0\" } else { \"+\" }\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  print(sign(-3) + sign(0) + sign(9))\n  const small: Option<I64> = if sign(1) == \"+\" { Some(1) } else { None }\n  match small {\n    Some(n) => print(text_of_int(n))\n    None => print(\"none\")\n  }\n  const total = 10 + (if true {\n    5\n  } else {\n    6\n  })\n  print(text_of_int(total))\n}\n",
    );
    assert_eq!(run(&src).unwrap(), "-0+\n1\n15\n");
}

#[test]
fn only_the_chosen_branch_runs() {
    let src = module(
        "function main() -> Unit\neffects { io }\n{\n  const zero = 0\n  const n = if zero == 0 { 1 } else { 10 / zero }\n  print(text_of_int(n))\n}\n",
    );
    assert_eq!(run(&src).unwrap(), "1\n");
}

#[test]
fn if_expression_errors() {
    // Both branches have one type.
    assert_eq!(
        codes("function f(b: Bool) -> I64 {\n  return if b { 1 } else { \"x\" }\n}\n"),
        ["TYP001"]
    );
    // The condition is a Bool.
    assert_eq!(
        codes("function f() -> I64 {\n  return if 1 { 1 } else { 2 }\n}\n"),
        ["TYP001"]
    );
    // `else` is required.
    assert_eq!(
        codes("function f(b: Bool) -> I64 {\n  return if b { 1 }\n}\n"),
        ["SYN001"]
    );
    // A branch may hold statements before its value (plan 092: this was `SYN001`).
    assert_eq!(
        codes("function f(b: Bool) -> I64 {\n  return if b { const x = 1\n x } else { 2 }\n}\n"),
        Vec::<&str>::new()
    );
}

#[test]
fn record_updates_copy_and_change_fields() {
    let src = module(&format!(
        "{TASK}function main() -> Unit\neffects {{ io }}\n{{\n  const t = Task {{ text: \"write\", done: false, tags: [\"a\"] }}\n  const done = Task {{ ..t, done: true }}\n  const renamed = Task {{ ..done, text: \"read\", tags: list_push<Text>(t.tags, \"b\") }}\n  print(t.text + \" \" + (if t.done {{ \"x\" }} else {{ \"-\" }}))\n  print(done.text + \" \" + (if done.done {{ \"x\" }} else {{ \"-\" }}))\n  print(renamed.text + \" \" + text_join(renamed.tags, \",\") + \" \" + text_join(t.tags, \",\"))\n}}\n"
    ));
    assert_eq!(run(&src).unwrap(), "write -\nwrite x\nread a,b a\n");
}

#[test]
fn the_record_to_copy_is_evaluated_before_the_fields() {
    let src = module(&format!(
        "{TASK}function pick(n: I64) -> Task {{\n  const _ = 1 / n\n  return Task {{ text: \"\", done: false, tags: [] }}\n}}\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n  const zero = 0\n  const t = Task {{ ..pick(zero), text: text_of_int(1 % zero) }}\n  print(t.text)\n}}\n"
    ));
    let err = run(&src).unwrap_err();
    assert_eq!(err, "division by zero");
    // `pick` traps first: the call stack names it.
    let ws = build(&[("t.rift", &src)]);
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let main = ws.lookup("t", "main").unwrap();
    let trap = vm::run(&ws, main, Vec::new(), &mut host, Limits::default()).unwrap_err();
    assert_eq!(ws.qualified_name(trap.frames[0].0), "t.pick");
}

#[test]
/// Taking the list out, emptying the field, and putting the pushed list back leaves
/// one reference at each push, so the list grows in place.
fn a_record_update_in_a_loop_changes_lists_in_place() {
    // A copy of the list on each push allocates it again: the bytes grow with the square
    // of the passes.
    assert_linear("bytes allocated", 50_000, |n| {
        let src = module(&format!(
            "{TASK}function main() -> Unit\neffects {{ io }}\n{{\n  var t = Task {{ text: \"\", done: false, tags: [] }}\n  var i = 0\n  while i < {n} {{\n    const tags = t.tags\n    t = Task {{ ..t, tags: [] }}\n    t = Task {{ ..t, tags: list_push<Text>(tags, \"x\") }}\n    i = i + 1\n  }}\n  print(text_of_int(list_length<Text>(t.tags)))\n}}\n"
        ));
        let (out, bytes) = counting::allocated_by(|| run(&src).unwrap());
        assert_eq!(out, format!("{n}\n"));
        bytes
    });
}

#[test]
fn record_update_errors() {
    // The record to copy has the record's type.
    assert_eq!(
        codes(&format!(
            "{TASK}type Other = record {{\n  text: Text\n}}\n\nfunction f(o: Other) -> Task {{\n  return Task {{ ..o, done: true }}\n}}\n"
        )),
        ["TYP001"]
    );
    // Field names are still checked.
    assert_eq!(
        codes(&format!(
            "{TASK}function f(t: Task) -> Task {{\n  return Task {{ ..t, finished: true }}\n}}\n"
        )),
        ["TYP005"]
    );
    assert_eq!(
        codes(&format!(
            "{TASK}function f(t: Task) -> Task {{\n  return Task {{ ..t, done: true, done: false }}\n}}\n"
        )),
        ["NAM002"]
    );
    // Without `..`, every field is still required.
    assert_eq!(
        codes(&format!(
            "{TASK}function f() -> Task {{\n  return Task {{ text: \"x\" }}\n}}\n"
        )),
        ["TYP006"]
    );
}

#[test]
fn match_expressions_choose_a_value() {
    let src = module(
        "type Light = union {\n  Red\n  Amber\n  Green(I64)\n}\n\nfunction label(l: Light) -> Text {\n  return match l {\n    Light.Red => \"stop\"\n    Light.Amber => \"slow\"\n    Light.Green(0) => \"go now\"\n    Light.Green(seconds) => \"go for \" + text_of_int(seconds)\n  }\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  for l in [Light.Red, Light.Amber, Light.Green(0), Light.Green(9)] {\n    print(label(l))\n  }\n  const n = 3\n  const size = match n { 0 => \"none\", 1 | 2 => \"few\", _ => \"many\" }\n  print(size)\n  const doubled: Option<I64> = match Some(n) {\n    Some(x) => Some(x * 2)\n    None => None\n  }\n  print(text_of_int(match doubled { Some(x) => x, None => 0 } + 1))\n}\n",
    );
    assert_eq!(
        run(&src).unwrap(),
        "stop\nslow\ngo now\ngo for 9\nmany\n7\n"
    );
}

#[test]
fn match_expression_errors() {
    // Every value is covered; the expression form has no repair to offer.
    let ws = build(&[(
        "t.rift",
        &module("function f(b: Bool) -> I64 {\n  return match b { true => 1 }\n}\n"),
    )]);
    let found = diags_of(&ws);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].code, "MAT001");
    assert_eq!(found[0].message, "`match` does not cover: false");
    assert!(found[0].repairs.is_empty());
    // Arms have one type.
    assert_eq!(
        codes("function f(b: Bool) -> I64 {\n  return match b { true => 1, false => \"x\" }\n}\n"),
        ["TYP001"]
    );
    // An arm may be a block that ends in its value (plan 092: this was `SYN001`).
    assert_eq!(
        codes(
            "function f(b: Bool) -> I64 {\n  return match b {\n    true => {\n      1\n    }\n    false => 2\n  }\n}\n"
        ),
        Vec::<&str>::new()
    );
    // An arm that never runs.
    assert_eq!(
        codes("function f(n: I64) -> I64 {\n  return match n { _ => 1, 0 => 2 }\n}\n"),
        ["MAT003"]
    );
}

#[test]
fn a_match_value_returns_early_with_question_mark_in_an_arm() {
    let src = module(
        "function half(n: I64) -> Result<I64, Text> {\n  return if n % 2 == 0 { Ok(n / 2) } else { Err(\"odd\") }\n}\n\nfunction pick(o: Option<I64>) -> Result<I64, Text> {\n  return Ok(match o {\n    Some(n) => half(n)?\n    None => 0\n  })\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  for o in [Some(4), Some(3), None] {\n    match pick(o) {\n      Ok(n) => print(text_of_int(n))\n      Err(m) => print(m)\n    }\n  }\n}\n",
    );
    assert_eq!(run(&src).unwrap(), "2\nodd\n0\n");
}

#[test]
fn a_record_update_changes_an_unshared_record_and_copies_a_shared_one() {
    let src = module(&format!(
        "{TASK}function main() -> Unit\neffects {{ io }}\n{{\n  var t = Task {{ text: \"a\", done: false, tags: [] }}\n  const saved = t\n  t = Task {{ ..t, text: t.text + \"b\", done: true }}\n  print(saved.text + \" \" + t.text + \" \" + (if saved.done {{ \"x\" }} else {{ \"-\" }}) + (if t.done {{ \"x\" }} else {{ \"-\" }}))\n  var u = Task {{ ..t, text: \"c\" }}\n  u = Task {{ ..u, tags: list_push<Text>(u.tags, u.text) }}\n  print(t.text + \" \" + u.text + \" \" + text_join(u.tags, \",\") + \" \" + text_of_int(list_length<Text>(t.tags)))\n  const items = [Task {{ text: \"in list\", done: false, tags: [] }}]\n  const first = items[0]\n  const changed = Task {{ ..first, done: true }}\n  print(text_of_int(list_length<Task>(items)) + \" \" + (if items[0].done {{ \"x\" }} else {{ \"-\" }}) + (if changed.done {{ \"x\" }} else {{ \"-\" }}))\n}}\n"
    ));
    assert_eq!(run(&src).unwrap(), "a ab -x\nab c c 0\n1 -x\n");
}

#[test]
fn updating_a_wide_record_in_a_loop_does_not_copy_it() {
    let fields: Vec<String> = (0..64).map(|i| format!("  f{i}: I64")).collect();
    let values: Vec<String> = (0..64).map(|i| format!("f{i}: 0")).collect();
    let src = module(&format!(
        "type Wide = record {{\n{}\n}}\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n  var w = Wide {{ {} }}\n  var i = 0\n  while i < 1000000 {{\n    w = Wide {{ ..w, f0: w.f0 + 1, f63: w.f63 + 2 }}\n    i = i + 1\n  }}\n  print(text_of_int(w.f0 + w.f63 + w.f31))\n}}\n",
        fields.join("\n"),
        values.join(", ")
    ));
    let (out, bytes) = counting::allocated_by(|| run(&src).unwrap());
    assert_eq!(out, "3000000\n");
    // Checking, compiling, and running the program allocate under a megabyte. A copy of
    // the record on each pass allocates its 64 fields, over a kilobyte, a million times.
    eprintln!("bytes allocated: {bytes}");
    assert!(bytes < 10_000_000, "the run allocated {bytes} bytes");
}

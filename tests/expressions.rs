//! `if` expressions and record updates (`Item { ..item, name: n }`).

mod common;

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
    // A branch holds one expression, not statements.
    assert_eq!(
        codes("function f(b: Bool) -> I64 {\n  return if b { const x = 1\n x } else { 2 }\n}\n"),
        ["SYN001"]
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
    let src = module(&format!(
        "{TASK}function main() -> Unit\neffects {{ io }}\n{{\n  var t = Task {{ text: \"\", done: false, tags: [] }}\n  var i = 0\n  while i < 200000 {{\n    const tags = t.tags\n    t = Task {{ ..t, tags: [] }}\n    t = Task {{ ..t, tags: list_push<Text>(tags, \"x\") }}\n    i = i + 1\n  }}\n  print(text_of_int(list_length<Text>(t.tags)))\n}}\n"
    ));
    let start = std::time::Instant::now();
    assert_eq!(run(&src).unwrap(), "200000\n");
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "took {:?}",
        start.elapsed()
    );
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

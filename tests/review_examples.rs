//! Examples in a function's signature: the syntax, the static rules, running them, how
//! their results are reused, and how the tools report them.

mod common;

use std::process::Command;

use common::{TestDir, build, diags_of};
use rift::json::{self, Json};
use rift::project::{Op, Project, TxOptions};
use rift::store::{Located, Workspace};

/// Checks one file and runs its examples.
fn checked(src: &str) -> Workspace {
    let mut ws = build(&[("test.rift", src)]);
    ws.run_examples();
    ws
}

fn found(src: &str) -> Vec<Located> {
    diags_of(&checked(src))
}

fn only(src: &str) -> Located {
    let d = found(src);
    assert_eq!(d.len(), 1, "{d:#?}");
    d.into_iter().next().unwrap()
}

fn severity(d: &Located) -> String {
    match rift::report::located(d, None).get("severity") {
        Some(Json::Str(s)) => s.clone(),
        other => panic!("{other:?}"),
    }
}

const CLAMP: &str = "module m

function clamp(value: I64, low: I64, high: I64) -> I64
requires low <= high
example clamp(5, 0, 10) == 5
example clamp(-3, 0, 10) == 0
example clamp(99, 0, 10) == 10
{
  if value < low {
    return low
  }
  if value > high {
    return high
  }
  return value
}
";

#[test]
fn true_examples_give_no_diagnostic_and_count_as_run() {
    let ws = checked(CLAMP);
    assert!(diags_of(&ws).is_empty(), "{:#?}", diags_of(&ws));
    assert_eq!(ws.example_counts(), (3, 0));
}

#[test]
fn a_false_integer_comparison_reports_both_sides_on_the_expression() {
    let d = only(
        "module m\n\nfunction add(a: I64, b: I64) -> I64\nexample add(2, 2) == 5\n{\n  return a + b\n}\n",
    );
    assert_eq!(d.code, "EXA001");
    assert_eq!(d.message, "example 1 of `add` is false");
    assert_eq!(d.notes, vec!["left: 4", "right: 5"]);
    assert_eq!(
        (d.at.line, d.at.col, d.at.end_line, d.at.end_col),
        (4, 9, 4, 23)
    );
    assert_eq!(d.symbol.as_deref(), Some("add"));
    assert_eq!(severity(&d), "example");
}

#[test]
fn a_false_text_comparison_quotes_both_sides() {
    let d = only(
        "module m\n\nfunction greet(name: Text) -> Text\nexample greet(\"ada\") == \"hi ada\"\n{\n  return \"hello \" + name\n}\n",
    );
    assert_eq!(d.code, "EXA001");
    assert_eq!(d.notes, vec!["left: \"hello ada\"", "right: \"hi ada\""]);
}

#[test]
fn a_false_f64_comparison_reports_both_sides() {
    let d = only(
        "module m\n\nfunction half(x: F64) -> F64\nexample half(3.0) < 1.0\n{\n  return x / 2.0\n}\n",
    );
    assert_eq!(d.code, "EXA001");
    assert_eq!(d.notes, vec!["left: 1.5", "right: 1.0"]);
}

#[test]
fn a_false_bool_comparison_counts_examples_from_one() {
    let d = only(
        "module m\n\nfunction is_even(n: I64) -> Bool\nexample is_even(4) == is_even(2)\nexample is_even(3) == is_even(4)\n{\n  return n % 2 == 0\n}\n",
    );
    assert_eq!(d.message, "example 2 of `is_even` is false");
    assert_eq!(d.notes, vec!["left: false", "right: true"]);
}

#[test]
fn a_false_example_that_is_not_a_comparison_of_simple_values_has_no_notes() {
    let d = only(
        "module m\n\nfunction is_even(n: I64) -> Bool\nexample is_even(3)\n{\n  return n % 2 == 0\n}\n",
    );
    assert_eq!(d.code, "EXA001");
    assert!(d.notes.is_empty(), "{:?}", d.notes);
    let d = only(
        "module m\n\nfunction twice(xs: List<I64>) -> List<I64>\nexample twice([1]) == [1]\n{\n  return list_concat<I64>(xs, xs)\n}\n",
    );
    assert_eq!(d.code, "EXA001");
    assert!(d.notes.is_empty(), "{:?}", d.notes);
}

#[test]
fn an_example_that_divides_by_zero_three_calls_deep_has_the_message_and_three_frames() {
    let src = "module m

function a(n: I64) -> I64
example a(1) == 0
{
  return b(n)
}

function b(n: I64) -> I64
{
  return c(n)
}

function c(n: I64) -> I64
{
  return 10 / (n - 1)
}
";
    let d = only(src);
    assert_eq!(d.code, "EXA002");
    assert_eq!(d.message, "example 1 of `a` stopped: division by zero");
    assert_eq!(
        d.notes,
        vec![
            "at m.c (test.rift:16:10)",
            "at m.b (test.rift:11:10)",
            "at m.a (test.rift:6:10)",
        ]
    );
    assert_eq!(severity(&d), "example");
}

#[test]
fn an_example_that_never_ends_stops_at_the_step_limit() {
    let d = only(
        "module m\n\nfunction spin(n: I64) -> I64\nexample spin(1) == 0\n{\n  var i = n\n  while i > 0 {\n    i = i + 1\n  }\n  return i\n}\n",
    );
    assert_eq!(d.code, "EXA002");
    assert_eq!(
        d.message,
        "example 1 of `spin` stopped: the program ran more than 1000000 steps"
    );
}

#[test]
fn a_deep_recursion_keeps_at_most_eight_frames() {
    let d = only(
        "module m\n\nfunction down(n: I64) -> I64\nexample down(50) == 0\n{\n  if n == 0 {\n    return 1 / n\n  }\n  return down(n - 1)\n}\n",
    );
    assert_eq!(d.code, "EXA002");
    assert_eq!(d.notes.len(), 8, "{:?}", d.notes);
}

#[test]
fn an_example_cannot_call_a_function_with_effects() {
    let d = only(
        "module m\n\nfunction show(n: I64) -> I64\nexample show(1) == 1\neffects { io }\n{\n  print(text_of_int(n))\n  return n\n}\n",
    );
    assert_eq!(d.code, "SYN001", "{d:#?}");
    let d = only(
        "module m\n\nfunction show(n: I64) -> I64\neffects { io }\nexample show(1) == 1\n{\n  print(text_of_int(n))\n  return n\n}\n",
    );
    assert_eq!(d.code, "EXA003");
    assert_eq!(d.message, "an example cannot use effects; `show` uses `io`");
    let d = only(
        "module m\n\nfunction later(n: I64) -> Bool\nexample later(now_ms())\n{\n  return n > 0\n}\n",
    );
    assert_eq!(d.code, "EXA003");
    assert_eq!(
        d.message,
        "an example cannot use effects; `now_ms` uses `clock`"
    );
}

#[test]
fn an_example_cannot_use_effects_inside_a_function_value() {
    let d = found(
        "module m\n\nfunction keep(n: I64) -> I64\nexample list_all<I64>([1], fn(x: I64) -> Bool effects { io } {\n  print(\"x\")\n  return keep(x) == x\n})\n{\n  return n\n}\n",
    );
    assert!(d.iter().all(|d| d.code == "EXA003"), "{d:#?}");
    assert_eq!(
        d[0].message,
        "an example cannot use effects; `print` uses `io`"
    );
}

#[test]
fn an_example_must_call_its_function() {
    let d = only(
        "module m\n\nfunction f(n: I64) -> I64\nexample g(1) == 1\n{\n  return n\n}\n\nfunction g(n: I64) -> I64\n{\n  return n\n}\n",
    );
    assert_eq!(d.code, "EXA004");
    assert_eq!(d.message, "an example of `f` must call `f`");
    assert_eq!((d.at.line, d.at.col), (4, 9));
}

#[test]
fn an_example_has_type_bool_and_sees_no_parameters() {
    let d = only("module m\n\nfunction f(n: I64) -> I64\nexample f(1)\n{\n  return n\n}\n");
    assert_eq!(d.code, "TYP001");
    assert_eq!(d.message, "expected `Bool`, found `I64`");
    let d = only("module m\n\nfunction f(n: I64) -> I64\nexample f(n) == 1\n{\n  return n\n}\n");
    assert_eq!(d.code, "NAM001");
}

#[test]
fn an_example_cannot_use_the_question_mark() {
    let d = only(
        "module m\n\nfunction parse(t: Text) -> Option<I64>\nexample parse(\"1\")? == 1\n{\n  return int_of_text(t)\n}\n",
    );
    assert_eq!(d.code, "TYP015");
    assert_eq!(d.message, "`?` cannot be used in an example");
}

#[test]
fn an_extern_function_cannot_have_examples() {
    let d = only("module m\n\nextern function f() -> I64\nexample f() == 1\n");
    assert_eq!(d.code, "SYN007");
    assert_eq!(d.message, "an `extern` function cannot have examples");
}

#[test]
fn an_example_before_ensures_is_an_order_error() {
    let d = only(
        "module m\n\nfunction f(n: I64) -> I64\nexample f(1) == 1\nensures result > 0\n{\n  return n\n}\n",
    );
    assert_eq!(d.code, "SYN001");
    assert_eq!(d.message, "expected the function body, found `ensures`");
    assert_eq!(
        d.notes,
        vec![
            "write `effects`, then `handle`, then `requires`, then `ensures`, then `example`, then `replaced_by`"
        ]
    );
}

#[test]
fn an_example_is_skipped_when_a_function_it_reaches_has_an_error() {
    let ws = checked(
        "module m\n\nfunction f(n: I64) -> I64\nexample f(1) == 5\n{\n  return g(n)\n}\n\nfunction g(n: I64) -> I64\n{\n  return \"x\"\n}\n",
    );
    let d = diags_of(&ws);
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code, "TYP001");
    assert_eq!(ws.example_counts(), (0, 0));
    assert_eq!(ws.examples_executed(), 0);
}

#[test]
fn formatting_keeps_examples_after_ensures_in_written_order() {
    let src = "function f(x:I64)->I64\neffects {io}\nrequires x>0\nensures result>0\nexample f(1)==1\nexample  f( 2 )==2\nreplaced_by g\n{\nreturn x\n}\n";
    let want = "function f(x: I64) -> I64\neffects { io }\nrequires x > 0\nensures result > 0\nexample f(1) == 1\nexample f(2) == 2\nreplaced_by g\n{\n  return x\n}\n";
    let once = rift::format::format_def(src);
    assert_eq!(once, want);
    assert_eq!(rift::format::format_def(&once), want);
}

// Projects and tools.

fn opts() -> TxOptions {
    TxOptions {
        author: "test".into(),
        ..TxOptions::default()
    }
}

fn tool(p: &mut Project, name: &str, args: &str) -> Json {
    rift::tools::call(p, name, &json::parse(args).unwrap(), "t").unwrap()
}

fn replace(p: &Project, symbol: &str, from: &str, to: &str) -> Op {
    let id = p.resolve(symbol).unwrap();
    let text = p.ws.def_text(id);
    assert!(text.contains(from), "{text}");
    Op::Replace {
        symbol: symbol.into(),
        text: text.replace(from, to),
        expected: p.revision(symbol).unwrap(),
    }
}

const UTIL: &str =
    "module util\n\nfunction double(n: I64) -> I64\nexample double(2) == 4\n{\n  return n * 2\n}\n";
const SHOP: &str = "module shop\nimport util\n\nfunction quad(n: I64) -> I64\nexample quad(1) == 4\n{\n  return util.double(util.double(n))\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_int(quad(1)))\n}\n";

#[test]
fn an_edit_that_makes_a_callers_example_false_is_applied_and_reported() {
    let dir = TestDir::with_files("rift-examples", &[("util.rift", UTIL), ("shop.rift", SHOP)]);
    let mut p = Project::load(&dir, 1).unwrap();
    assert_eq!(p.ws.example_counts(), (2, 0));
    let rev = p.revision("util.double").unwrap();
    let args = format!(
        r#"{{"changes":[{{"op":"replace","symbol":"util.double","expected_revision":{rev},"text":"function double(n: I64) -> I64\n{{\n  return n * 3\n}}\n"}}]}}"#
    );
    let reply = tool(&mut p, "rift_edit", &args);
    assert_eq!(reply.get("committed"), Some(&Json::Bool(true)), "{reply}");
    let Some(Json::Array(failed)) = reply.get("failed_examples") else {
        panic!("{reply}")
    };
    assert_eq!(failed.len(), 1, "{reply}");
    let text = failed[0].to_string();
    assert!(text.contains("\"code\":\"EXA001\""), "{text}");
    assert!(text.contains("\"file\":\"shop.rift\""), "{text}");
    assert!(text.contains("\"symbol\":\"quad\""), "{text}");
    assert!(text.contains("\"severity\":\"example\""), "{text}");
    assert!(
        text.contains("\"notes\":[\"left: 9\",\"right: 4\"]"),
        "{text}"
    );
    assert_eq!(p.errors().len(), 0);
    let run = tool(&mut p, "rift_run", "{}");
    assert_eq!(run.get("ok"), Some(&Json::Bool(true)), "{run}");
    assert_eq!(run.get("output"), Some(&Json::Str("9\n".into())), "{run}");
}

const COUNTED: &str = "module m

function top(n: I64) -> I64
example top(1) == 3
{
  return mid(n) + 1
}

function mid(n: I64) -> I64
{
  return low(n) + 1
}

function low(n: I64) -> I64
{
  return n
}

function other(n: I64) -> I64
example other(2) == 2
{
  return n
}

function unrelated() -> I64
{
  return 1
}
";

#[test]
fn examples_run_once_and_again_only_when_something_they_reach_changes() {
    let dir = TestDir::with_files("rift-examples", &[("m.rift", COUNTED)]);
    let mut p = Project::load(&dir, 1).unwrap();
    assert_eq!(p.ws.examples_executed(), 2);
    tool(&mut p, "rift_diagnostics", "{}");
    tool(&mut p, "rift_status", "{}");
    tool(&mut p, "rift_diagnostics", "{}");
    assert_eq!(p.ws.examples_executed(), 2);

    let op = replace(&p, "m.unrelated", "return 1", "return 2");
    assert!(p.transact(vec![op], &opts()).unwrap().committed);
    assert_eq!(p.ws.examples_executed(), 2);

    let op = replace(&p, "m.low", "return n", "return n + 1");
    let r = p.transact(vec![op], &opts()).unwrap();
    assert!(r.committed);
    assert_eq!(p.ws.examples_executed(), 3);
    assert_eq!(r.failed_examples.len(), 1, "{:#?}", r.failed_examples);
    assert_eq!(r.failed_examples[0].message, "example 1 of `top` is false");
    assert_eq!(p.ws.example_counts(), (2, 1));
}

const SWAPPED: &str = "module m

function top(n: I64) -> I64
example top(1) == -1
{
  return a(n) - b(n)
}

function a(n: I64) -> I64
{
  return n + 1
}

function b(n: I64) -> I64
{
  return n + 2
}
";

#[test]
fn swapping_the_bodies_of_two_reached_functions_runs_the_examples_again() {
    let dir = TestDir::with_files("rift-examples", &[("m.rift", SWAPPED)]);
    let mut p = Project::load(&dir, 1).unwrap();
    assert_eq!(p.ws.examples_executed(), 1);
    assert_eq!(p.ws.example_counts(), (1, 0));
    let to_a = replace(&p, "m.a", "return n + 1", "return n + 2");
    let to_b = replace(&p, "m.b", "return n + 2", "return n + 1");
    let r = p.transact(vec![to_a, to_b], &opts()).unwrap();
    assert!(r.committed, "{:?}", r.reason);
    assert_eq!(p.ws.examples_executed(), 2);
    assert_eq!(r.failed_examples.len(), 1, "{:#?}", r.failed_examples);
    assert_eq!(r.failed_examples[0].notes, vec!["left: 1", "right: -1"]);
}

#[test]
fn change_signature_keeps_the_examples_of_both_versions() {
    let dir = TestDir::with_files("rift-examples", &[("util.rift", UTIL), ("shop.rift", SHOP)]);
    let mut p = Project::load(&dir, 1).unwrap();
    let op = Op::ChangeSignature {
        symbol: "util.double".into(),
        text: "function double(n: I64, times: I64) -> I64\nexample double(2, 3) == 12\n{\n  return n * 2 * times\n}\n".into(),
        expected: p.revision("util.double").unwrap(),
        keep_old: true,
    };
    let r = p.transact(vec![op], &opts()).unwrap();
    assert!(r.committed, "{:?}", r.reason);
    let old = p.ws.def_text(p.resolve("util.double_v1").unwrap());
    assert!(
        old.contains("example double_v1(2) == 4\nreplaced_by double\n{"),
        "{old}"
    );
    let new = p.ws.def_text(p.resolve("util.double").unwrap());
    assert!(new.contains("example double(2, 3) == 12\n{"), "{new}");
    assert!(p.diagnostics().is_empty(), "{:#?}", p.diagnostics());
    assert_eq!(p.ws.example_counts(), (3, 0));
}

#[test]
fn rift_check_fails_and_counts_a_false_example() {
    let dir = TestDir::with_files(
        "rift-examples",
        &[(
            "m.rift",
            "module m\n\nfunction add(a: I64, b: I64) -> I64\nexample add(1, 1) == 2\nexample add(2, 2) == 5\n{\n  return a + b\n}\n",
        )],
    );
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["check", "--json"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let j = json::parse(text.trim()).unwrap();
    assert_eq!(j.get("ok"), Some(&Json::Bool(false)), "{text}");
    assert_eq!(j.get("errors").map(Json::to_string).as_deref(), Some("0"));
    assert_eq!(
        j.get("examples").map(Json::to_string).as_deref(),
        Some(r#"{"run":2,"failed":1}"#)
    );
    assert!(text.contains("\"severity\":\"example\""), "{text}");

    std::fs::write(
        dir.join("m.rift"),
        "module m\n\nfunction add(a: I64, b: I64) -> I64\nexample add(2, 2) == 4\n{\n  return a + b\n}\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["check", "--json"])
        .arg(&dir)
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains(r#""examples":{"run":1,"failed":0}"#),
        "{text}"
    );
}

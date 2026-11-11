//! Laws: the syntax, the static rules, generated inputs, running them, how their
//! results are reused, and how the tools report them.

mod common;

use std::process::Command;

use common::{TestDir, build, diags_of};
use rift::json::{self, Json};
use rift::project::{Op, Project, TxOptions};
use rift::store::{Located, Workspace};

/// Checks one file and runs its examples and laws.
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

/// `rift check --json DIR`: the exit status and the parsed output.
fn check_json(dir: &TestDir) -> (bool, Json) {
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["check", "--json"])
        .arg(dir)
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    (out.status.success(), json::parse(text.trim()).unwrap())
}

fn counts(j: &Json, field: &str) -> String {
    j.get(field).map(Json::to_string).unwrap_or_default()
}

const CLAMP: &str = "module m

function clamp(value: I64, low: I64, high: I64) -> I64
requires low <= high
{
  if value < low {
    return low
  }
  if value > high {
    return high
  }
  return value
}

law clamp_stays_in_range(value: I64, low: I64, high: I64)
requires low <= high
{
  const r = clamp(value, low, high)
  return r >= low && r <= high
}
";

#[test]
fn a_true_law_gives_no_diagnostic() {
    let d = found(CLAMP);
    assert!(d.is_empty(), "{d:#?}");
    let dir = TestDir::with_files("rift-laws", &[("m.rift", CLAMP)]);
    let (ok, j) = check_json(&dir);
    assert!(ok, "{j}");
    assert_eq!(counts(&j, "laws"), r#"{"run":1,"failed":0}"#);
}

const NEGATIVE: &str = "module m

function keep(n: I64) -> I64
{
  if n < -3 {
    return 0
  }
  return n
}

law keep_returns_its_input(n: I64)
{
  return keep(n) == n
}
";

#[test]
fn a_law_false_for_negative_numbers_names_a_negative_input_every_time() {
    let d = only(NEGATIVE);
    assert_eq!(d.code, "LAW001");
    assert_eq!(d.message, "law `keep_returns_its_input` is false");
    assert_eq!(severity(&d), "law");
    assert_eq!(d.symbol.as_deref(), Some("keep_returns_its_input"));
    // The span is the law's name.
    assert_eq!((d.at.line, d.at.col, d.at.end_col), (11, 5, 27));
    assert_eq!(d.notes.len(), 2, "{:?}", d.notes);
    let value: i64 = d.notes[0].strip_prefix("n: ").unwrap().parse().unwrap();
    assert!(value < -3, "{:?}", d.notes);
    assert!(d.notes[1].starts_with("case "), "{:?}", d.notes);
    assert!(d.notes[1].ends_with(" of 200"), "{:?}", d.notes);

    // The same input in this process and in two other processes.
    assert_eq!(only(NEGATIVE).notes, d.notes);
    let dir = TestDir::with_files("rift-laws", &[("m.rift", NEGATIVE)]);
    for _ in 0..2 {
        let (ok, j) = check_json(&dir);
        assert!(!ok);
        let Some(Json::Array(list)) = j.get("diagnostics") else {
            panic!("{j}")
        };
        let notes = list[0].get("notes").map(Json::to_string).unwrap();
        let want = Json::Array(d.notes.iter().cloned().map(Json::Str).collect()).to_string();
        assert_eq!(notes, want);
    }
}

/// Types that the laws below take, and a function over the recursive one.
const TYPES: &str = "type Pair = record {
  name: Text
  count: I64
}

type Shape = union {
  Dot
  Circle(I64)
  Box(I64, Text)
}

type Id = nominal I64

type Tree = union {
  Leaf
  Node(Tree, I64, Tree)
}

function depth(t: Tree) -> I64
{
  match t {
    Tree.Leaf => return 0
    Tree.Node(l, _, r) => return 1 + int_max(depth(l), depth(r))
  }
}
";

/// A parameter type and a law body over `x` that is false for some inputs.
const FALSE_FOR_SOME: [(&str, &str); 9] = [
    ("Text", "return text_length(x) < 3"),
    ("List<I64>", "return list_length<I64>(x) < 3"),
    ("Map<Text, I64>", "return map_size<Text, I64>(x) < 2"),
    (
        "Option<Bool>",
        "match x {\n    Some(b) => return !b\n    None => return true\n  }",
    ),
    (
        "Result<I64, Text>",
        "match x {\n    Ok(n) => return n < 5\n    Err(t) => return text_length(t) < 2\n  }",
    ),
    ("Pair", "return x.count < 5"),
    (
        "Shape",
        "match x {\n    Shape.Box(_, t) => return text_length(t) < 2\n    _ => return true\n  }",
    ),
    ("Id", "return x.value < 5"),
    ("Tree", "return depth(x) < 2"),
];

#[test]
fn the_input_of_a_false_law_is_rift_source_for_a_failing_value_of_each_type() {
    for (ty, body) in FALSE_FOR_SOME {
        let src = format!("module m\n\n{TYPES}\nlaw holds_for_all(x: {ty})\n{{\n  {body}\n}}\n");
        let d = only(&src);
        assert_eq!(d.code, "LAW001", "{ty}: {d:#?}");
        let value = d.notes[0].strip_prefix("x: ").unwrap();
        assert!(!value.ends_with("..."), "{ty}: {value}");
        // The value checks as a constant of the type, and the law's body is false for it.
        let probe = format!(
            "module m\n\n{TYPES}\nfunction holds(x: {ty}) -> Bool\nexample !holds({value})\n{{\n  {body}\n}}\n\nfunction probe() -> {ty}\n{{\n  const v: {ty} = {value}\n  return v\n}}\n"
        );
        let d = found(&probe);
        assert!(d.is_empty(), "{ty}: {value}\n{d:#?}");
    }
}

#[test]
fn requires_skips_the_inputs_it_rejects() {
    let d = found(
        "module m\n\nlaw halves(n: I64)\nrequires n % 2 == 0\n{\n  return (n / 2) * 2 == n\n}\n",
    );
    assert!(d.is_empty(), "{d:#?}");
    let d = only("module m\n\nlaw rare(n: I64)\nrequires n == 12345\n{\n  return n == 12345\n}\n");
    assert_eq!(d.code, "LAW006");
    assert_eq!(
        d.message,
        "the `requires` of law `rare` rejected 200 of 200 inputs"
    );
    assert_eq!(severity(&d), "law");
}

#[test]
fn a_law_that_divides_by_zero_stops_with_its_inputs_and_frames() {
    let d = only(
        "module m\n\nfunction ratio(a: I64, b: I64) -> I64\n{\n  return a / b\n}\n\nlaw ratio_is_small(a: I64, b: I64)\n{\n  return ratio(a, b) <= a\n}\n",
    );
    assert_eq!(d.code, "LAW002");
    assert_eq!(d.message, "law `ratio_is_small` stopped: division by zero");
    assert_eq!(
        d.notes,
        vec![
            "a: 0",
            "b: 0",
            "at m.ratio (test.rift:5:10)",
            "at m.ratio_is_small (test.rift:10:10)",
            "case 1 of 200",
        ]
    );
    assert_eq!(severity(&d), "law");
}

#[test]
fn a_law_that_never_ends_stops_at_the_step_limit_of_a_case() {
    let d = only(
        "module m\n\nlaw spins(n: I64)\n{\n  var i = 0\n  while i >= 0 {\n    i = i + 1\n  }\n  return n == i\n}\n",
    );
    assert_eq!(d.code, "LAW002");
    assert_eq!(
        d.message,
        "law `spins` stopped: the program ran more than 100000 steps"
    );
    assert_eq!(d.notes[0], "n: 0");
    assert!(
        d.notes[1].starts_with("at m.spins (test.rift:"),
        "{:?}",
        d.notes
    );
    assert_eq!(d.notes.last().map(String::as_str), Some("case 1 of 200"));
}

#[test]
fn a_law_whose_cases_are_slow_ends_at_the_total_step_limit_without_a_failure() {
    let src = "module m\n\nlaw slow(n: I64)\n{\n  var i = 0\n  while i < 30000 {\n    i = i + 1\n  }\n  return i == 30000\n}\n";
    let ws = checked(src);
    let d = diags_of(&ws);
    assert!(d.is_empty(), "{d:#?}");
    // The 200 cases would take six million steps; the law stops when its cases have
    // taken `LAW_STEPS`, and the case that passes it stops one step after its limit.
    let steps = ws.law_steps();
    eprintln!("{steps} steps");
    assert!(
        steps <= rift::store::LAW_STEPS + 1,
        "the law ran {steps} steps"
    );
}

#[test]
fn a_law_cannot_use_effects() {
    let d = only("module m\n\nlaw says(n: I64)\n{\n  print(text_of_int(n))\n  return true\n}\n");
    assert_eq!(d.code, "LAW003");
    assert_eq!(d.message, "a law cannot use effects; `print` uses `io`");
    let d = only("module m\n\nlaw later(n: I64)\nrequires now_ms() > n\n{\n  return true\n}\n");
    assert_eq!(d.code, "LAW003");
    assert_eq!(d.message, "a law cannot use effects; `now_ms` uses `clock`");
    let d = found(
        "module m\n\nlaw inside(n: I64)\n{\n  return list_all<I64>([n], fn(x: I64) -> Bool effects { io } {\n    print(\"x\")\n    return x == n\n  })\n}\n",
    );
    assert!(
        !d.is_empty() && d.iter().all(|d| d.code == "LAW003"),
        "{d:#?}"
    );
}

#[test]
fn a_law_cannot_take_a_function_or_a_type_with_no_finite_value() {
    let d = only("module m\n\nlaw calls(f: fn(I64) -> I64)\n{\n  return f(1) == f(1)\n}\n");
    assert_eq!(d.code, "LAW004");
    assert_eq!(
        d.message,
        "a law cannot take a function; parameter `f` has type `fn(I64) -> I64`"
    );
    let d = only(
        "module m\n\ntype Holder = record {\n  run: fn(I64) -> I64\n}\n\nlaw held(hs: List<Holder>)\n{\n  return list_length<Holder>(hs) >= 0\n}\n",
    );
    assert_eq!(d.code, "LAW004");
    assert_eq!(
        d.message,
        "a law cannot take a function; parameter `hs` has type `List<Holder>`"
    );
    let d = only(
        "module m\n\ntype Endless = record {\n  next: Endless\n}\n\nlaw endless(e: Endless)\n{\n  return true\n}\n",
    );
    assert_eq!(d.code, "LAW004");
    assert_eq!(
        d.message,
        "parameter `e` cannot be generated; `Endless` has no finite value"
    );
    assert_eq!(severity(&d), "error");
}

#[test]
fn a_law_cannot_be_called_or_used_as_a_value() {
    let src = "module m\n\nlaw always(n: I64)\n{\n  return n == n\n}\n\nfunction f() -> Bool\n{\n  return always(1)\n}\n";
    let d = only(src);
    assert_eq!(d.code, "LAW005");
    assert_eq!(d.message, "`always` is a law and cannot be called");
    let src = "module m\n\nlaw always(n: I64)\n{\n  return n == n\n}\n\nfunction f() -> fn(I64) -> Bool\n{\n  return always\n}\n";
    assert_eq!(only(src).code, "LAW005");
    let src = "module m\n\nlaw always(n: I64)\n{\n  return always(n)\n}\n";
    assert_eq!(only(src).code, "LAW005");
}

#[test]
fn a_law_body_returns_bool() {
    let d = only("module m\n\nlaw count(n: I64)\n{\n  return n\n}\n");
    assert_eq!(d.code, "TYP001");
    assert_eq!(d.message, "expected `Bool`, found `I64`");
    let d = only("module m\n\nlaw count(n: I64) -> Bool\n{\n  return n > 0\n}\n");
    assert_eq!(d.code, "SYN007");
    assert_eq!(
        d.message,
        "a law has no return type; its body returns `Bool`"
    );
}

#[test]
fn a_law_with_no_parameters_runs_once() {
    let d = only("module m\n\nlaw sums()\n{\n  return 1 + 1 == 3\n}\n");
    assert_eq!(d.code, "LAW001");
    assert_eq!(d.notes, vec!["case 1 of 1"]);
    assert!(found("module m\n\nlaw sums()\n{\n  return 1 + 1 == 2\n}\n").is_empty());
}

#[test]
fn a_law_is_skipped_when_a_definition_it_reaches_has_an_error() {
    let d = found(
        "module m\n\nlaw wrong(n: I64)\n{\n  return g(n) == 0\n}\n\nfunction g(n: I64) -> I64\n{\n  return \"x\"\n}\n",
    );
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code, "TYP001");
}

#[test]
fn formatting_a_law_twice_gives_the_same_text() {
    let src =
        "/// Doc.\nlaw  l( n:I64,m : I64 )\nrequires n>0\nrequires  m>0\n{\nreturn n+m>0\n}\n";
    let want = "/// Doc.\nlaw l(n: I64, m: I64)\nrequires n > 0\nrequires m > 0\n{\n  return n + m > 0\n}\n";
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

#[test]
fn change_signature_refuses_a_law() {
    let dir = TestDir::with_files("rift-laws", &[("m.rift", CLAMP)]);
    let mut p = Project::load(&dir, 1).unwrap();
    let op = Op::ChangeSignature {
        symbol: "m.clamp_stays_in_range".into(),
        text: "law clamp_stays_in_range(value: I64)\n{\n  return true\n}\n".into(),
        expected: p.revision("m.clamp_stays_in_range").unwrap(),
        keep_old: true,
    };
    let r = p.transact(vec![op], &opts()).unwrap();
    assert!(!r.committed);
    assert_eq!(
        r.reason.as_deref(),
        Some("a law has no versions; change it with replace")
    );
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

const COUNTED: &str = "module m

law top_is_positive(n: I64)
requires n >= 0 && n < 1000
{
  return mid(n) > 0
}

function mid(n: I64) -> I64
{
  return low(n) + 1
}

function low(n: I64) -> I64
{
  return n
}

function unrelated() -> I64
{
  return 1
}
";

#[test]
fn a_law_runs_once_and_again_only_when_something_it_reaches_changes() {
    let dir = TestDir::with_files("rift-laws", &[("m.rift", COUNTED)]);
    let mut p = Project::load(&dir, 1).unwrap();
    assert_eq!(p.ws.laws_executed(), 1);
    assert_eq!(p.ws.law_counts(), (1, 0));
    tool(&mut p, "rift_diagnostics", "{}");
    tool(&mut p, "rift_status", "{}");
    assert_eq!(p.ws.laws_executed(), 1);

    let op = replace(&p, "m.unrelated", "return 1", "return 2");
    assert!(p.transact(vec![op], &opts()).unwrap().committed);
    assert_eq!(p.ws.laws_executed(), 1);

    let op = replace(&p, "m.low", "return n", "return n - 1");
    let r = p.transact(vec![op], &opts()).unwrap();
    assert!(r.committed);
    assert_eq!(p.ws.laws_executed(), 2);
    assert_eq!(r.failed_laws.len(), 1, "{:#?}", r.failed_laws);
    assert_eq!(r.failed_laws[0].message, "law `top_is_positive` is false");
    assert_eq!(r.failed_laws[0].notes, vec!["n: 0", "case 1 of 200"]);
    assert!(r.failed_examples.is_empty());
    assert_eq!(p.ws.law_counts(), (1, 1));

    // Undoing the change takes the kept results back without running the law.
    let op = replace(&p, "m.low", "return n - 1", "return n");
    let r = p.transact(vec![op], &opts()).unwrap();
    assert!(r.committed);
    assert!(r.failed_laws.is_empty());
    assert_eq!(p.ws.laws_executed(), 2);
    assert_eq!(p.ws.law_counts(), (1, 0));
}

const UTIL: &str = "module util\n\nfunction double(n: I64) -> I64\n{\n  return n * 2\n}\n";
const LAWS: &str = "module laws\nimport util\n\nlaw double_is_even(n: I64)\nrequires n > -1000000 && n < 1000000\n{\n  return util.double(n) % 2 == 0\n}\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_int(util.double(1)))\n}\n";

#[test]
fn an_edit_that_makes_a_law_false_is_applied_and_reported() {
    let dir = TestDir::with_files("rift-laws", &[("util.rift", UTIL), ("laws.rift", LAWS)]);
    let mut p = Project::load(&dir, 1).unwrap();
    let status = tool(&mut p, "rift_status", "{}");
    assert_eq!(counts(&status, "laws"), r#"{"run":1,"failed":0}"#);
    let rev = p.revision("util.double").unwrap();
    let args = format!(
        r#"{{"changes":[{{"op":"replace","symbol":"util.double","expected_revision":{rev},"text":"function double(n: I64) -> I64\n{{\n  return n * 3\n}}\n"}}]}}"#
    );
    let reply = tool(&mut p, "rift_edit", &args);
    assert_eq!(reply.get("committed"), Some(&Json::Bool(true)), "{reply}");
    let Some(Json::Array(failed)) = reply.get("failed_laws") else {
        panic!("{reply}")
    };
    assert_eq!(failed.len(), 1, "{reply}");
    let text = failed[0].to_string();
    assert!(text.contains("\"code\":\"LAW001\""), "{text}");
    assert!(text.contains("\"file\":\"laws.rift\""), "{text}");
    assert!(text.contains("\"symbol\":\"double_is_even\""), "{text}");
    assert!(text.contains("\"severity\":\"law\""), "{text}");
    assert_eq!(
        reply.get("failed_examples").map(Json::to_string).as_deref(),
        Some("[]")
    );
    let status = tool(&mut p, "rift_status", "{}");
    assert_eq!(counts(&status, "laws"), r#"{"run":1,"failed":1}"#);
    let diags = tool(&mut p, "rift_diagnostics", "{}");
    assert_eq!(counts(&diags, "laws"), r#"{"run":1,"failed":1}"#);
    assert_eq!(p.errors().len(), 0);
    let run = tool(&mut p, "rift_run", "{}");
    assert_eq!(run.get("ok"), Some(&Json::Bool(true)), "{run}");
    assert_eq!(run.get("output"), Some(&Json::Str("3\n".into())), "{run}");
}

#[test]
fn rift_check_fails_and_counts_a_false_law() {
    let dir = TestDir::with_files("rift-laws", &[("m.rift", NEGATIVE)]);
    let (ok, j) = check_json(&dir);
    assert!(!ok);
    assert_eq!(j.get("ok"), Some(&Json::Bool(false)), "{j}");
    assert_eq!(counts(&j, "errors"), "0");
    assert_eq!(counts(&j, "laws"), r#"{"run":1,"failed":1}"#);
    assert_eq!(counts(&j, "examples"), r#"{"run":0,"failed":0}"#);
    assert!(j.to_string().contains("\"severity\":\"law\""), "{j}");

    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("check")
        .arg(&dir)
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(!out.status.success());
    assert!(
        text.contains(": law[LAW001] law `keep_returns_its_input` is false"),
        "{text}"
    );
    assert!(text.contains(", 1 of 1 law(s) failed"), "{text}");
}

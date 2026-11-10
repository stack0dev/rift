//! The last `Err` a run made and the `?` it passed, reported when the run fails.

mod common;

use std::path::Path;
use std::process::{Command, Output};

use common::TestDir;
use rift::json::{self, Json};
use rift::tools::{RunRequest, SharedOutput, run_snapshot};

/// An `Err` made in `parse`, passed by a `?` in `load` and a `?` in `run`, handled in
/// `main`, which then divides by zero.
const DEEP: &str = "module app

function parse(n: I64) -> Result<I64, Text> {
  if n > 2 {
    return Err(\"too big\")
  }
  return Ok(n)
}

function load(n: I64) -> Result<I64, Text> {
  const v = parse(n)?
  return Ok(v)
}

function run(n: I64) -> Result<I64, Text> {
  const v = load(n)?
  return Ok(v)
}

function main() -> Unit {
  match run(5) {
    Ok(v) => {
    }
    Err(m) => {
      const z = 1 / (text_length(m) - 7)
    }
  }
}
";

/// The same `Err`, then a normal end with status 1.
const STATUS: &str = "module app

function parse(n: I64) -> Result<I64, Text> {
  if n > 2 {
    return Err(\"too big\")
  }
  return Ok(n)
}

function load(n: I64) -> Result<I64, Text> {
  const v = parse(n)?
  return Ok(v)
}

function main() -> Unit
effects { io }
{
  match load(5) {
    Ok(v) => {
    }
    Err(m) => {
      set_exit_status(1)
    }
  }
}
";

/// The same `Err`, handled, and a normal end with status 0.
const HANDLED: &str = "module app

function parse(n: I64) -> Result<I64, Text> {
  if n > 2 {
    return Err(\"too big\")
  }
  return Ok(n)
}

function main() -> Unit
effects { io }
{
  match parse(5) {
    Ok(v) => {
    }
    Err(m) => {
      print(m)
    }
  }
}
";

/// `json_parse` is written in Rust: the `Err` it returns is not made by Rift code.
const BUILT_IN: &str = "module app

function load() -> Result<I64, Text> {
  const j = json_parse(\"{\")?
  return Ok(1)
}

function main() -> Unit {
  match load() {
    Ok(v) => {
    }
    Err(m) => {
      const z = 1 / (text_length(m) - text_length(m))
    }
  }
}
";

/// Two `Err`s, then a run-time error. Only the second is reported.
const TWO: &str = "module app

function first(n: I64) -> Result<I64, Text> {
  if n > 0 {
    return Err(\"one\")
  }
  return Ok(n)
}

function second(n: I64) -> Result<I64, Text> {
  if n > 0 {
    return Err(\"two\")
  }
  return Ok(n)
}

function pass(n: I64) -> Result<I64, Text> {
  const v = second(n)?
  return Ok(v)
}

function main() -> Unit {
  match first(1) {
    Ok(v) => {
    }
    Err(m) => {
    }
  }
  match pass(1) {
    Ok(v) => {
    }
    Err(m) => {
      const z = 1 / (text_length(m) - 3)
    }
  }
}
";

/// An `Err`, handled, then an `Option` that `?` returns as `None`, then a run-time error.
const OPTION: &str = "module app

function parse(n: I64) -> Result<I64, Text> {
  if n > 0 {
    return Err(\"bad\")
  }
  return Ok(n)
}

function pick(n: I64) -> Option<I64> {
  if n > 0 {
    return None
  }
  return Some(n)
}

function use_pick(n: I64) -> Option<I64> {
  const v = pick(n)?
  return Some(v)
}

function main() -> Unit {
  match parse(1) {
    Ok(v) => {
    }
    Err(m) => {
    }
  }
  match use_pick(1) {
    Some(v) => {
    }
    None => {
      const z = 1 / (1 - 1)
    }
  }
}
";

/// A run-time error and no `Err` anywhere.
const NO_ERR: &str = "module app

function main() -> Unit {
  const z = 1 / (1 - 1)
}
";

/// `depth` functions in a chain: `f0` makes an `Err` and `f1` through `f<depth>` each
/// pass it with a `?`.
fn chain(depth: usize) -> String {
    let mut src = String::from(
        "module app

function f0() -> Result<I64, Text> {
  return Err(\"deep\")
}
",
    );
    for i in 1..=depth {
        src.push_str(&format!(
            "
function f{i}() -> Result<I64, Text> {{
  const v = f{}()?
  return Ok(v)
}}
",
            i - 1
        ));
    }
    src.push_str(&format!(
        "
function main() -> Unit {{
  match f{depth}() {{
    Ok(v) => {{
    }}
    Err(m) => {{
      const z = 1 / (text_length(m) - 4)
    }}
  }}
}}
"
    ));
    src
}

fn project(name: &str, src: &str) -> TestDir {
    TestDir::with_files(&format!("error_path_{name}"), &[("app.rift", src)])
}

fn rift(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("run")
        .args(args)
        .arg(dir)
        .output()
        .unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stderr_json(out: &Output) -> Json {
    let text = stderr(out);
    json::parse(text.trim()).unwrap_or_else(|e| panic!("stderr is not JSON ({e}): {text}"))
}

/// The line and column of byte `at` of the first `needle` in `src`, both from 1.
fn position(src: &str, needle: &str, at: usize) -> (u32, u32) {
    let start = src
        .find(needle)
        .unwrap_or_else(|| panic!("no `{needle}` in the program"))
        + at;
    let before = &src[..start];
    let line = before.matches('\n').count() as u32 + 1;
    let col = (before.len() - before.rfind('\n').map_or(0, |i| i + 1)) as u32 + 1;
    (line, col)
}

fn number(j: &Json) -> u32 {
    match j {
        Json::Num(n) => n.parse().unwrap(),
        other => panic!("not a number: {other}"),
    }
}

/// The function, line, and column of a position object.
fn place(j: &Json) -> (String, u32, u32) {
    let Some(Json::Str(function)) = j.get("function") else {
        panic!("no function in {j}")
    };
    (
        function.clone(),
        number(j.get("line").unwrap_or_else(|| panic!("no line in {j}"))),
        number(
            j.get("column")
                .unwrap_or_else(|| panic!("no column in {j}")),
        ),
    )
}

fn expect(function: &str, (line, col): (u32, u32)) -> (String, u32, u32) {
    (function.to_string(), line, col)
}

fn last_error(j: &Json) -> &Json {
    j.get("last_error")
        .unwrap_or_else(|| panic!("no last_error in {j}"))
}

fn passed(j: &Json) -> &[Json] {
    match last_error(j).get("passed") {
        Some(Json::Array(items)) => items,
        other => panic!("no passed list: {other:?}"),
    }
}

fn keys(j: &Json) -> Vec<&str> {
    match j {
        Json::Object(fields) => fields.iter().map(|(k, _)| k.as_str()).collect(),
        other => panic!("not an object: {other}"),
    }
}

fn request(src: &str) -> RunRequest {
    RunRequest {
        files: vec![("app.rift".to_string(), src.to_string())],
        entry: None,
        max_steps: 1_000_000,
        record: false,
        replay: None,
        stdin: None,
        timeout_ms: 10_000,
        replays: Vec::new(),
        behavior: false,
    }
}

#[test]
#[ignore = "the error path is not built yet"]
fn an_err_made_three_calls_deep_is_reported_with_the_question_marks_it_passed() {
    let dir = project("deep", DEEP);
    let out = rift(&dir, &["--json"]);
    assert_eq!(out.status.code(), Some(1));
    let j = stderr_json(&out);
    assert_eq!(j.get("error"), Some(&Json::Str("division by zero".into())));
    let last = last_error(&j);
    let made = last.get("made").unwrap();
    assert_eq!(
        place(made),
        expect("app.parse", position(DEEP, "Err(\"too big\")", 0))
    );
    assert!(matches!(made.get("file"), Some(Json::Str(f)) if f.ends_with("app.rift")));
    let passed = passed(&j);
    assert_eq!(passed.len(), 2);
    assert_eq!(
        place(&passed[0]),
        expect("app.load", position(DEEP, "parse(n)?", 8))
    );
    assert_eq!(
        place(&passed[1]),
        expect("app.run", position(DEEP, "load(n)?", 7))
    );
    assert_eq!(last.get("passed_omitted"), Some(&Json::Num("0".into())));
}

#[test]
#[ignore = "the error path is not built yet"]
fn the_text_form_names_where_the_err_was_made_and_each_question_mark() {
    let dir = project("deep_text", DEEP);
    let out = rift(&dir, &[]);
    assert_eq!(out.status.code(), Some(1));
    let (l0, c0) = position(DEEP, "Err(\"too big\")", 0);
    let (l1, c1) = position(DEEP, "parse(n)?", 8);
    let (l2, c2) = position(DEEP, "load(n)?", 7);
    let file = match stderr_json(&rift(&dir, &["--json"])).get("last_error") {
        Some(l) => match l.get("made").and_then(|m| m.get("file")) {
            Some(Json::Str(f)) => f.clone(),
            other => panic!("no file: {other:?}"),
        },
        None => panic!("no last_error"),
    };
    let text = stderr(&out);
    let expected = format!(
        "last Err made at {file}:{l0}:{c0} in app.parse
  passed `?` at {file}:{l1}:{c1} in app.load
  passed `?` at {file}:{l2}:{c2} in app.run
"
    );
    assert!(
        text.ends_with(&expected),
        "stderr is:\n{text}\nexpected it to end with:\n{expected}"
    );
}

#[test]
#[ignore = "the error path is not built yet"]
fn an_err_followed_by_a_nonzero_exit_status_is_reported() {
    let dir = project("status", STATUS);
    let out = rift(&dir, &["--json"]);
    assert_eq!(out.status.code(), Some(1));
    let j = stderr_json(&out);
    assert_eq!(j.get("ok"), Some(&Json::Bool(true)));
    assert_eq!(j.get("exit_status"), Some(&Json::Num("1".into())));
    let made = last_error(&j).get("made").unwrap();
    assert_eq!(
        place(made),
        expect("app.parse", position(STATUS, "Err(\"too big\")", 0))
    );
    assert_eq!(passed(&j).len(), 1);

    let text = stderr(&rift(&dir, &[]));
    assert!(text.starts_with("last Err made at "), "stderr is:\n{text}");
    assert!(text.contains("\n  passed `?` at "), "stderr is:\n{text}");
}

#[test]
#[ignore = "the error path is not built yet"]
fn a_run_that_handles_its_err_and_ends_with_status_zero_reports_nothing() {
    let dir = project("handled", HANDLED);
    for args in [&[][..], &["--json"][..]] {
        let out = rift(&dir, args);
        assert_eq!(out.status.code(), Some(0));
        assert_eq!(stderr(&out), "");
    }
    let r = run_snapshot(&request(HANDLED), 1, &SharedOutput::default());
    assert_eq!(r.get("ok"), Some(&Json::Bool(true)));
    assert!(r.get("last_error").is_none(), "{r}");
    assert!(r.get("exit_status").is_none(), "{r}");
}

#[test]
#[ignore = "the error path is not built yet"]
fn an_err_made_by_a_built_in_function_has_no_made_position() {
    let dir = project("built_in", BUILT_IN);
    let out = rift(&dir, &["--json"]);
    let j = stderr_json(&out);
    assert_eq!(last_error(&j).get("made"), Some(&Json::Null));
    let passed = passed(&j);
    assert_eq!(passed.len(), 1);
    assert_eq!(
        place(&passed[0]),
        expect("app.load", position(BUILT_IN, "json_parse(\"{\")?", 17))
    );

    let text = stderr(&rift(&dir, &[]));
    assert!(
        text.contains("last Err made by a built-in function\n  passed `?` at "),
        "stderr is:\n{text}"
    );
}

#[test]
#[ignore = "the error path is not built yet"]
fn only_the_second_of_two_errors_is_reported() {
    let dir = project("two", TWO);
    let j = stderr_json(&rift(&dir, &["--json"]));
    let made = last_error(&j).get("made").unwrap();
    assert_eq!(
        place(made),
        expect("app.second", position(TWO, "Err(\"two\")", 0))
    );
    assert_eq!(passed(&j).len(), 1);
}

#[test]
#[ignore = "the error path is not built yet"]
fn a_hundred_nested_question_marks_keep_the_first_eight_and_the_last_fifty_six() {
    let src = chain(100);
    let dir = project("chain", &src);
    let j = stderr_json(&rift(&dir, &["--json"]));
    let passed = passed(&j);
    assert_eq!(passed.len(), 64);
    assert_eq!(
        last_error(&j).get("passed_omitted"),
        Some(&Json::Num("36".into()))
    );
    let names: Vec<String> = passed.iter().map(|p| place(p).0).collect();
    let mut want: Vec<String> = (1..=8).map(|i| format!("app.f{i}")).collect();
    want.extend((45..=100).map(|i| format!("app.f{i}")));
    assert_eq!(names, want);

    let text = stderr(&rift(&dir, &[]));
    assert!(
        text.contains("  ... 36 more `?` ...\n"),
        "stderr is:\n{text}"
    );
}

#[test]
#[ignore = "the error path is not built yet"]
fn a_question_mark_on_an_option_adds_nothing() {
    let dir = project("option", OPTION);
    let j = stderr_json(&rift(&dir, &["--json"]));
    let made = last_error(&j).get("made").unwrap();
    assert_eq!(
        place(made),
        expect("app.parse", position(OPTION, "Err(\"bad\")", 0))
    );
    assert!(passed(&j).is_empty());
}

#[test]
#[ignore = "the error path is not built yet"]
fn a_run_error_without_any_err_has_no_last_error_and_keeps_its_fields() {
    let dir = project("no_err", NO_ERR);
    let out = rift(&dir, &["--json"]);
    assert_eq!(out.status.code(), Some(1));
    let j = stderr_json(&out);
    assert_eq!(keys(&j), ["ok", "error", "trace"]);
    let text = stderr(&rift(&dir, &[]));
    assert!(!text.contains("last Err"), "stderr is:\n{text}");

    let r = run_snapshot(&request(NO_ERR), 1, &SharedOutput::default());
    assert_eq!(
        keys(&r),
        ["ok", "output", "output_truncated", "error", "trace"]
    );
}

#[test]
#[ignore = "the error path is not built yet"]
fn a_replay_reports_the_same_last_error_as_the_recorded_run() {
    let dir = project("replay", DEEP);
    let trace = dir.join("run.trace");
    let trace_arg = trace.to_str().unwrap();
    let recorded = rift(&dir, &["--json", "--record", trace_arg]);
    let replayed = rift(&dir, &["--json", "--replay", trace_arg]);
    assert_eq!(stderr_json(&recorded), stderr_json(&replayed));
    assert!(stderr_json(&replayed).get("last_error").is_some());
}

#[test]
#[ignore = "the error path is not built yet"]
fn rift_run_reports_the_last_error_of_a_failed_run() {
    let r = run_snapshot(&request(DEEP), 1, &SharedOutput::default());
    assert_eq!(r.get("ok"), Some(&Json::Bool(false)));
    let made = last_error(&r).get("made").unwrap();
    assert_eq!(
        place(made),
        expect("app.parse", position(DEEP, "Err(\"too big\")", 0))
    );
    assert_eq!(passed(&r).len(), 2);
    assert!(r.get("trace").is_some());
}

#[test]
#[ignore = "the error path is not built yet"]
fn rift_run_reports_the_last_error_of_a_run_that_ends_with_a_nonzero_status() {
    let r = run_snapshot(&request(STATUS), 1, &SharedOutput::default());
    assert_eq!(r.get("ok"), Some(&Json::Bool(true)));
    assert_eq!(r.get("exit_status"), Some(&Json::Num("1".into())));
    assert_eq!(passed(&r).len(), 1);
}

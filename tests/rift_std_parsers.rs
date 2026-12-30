//! End-to-end tests for pure-Rift `std_regex`, `std_csv`, and `std_toml` modules.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::TestDir;
use std::process::Command;
use std::time::{Duration, Instant};

const STD_REGEX: &str = include_str!("../packages/rift-std/std_regex.rift");
const STD_CSV: &str = include_str!("../packages/rift-std/std_csv.rift");
const STD_TOML: &str = include_str!("../packages/rift-std/std_toml.rift");

fn rift() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rift"))
}

fn run_rift_project(name: &str, files: &[(&str, &str)]) -> String {
    let dir = TestDir::with_files(name, files);
    let output = rift().arg("run").arg(&*dir).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "rift run failed\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    stdout
}

#[test]
fn parser_modules_check_cleanly() {
    let dir = TestDir::with_files(
        "std-parsers-check",
        &[
            ("std_regex.rift", STD_REGEX),
            ("std_csv.rift", STD_CSV),
            ("std_toml.rift", STD_TOML),
        ],
    );
    let output = rift().arg("check").arg(&*dir).output().unwrap();
    let report = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{report}\n{stderr}");
    assert!(report.contains("0 error(s), 0 lint(s), 0 of "), "{report}");
    assert!(report.contains("example(s) failed"), "{report}");
}

#[test]
fn regex_core_syntax_captures_replace_and_split() {
    let main_src = r#"module test_regex_core
import std_regex

function must_compile(pat: Text) -> Result<std_regex.Regex, Text> {
  return std_regex.compile(pat)
}

function main() -> Result<Unit, Text>
effects { io }
{
  // Literals, dot (not matching newline), and anchors.
  const r_dot = must_compile("a.c")?
  if !std_regex.is_match(r_dot, "abc") { return Err("dot should match abc") }
  if std_regex.is_match(r_dot, "a\nc") { return Err("dot must not match newline") }

  const r_anchor = must_compile("^hello$")?
  if !std_regex.is_match(r_anchor, "hello") { return Err("anchor exact match failed") }
  if std_regex.is_match(r_anchor, "say hello") { return Err("start anchor failed") }
  if std_regex.is_match(r_anchor, "hello!") { return Err("end anchor failed") }

  const r_end = must_compile("$")?
  if std_regex.find(r_end, "abc") != Some(std_regex.Match { text: "", start: 3, end: 3 }) {
    return Err("standalone $ anchor find failed")
  }
  const r_empty_anchored = must_compile("^$")?
  if !std_regex.is_match(r_empty_anchored, "") { return Err("^$ should match empty") }
  if std_regex.is_match(r_empty_anchored, "a") { return Err("^$ should not match non-empty") }

  // Character classes: ranges, negation, leading ']', leading/trailing '-', shorthands inside classes.
  const r_cls = must_compile("[a-z0-9_]+")?
  if std_regex.find(r_cls, "!!!foo_42!!!") != Some(std_regex.Match { text: "foo_42", start: 3, end: 9 }) {
    return Err("char class match failed")
  }
  const r_neg = must_compile("[^abc]+")?
  if std_regex.find(r_neg, "abXYZc") != Some(std_regex.Match { text: "XYZ", start: 2, end: 5 }) {
    return Err("negated char class failed")
  }
  const r_bracket = must_compile("[]a-]+")?
  if std_regex.find(r_bracket, "x]a-y") != Some(std_regex.Match { text: "]a-", start: 1, end: 4 }) {
    return Err("bracket/dash char class failed")
  }
  const r_cls_short = must_compile("[\\d_]+")?
  if std_regex.find(r_cls_short, "ab_12_cd") != Some(std_regex.Match { text: "_12_", start: 2, end: 6 }) {
    return Err("shorthand in char class failed")
  }

  // Shorthands & escaped metacharacters.
  const r_sh = must_compile("^\\s*\\w+\\s+\\d+\\D\\S\\.$")?
  if !std_regex.is_match(r_sh, " \titem_1\n42x!.") { return Err("shorthands failed") }
  if std_regex.is_match(r_sh, "item 42x!a") { return Err("escaped dot failed") }
  const r_ws = must_compile("\\t\\r\\n")?
  if !std_regex.is_match(r_ws, "a\t\r\nb") { return Err("tab/cr/lf escapes failed") }

  // Alternation (leftmost-first) and non-capturing vs capturing groups.
  const r_alt1 = must_compile("a|ab")?
  if std_regex.find(r_alt1, "ab") != Some(std_regex.Match { text: "a", start: 0, end: 1 }) {
    return Err("alternation leftmost-first a|ab failed")
  }
  const r_alt2 = must_compile("ab|a")?
  if std_regex.find(r_alt2, "ab") != Some(std_regex.Match { text: "ab", start: 0, end: 2 }) {
    return Err("alternation ab|a failed")
  }
  const r_groups = must_compile("(?:https?://)([^/:]+)(?::(\\d+))?(/.*)?")?
  match std_regex.captures(r_groups, "https://example.com:8080/api/v1") {
    Some(cap) => {
      if cap.full.text != "https://example.com:8080/api/v1" { return Err("url full match wrong") }
      if list_length<Option<std_regex.Match>>(cap.groups) != 3 { return Err("url group count wrong") }
      if cap.groups[0] != Some(std_regex.Match { text: "example.com", start: 8, end: 19 }) { return Err("url host wrong") }
      if cap.groups[1] != Some(std_regex.Match { text: "8080", start: 20, end: 24 }) { return Err("url port wrong") }
      if cap.groups[2] != Some(std_regex.Match { text: "/api/v1", start: 24, end: 31 }) { return Err("url path wrong") }
    }
    None => { return Err("url captures failed") }
  }
  match std_regex.captures(r_groups, "http://rift.dev") {
    Some(cap) => {
      if cap.groups[0] != Some(std_regex.Match { text: "rift.dev", start: 7, end: 15 }) { return Err("url2 host wrong") }
      if cap.groups[1] != None { return Err("url2 port should be None") }
      if cap.groups[2] != None { return Err("url2 path should be None") }
    }
    None => { return Err("url2 captures failed") }
  }

  // Greedy vs lazy quantifiers.
  const r_greedy = must_compile("<.*>")?
  if std_regex.find(r_greedy, "<b>hi</b>") != Some(std_regex.Match { text: "<b>hi</b>", start: 0, end: 9 }) {
    return Err("greedy .* failed")
  }
  const r_lazy = must_compile("<.*?>")?
  if std_regex.find(r_lazy, "<b>hi</b>") != Some(std_regex.Match { text: "<b>", start: 0, end: 3 }) {
    return Err("lazy .*? failed")
  }
  const r_lazy_q = must_compile("a??")?
  if std_regex.find(r_lazy_q, "aaa") != Some(std_regex.Match { text: "", start: 0, end: 0 }) {
    return Err("lazy ?? failed")
  }

  // Bounded quantifiers {m}, {m,}, {m,n} and lazy {m,n}?.
  const r_b1 = must_compile("^a{3}$")?
  if std_regex.is_match(r_b1, "aa") || !std_regex.is_match(r_b1, "aaa") || std_regex.is_match(r_b1, "aaaa") {
    return Err("{3} failed")
  }
  const r_b2 = must_compile("^a{2,}$")?
  if std_regex.is_match(r_b2, "a") || !std_regex.is_match(r_b2, "aa") || !std_regex.is_match(r_b2, "aaaaa") {
    return Err("{2,} failed")
  }
  const r_b3 = must_compile("a{2,4}")?
  if std_regex.find(r_b3, "baaaaa") != Some(std_regex.Match { text: "aaaa", start: 1, end: 5 }) {
    return Err("{2,4} greedy failed")
  }
  const r_b4 = must_compile("a{2,4}?")?
  if std_regex.find(r_b4, "baaaaa") != Some(std_regex.Match { text: "aa", start: 1, end: 3 }) {
    return Err("{2,4}? lazy failed")
  }

  // Unicode character offsets match text_slice.
  const utext = "café 123 世界"
  const r_num = must_compile("\\d+")?
  match std_regex.find(r_num, utext) {
    Some(m) => {
      if m.start != 5 || m.end != 8 || text_slice(utext, m.start, m.end) != "123" {
        return Err("unicode char indices did not match text_slice")
      }
    }
    None => { return Err("unicode find failed") }
  }

  // find_all, replace, replace_all, split.
  const ms = std_regex.find_all(r_num, "x=10, y=200, z=3")
  if list_length<std_regex.Match>(ms) != 3 || ms[0].text != "10" || ms[1].text != "200" || ms[2].text != "3" {
    return Err("find_all failed")
  }
  const r_kv = must_compile("(\\w+)=(\\d+)")?
  if std_regex.replace(r_kv, "a=1 b=2", "$2:$1 ($0) $$ $9") != "1:a (a=1) $  b=2" {
    return Err("replace failed")
  }
  if std_regex.replace_all(r_kv, "a=1 b=2", "$2:$1") != "1:a 2:b" {
    return Err("replace_all failed")
  }
  const r_sep = must_compile("[,;]\\s*")?
  if std_regex.split(r_sep, "one, two;  three,four") != ["one", "two", "three", "four"] {
    return Err("split failed")
  }

  print("REGEX_CORE_OK")
  return Ok(())
}
"#;

    let out = run_rift_project(
        "std-regex-core",
        &[("main.rift", main_src), ("std_regex.rift", STD_REGEX)],
    );
    assert_eq!(out.trim(), "REGEX_CORE_OK");
}

#[test]
fn regex_capture_search_runs_in_machine_code_and_agrees_at_the_step_limit() {
    use common::modes::{run_entry, workspace};
    use rift::vm::Native;

    let source = r#"module search
import std_regex

function main() -> Result<Unit, Text> effects { io } {
  const re = std_regex.compile("(a(b|bc))$")?
  print(std_regex.replace_all(re, "aab..éabc", "$2/$1"))
  return Ok(())
}
"#;
    let ws = workspace(&[("search.rift", source), ("std_regex.rift", STD_REGEX)]);
    let entry = ws.lookup("search", "main").unwrap();
    let run = |mode, limit| run_entry(&ws, entry, Vec::new(), mode, Some(limit));
    let (expected, _) = run(Native::Off, 1_000_000);
    assert!(expected.result.is_ok(), "{expected:?}");
    assert_eq!(expected.output, "aab..ébc/abc\n");
    for limit in [1, expected.steps / 2, expected.steps - 1, expected.steps] {
        let (off, _) = run(Native::Off, limit);
        let (tir, _) = run(Native::Tir, limit);
        let (typed, stats) = run(Native::Typed, limit);
        assert_eq!(off, tir, "limit {limit}");
        assert_eq!(off, typed, "limit {limit}");
        if limit == expected.steps
            && cfg!(all(
                any(target_arch = "aarch64", target_arch = "x86_64"),
                any(target_os = "macos", target_os = "linux")
            ))
        {
            assert!(
                stats.owned_machine_entries > 0,
                "regex search fell back to the interpreter"
            );
        }
    }
}

#[test]
fn regex_boolean_search_agrees_with_capture_search() {
    let main_src = r#"module test_boolean_search
import std_regex

function main() -> Result<Unit, Text>
effects { io }
{
  const patterns = [
    "", "^", "$", "^$", "^(a|ab)c$", "(^a)|b", "(^a|b)$", "(^a)?b", "((^ab))",
    "^(a*)*b$", "((a?)*)*c", "(a|aa|aaa|aaaa)*b", "(a+?)*$", "(ab|b)+a",
    "[^a-c]+", "a.b", "(é|猫)+$", "^([a-z]+|[0-9]+)$", "\\d+\\s?", "a{0,3}b?",
    "^((a|b)*)*c", "^a(b|ba)c$", "^ab(c|d)*$", "^猫🍏$", "a*$", "(|a)*c", "^a{59}$", "^a{60}$", "^a{61}$", "^(a|b|c|ab|bc|abc)+$", "a{70}", "^(GET|POST) /[0-9]+$"
  ]
  const inputs = [
    "", "a", "b", "c", "ab", "ac", "aba", "abc", "bba", "aab", "xxb", "aaaac", "a\nb",
    "abé猫", "é猫é", "猫🍏", "🍏", "abac", "abcdcd", "123 ", "0", "GET /42", "POST /", "POST /11", "xGET /1",
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
  ]
  for pattern in patterns {
    const re = std_regex.compile(pattern)?
    for input in inputs {
      if std_regex.is_match(re, input) != (std_regex.find(re, input) != None) {
        return Err("match disagreement for " + pattern + " on " + input)
      }
    }
  }
  // Finishing a failed end assertion can leave a mark at a position
  // where the next search skips several characters.
  const tail = std_regex.compile("((a)$)")?
  if std_regex.replace_all(tail, "a..éa", "<$2>") != "a..é<a>" {
    return Err("failed end assertion affected a later start")
  }
  const branches = std_regex.compile("(^a)|(bc|b)")?
  if std_regex.replace_all(branches, "xbca", "[$1:$2]") != "x[:bc]a" {
    return Err("an anchor in one branch suppressed another branch")
  }
  const overlap = std_regex.compile("(aab)")?
  if std_regex.replace_all(overlap, "aaab", "<$1>") != "a<aab>" {
    return Err("skipped a live overlapping start")
  }
  print("MATCH_OK")
  return Ok(())
}
"#;
    let dir = TestDir::with_files(
        "std-regex-boolean",
        &[("main.rift", main_src), ("std_regex.rift", STD_REGEX)],
    );
    check_parser_build(dir, "MATCH_OK");
}

#[test]
fn regex_groups_are_those_of_the_first_match_in_priority_order() {
    // The expected spans are those of Python's `re`.
    let main_src = r#"module test_groups
import std_regex

function span(m: std_regex.Match) -> Text {
  return text_of_int(m.start) + "-" + text_of_int(m.end)
}

function main() -> Result<Unit, Text>
effects { io }
{
  const cases = [
    ["(a+)(b+)?", "xaab", "1-4 1-3 3-4"],
    ["(a|ab)(c|bcd)(d*)", "abcd", "0-4 0-1 1-4 4-4"],
    ["(?:(a)|b)*", "ab", "0-2 0-1"],
    ["(a*?)(a*)", "aaa", "0-3 0-0 0-3"],
    ["((a)|(b))+", "ab", "0-2 1-2 0-1 1-2"],
    ["(a|b)*?c", "abc", "0-3 1-2"],
    ["(?:(x)y|(x)z)", "xz", "0-2 none 0-1"],
    ["(\\w+)\\s(\\w+)$", "one two three", "4-13 4-7 8-13"],
    ["(a{1,2}?)(a*)", "aaaa", "0-4 0-1 1-4"],
    ["(é+)(.)", "bééc", "1-4 1-3 3-4"],
    ["(a)(b)(c)|(a)(b)(d)", "abd", "0-3 none none none 0-1 1-2 2-3"]
  ]
  for test in cases {
    const re = std_regex.compile(test[0])?
    const cap = match std_regex.captures(re, test[1]) { Some(c) => c None => { return Err("no match for " + test[0]) } }
    var spans = span(cap.full)
    for group in cap.groups { spans = spans + " " + match group { Some(m) => span(m) None => "none" } }
    if spans != test[2] { return Err(test[0] + " on " + test[1] + " gave " + spans) }
  }
  print("GROUPS_OK")
  return Ok(())
}
"#;
    let dir = TestDir::with_files(
        "std-regex-groups",
        &[("main.rift", main_src), ("std_regex.rift", STD_REGEX)],
    );
    check_parser_build(dir, "GROUPS_OK");
}

#[test]
fn a_regex_search_reuses_its_lists_from_one_character_to_the_next() {
    use common::modes::{run_entry, workspace};
    use rift::vm::Native;

    // Every letter starts a thread, and no thread ends in a match.
    let source = |repeats: usize| {
        let text = "some words ".repeat(repeats);
        format!(
            r#"module search
import std_regex

function main() -> Result<Unit, Text> effects {{ io }} {{
  const re = std_regex.compile("([a-z]+)@([a-z]+)")?
  print(text_of_int(list_length(std_regex.find_all(re, "{text}"))))
  return Ok(())
}}
"#
        )
    };
    let bytes = |mode: Native, repeats: usize| {
        let ws = workspace(&[
            ("search.rift", &source(repeats)),
            ("std_regex.rift", STD_REGEX),
        ]);
        let entry = ws.lookup("search", "main").unwrap();
        let run = || run_entry(&ws, entry, Vec::new(), mode, None);
        run();
        let ((outcome, _), bytes) = counting::allocated_by(run);
        assert_eq!(outcome.output, "0\n");
        bytes
    };
    for mode in [Native::Typed, Native::Tir, Native::Off] {
        let (small, large) = (bytes(mode, 1_000), bytes(mode, 3_000));
        // The code points take 8 bytes a character, more while their list grows.
        let characters = 2_000 * "some words ".len() as u64;
        let each = (large - small) / characters;
        assert!(each < 64, "{each} bytes a character in {mode:?}");
    }
}

fn check_parser_build(dir: TestDir, expected: &str) {
    let _bound = common::Bound::new("parser runs and C build", common::WAIT_BOUND);
    let run = rift().arg("run").arg(&*dir).output().unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), expected);
    let exe = dir.join("parser");
    let build = rift()
        .args(["build", "--aot-c"])
        .arg(&*dir)
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let aot = Command::new(exe).output().unwrap();
    assert!(
        aot.status.success(),
        "{}",
        String::from_utf8_lossy(&aot.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&aot.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n")
    );
}

#[test]
fn regex_zero_width_errors_and_redos_linear_time() {
    let main_src = r#"module test_regex_edge
import std_regex

function main() -> Result<Unit, Text>
effects { io }
{
  // Zero-width match safety: find_all, replace_all, split must terminate cleanly.
  const r_empty = std_regex.compile("")?
  if list_length<std_regex.Match>(std_regex.find_all(r_empty, "ab")) != 3 {
    return Err("empty find_all count wrong")
  }
  if std_regex.replace_all(r_empty, "ab", "-") != "-a-b-" {
    return Err("empty replace_all wrong")
  }
  if std_regex.split(r_empty, "ab") != ["", "a", "b", ""] {
    return Err("empty split wrong")
  }

  const r_astar = std_regex.compile("a*")?
  const astar_matches = std_regex.find_all(r_astar, "bab")
  if list_length<std_regex.Match>(astar_matches) != 4 {
    return Err("a* find_all count wrong")
  }
  if std_regex.replace_all(r_astar, "bab", "X") != "XbXXbX" {
    return Err("a* replace_all wrong")
  }
  if std_regex.split(r_astar, "bab") != ["", "b", "", "b", ""] {
    return Err("a* split wrong")
  }

  const r_start = std_regex.compile("^")?
  if list_length<std_regex.Match>(std_regex.find_all(r_start, "abc")) != 1 {
    return Err("^ find_all count wrong")
  }
  const r_nested_empty = std_regex.compile("(a*)*b")?
  if !std_regex.is_match(r_nested_empty, "aaab") || std_regex.is_match(r_nested_empty, "aaa") {
    return Err("(a*)*b failed")
  }

  // Invalid patterns must return Err.
  const bad_patterns = [
    "(unclosed",
    "unmatched)",
    "[unclosed",
    "[z-a]",
    "*bad",
    "+bad",
    "?bad",
    "a**",
    "a{5,2}",
    "a{999999}",
    "a{",
    "trailing\\",
    "((a{30}){30}){30}"
  ]
  for pat in bad_patterns {
    match std_regex.compile(pat) {
      Ok(_) => { return Err("expected compile error for: " + pat) }
      Err(_) => {}
    }
  }

  // ReDoS immunity test: ^(a+)+b$ on 80 'a's must run in linear time!
  var eighty_a = ""
  var i = 0
  while i < 80 {
    eighty_a = eighty_a + "a"
    i = i + 1
  }
  const r_redos = std_regex.compile("^(a+)+b$")?
  if std_regex.is_match(r_redos, eighty_a) {
    return Err("ReDoS pattern should not match 80 a's")
  }
  if std_regex.find(r_redos, eighty_a) != None {
    return Err("ReDoS find should be None")
  }
  if !std_regex.is_match(r_redos, eighty_a + "b") {
    return Err("ReDoS pattern should match 80 a's + b")
  }
  const r_redos2 = std_regex.compile("(a|a)+b")?
  if std_regex.is_match(r_redos2, eighty_a) {
    return Err("ReDoS alt pattern should not match")
  }

  print("REGEX_EDGE_OK")
  return Ok(())
}
"#;

    let start = Instant::now();
    let out = run_rift_project(
        "std-regex-edge",
        &[("main.rift", main_src), ("std_regex.rift", STD_REGEX)],
    );
    let elapsed = start.elapsed();
    assert_eq!(out.trim(), "REGEX_EDGE_OK");
    assert!(
        elapsed < Duration::from_secs(10),
        "ReDoS test took too long: {elapsed:?}"
    );
}

#[test]
fn csv_parsing_serialization_records_and_errors() {
    let main_src = r#"module test_csv
import std_csv

function main() -> Result<Unit, Text>
effects { io }
{
  // Empty and basic rows with LF and CRLF.
  if std_csv.parse("")? != [] { return Err("empty csv failed") }
  if std_csv.parse("a,b,c\n1,2,3\n")? != [["a", "b", "c"], ["1", "2", "3"]] {
    return Err("basic LF csv failed")
  }
  if std_csv.parse("a,b\r\n1,2\r\n")? != [["a", "b"], ["1", "2"]] {
    return Err("basic CRLF csv failed")
  }

  // Similar leading bytes must not split a different character.
  for sep in ["é", "京", "🍏", text_of_codes([0])] {
    const fields = [["è柚🍎", "a" + sep + "b", "食", ""], ["line\nbreak", "a\"b", "🧭"]]
    const encoded = std_csv.stringify_with(fields, sep)
    if std_csv.parse_with(encoded, sep)? != fields {
      return Err("Unicode separator round trip failed")
    }
  }
  if std_csv.parse("\"a\"\"\"\r\"b\"\n")? != [["a\""], ["b"]] {
    return Err("escaped quote before a line ending failed")
  }

  // Empty fields and trailing comma.
  if std_csv.parse("a,,b\n,x,\n")? != [["a", "", "b"], ["", "x", ""]] {
    return Err("empty fields failed")
  }
  if std_csv.parse(",")? != [["", ""]] {
    return Err("single comma failed")
  }

  // Quoted commas, doubled quotes, and embedded LF/CRLF.
  const complex = "\"a,b\",\"say \"\"hi\"\"\",\"line1\nline2\",\"cr\r\nlf\"\n\"\",plain"
  const parsed = std_csv.parse(complex)?
  if parsed != [["a,b", "say \"hi\"", "line1\nline2", "cr\r\nlf"], ["", "plain"]] {
    return Err("quoted complex csv failed")
  }

  // parse_records with header row.
  const recs = std_csv.parse_records("id,name,note\n1,Alice,\"hello, world\"\n2,Bob\n")?
  if list_length<Map<Text, Text>>(recs) != 2 { return Err("records length wrong") }
  if map_get<Text, Text>(recs[0], "name") != Some("Alice") { return Err("rec0 name wrong") }
  if map_get<Text, Text>(recs[0], "note") != Some("hello, world") { return Err("rec0 note wrong") }
  if map_get<Text, Text>(recs[1], "name") != Some("Bob") { return Err("rec1 name wrong") }
  if map_get<Text, Text>(recs[1], "note") != Some("") { return Err("rec1 missing col wrong") }
  if std_csv.parse_records("only,header\n")? != [] { return Err("header-only records wrong") }

  // Custom delimiter (TSV) and delimiter validation.
  const tsv = "k\tv\n\"a\tb\"\t\"c\"\"d\"\n"
  if std_csv.parse_with(tsv, "\t")? != [["k", "v"], ["a\tb", "c\"d"]] {
    return Err("tsv parse_with failed")
  }
  const bad_delims = ["", ",,", "\"", "\n", "\r"]
  for d in bad_delims {
    match std_csv.parse_with("a,b", d) {
      Ok(_) => { return Err("expected error for delimiter: " + d) }
      Err(_) => {}
    }
  }

  // Round-trip stringify -> parse (CSV and TSV).
  const rows = [
    ["name", "bio", "score"],
    ["Ada, \"Lovelace\"", "line1\nline2", "100"],
    ["Bob\tTab", "cr\r\nlf", ""]
  ]
  const csv_text = std_csv.stringify(rows)
  if std_csv.parse(csv_text)? != rows {
    return Err("csv round-trip failed")
  }
  const tsv_text = std_csv.stringify_with(rows, "\t")
  if std_csv.parse_with(tsv_text, "\t")? != rows {
    return Err("tsv round-trip failed")
  }

  // Malformed CSV inputs must return Err.
  const bad_csvs = [
    "\"unclosed",
    "a,\"unclosed\nstill open",
    "a\"b,c",
    "\"abc\"def,g",
    "\"abc\" ,g"
  ]
  for bad in bad_csvs {
    match std_csv.parse(bad) {
      Ok(_) => { return Err("expected csv error for: " + bad) }
      Err(_) => {}
    }
    match std_csv.parse_records(bad) {
      Ok(_) => { return Err("expected parse_records error for: " + bad) }
      Err(_) => {}
    }
  }

  print("CSV_OK")
  return Ok(())
}
"#;

    let dir = TestDir::with_files(
        "std-csv-test",
        &[("main.rift", main_src), ("std_csv.rift", STD_CSV)],
    );
    check_parser_build(dir, "CSV_OK");
}

#[test]
fn toml_cargo_document_features_and_errors() {
    let main_src = r##"module test_toml
import std_toml

function main() -> Result<Unit, Text>
effects { io }
{
  const doc = "# Sample Cargo-style manifest\n" +
    "[package]\n" +
    "name = \"rift-demo\"\n" +
    "version = \"0.2.0\" # inline comment\n" +
    "edition = '2024'\n" +
    "publish = false\n" +
    "authors = [\n" +
    "  \"Ada <ada@example.com>\",\n" +
    "  # comment inside array\n" +
    "  \"Grace <grace@example.com>\",\n" +
    "]\n" +
    "metadata.docs.rs = \"enabled\"\n" +
    "\"quoted.key\" = \"escaped\\n\\t\\\"\\\\\\u00E9\"\n" +
    "literal_path = 'C:\\Users\\rift'\n" +
    "desc = \"\"\"\n" +
    "Line 1\n" +
    "Line 2 with \"\"quotes\"\" and \\\n" +
    "   continuation\"\"\"\n" +
    "raw_block = '''\n" +
    "no \\n escapes here 'ok'''\n" +
    "\n" +
    "[numbers]\n" +
    "dec = 1_000_000\n" +
    "neg = -42\n" +
    "pos = +7\n" +
    "hex = 0xdead_beef\n" +
    "oct = 0o755\n" +
    "bin = 0b1101_0110\n" +
    "pi = 3.14_15\n" +
    "sci = 2.5e-2\n" +
    "flag = true\n" +
    "\n" +
    "[dependencies]\n" +
    "serde = { version = \"1.0\", features = [\"derive\", \"std\"], optional = true }\n" +
    "\n" +
    "[[bin]]\n" +
    "name = \"cli\"\n" +
    "path = \"src/main.rs\"\n" +
    "[bin.meta]\n" +
    "priority = 1\n" +
    "\n" +
    "[[bin]]\n" +
    "name = \"worker\"\n" +
    "path = \"src/worker.rs\"\n" +
    "\n" +
    "[deep.child]\n" +
    "x = 10\n" +
    "[deep]\n" +
    "y = 20\n"

  const root = std_toml.parse(doc)?

  // get_path lookups.
  if std_toml.get_path(root, "package.name") != Some(std_toml.TomlValue.Str("rift-demo")) {
    return Err("package.name mismatch")
  }
  if std_toml.get_path(root, "package.metadata.docs.rs") != Some(std_toml.TomlValue.Str("enabled")) {
    return Err("dotted key lookup failed")
  }
  if std_toml.get_path(root, "dependencies.serde.version") != Some(std_toml.TomlValue.Str("1.0")) {
    return Err("inline table path lookup failed")
  }
  if std_toml.get_path(root, "dependencies.serde.optional") != Some(std_toml.TomlValue.Bool(true)) {
    return Err("inline table bool failed")
  }
  if std_toml.get_path(root, "deep.child.x") != Some(std_toml.TomlValue.Int(10)) {
    return Err("deep.child.x failed")
  }
  if std_toml.get_path(root, "deep.y") != Some(std_toml.TomlValue.Int(20)) {
    return Err("implicit super-table reopening failed")
  }
  if std_toml.get_path(root, "package.nonexistent") != None {
    return Err("missing path should be None")
  }

  // Typed getters on [package].
  const pkg = match std_toml.get_table(root, "package") {
    Some(t) => t
    None => { return Err("missing [package]") }
  }
  if std_toml.get_text(pkg, "edition") != Some("2024") { return Err("edition wrong") }
  if std_toml.get_bool(pkg, "publish") != Some(false) { return Err("publish wrong") }
  if std_toml.get_text(pkg, "quoted.key") != Some("escaped\n\t\"\\é") {
    return Err("quoted key escapes wrong")
  }
  if std_toml.get_text(pkg, "literal_path") != Some("C:\\Users\\rift") {
    return Err("literal string wrong")
  }
  if std_toml.get_text(pkg, "desc") != Some("Line 1\nLine 2 with \"\"quotes\"\" and continuation") {
    return Err("multiline basic string wrong")
  }
  if std_toml.get_text(pkg, "raw_block") != Some("no \\n escapes here 'ok") {
    return Err("multiline literal string wrong")
  }
  match std_toml.get_array(pkg, "authors") {
    Some(arr) => {
      if list_length<std_toml.TomlValue>(arr) != 2 { return Err("authors count wrong") }
    }
    None => { return Err("missing authors") }
  }
  if std_toml.get_int(pkg, "name") != None { return Err("type mismatch get_int should be None") }

  // Numbers.
  const nums = match std_toml.get_table(root, "numbers") {
    Some(t) => t
    None => { return Err("missing [numbers]") }
  }
  if std_toml.get_int(nums, "dec") != Some(1000000) { return Err("dec int wrong") }
  if std_toml.get_int(nums, "neg") != Some(-42) { return Err("neg int wrong") }
  if std_toml.get_int(nums, "pos") != Some(7) { return Err("pos int wrong") }
  if std_toml.get_int(nums, "hex") != Some(3735928559) { return Err("hex int wrong") }
  if std_toml.get_int(nums, "oct") != Some(493) { return Err("oct int wrong") }
  if std_toml.get_int(nums, "bin") != Some(214) { return Err("bin int wrong") }
  if std_toml.get_float(nums, "pi") != Some(3.1415) { return Err("pi float wrong") }
  if std_toml.get_float(nums, "sci") != Some(0.025) { return Err("sci float wrong") }
  if std_toml.get_bool(nums, "flag") != Some(true) { return Err("flag bool wrong") }

  // [[bin]] array of tables + [bin.meta] subtable on first entry.
  const bins = match std_toml.get_array(root, "bin") {
    Some(xs) => xs
    None => { return Err("missing [[bin]]") }
  }
  if list_length<std_toml.TomlValue>(bins) != 2 { return Err("bin count wrong") }
  match bins[0] {
    std_toml.TomlValue.Table(b0) => {
      if std_toml.get_text(b0, "name") != Some("cli") { return Err("bin[0].name wrong") }
      if std_toml.get_path(b0, "meta.priority") != Some(std_toml.TomlValue.Int(1)) {
        return Err("bin[0].meta.priority wrong")
      }
    }
    _ => { return Err("bin[0] not table") }
  }
  match bins[1] {
    std_toml.TomlValue.Table(b1) => {
      if std_toml.get_text(b1, "name") != Some("worker") { return Err("bin[1].name wrong") }
    }
    _ => { return Err("bin[1] not table") }
  }

  // Editing a child keeps key order and affects only the current array element.
  const nested = std_toml.parse("first=1\na.b=2\nlast=3\na.c=4\n[[a.rows]]\nid=5\n[a.rows.meta]\nx=6\n[[a.rows]]\nid=7\n[a.rows.meta]\nx=8\n")?
  if map_keys<Text, std_toml.TomlValue>(nested) != ["first", "a", "last"] {
    return Err("nested update moved a root key")
  }
  const rows = match std_toml.get_path(nested, "a.rows") {
    Some(std_toml.TomlValue.Array(xs)) => xs
    _ => { return Err("missing nested rows") }
  }
  var ids: List<I64> = []
  for row in rows {
    match row {
      std_toml.TomlValue.Table(t) => {
        match std_toml.get_path(t, "meta.x") {
          Some(std_toml.TomlValue.Int(x)) => { ids = list_push<I64>(ids, x) }
          _ => { return Err("missing nested value") }
        }
      }
      _ => { return Err("expected a table") }
    }
  }
  if ids != [6, 8] { return Err("nested values changed") }

  // Error cases: duplicate keys, bad headers, unclosed strings, invalid numbers, inline extensions.
  const bad_tomls = [
    "a = 1\na = 2\n",
    "a = { x = 1, x = 2 }\n",
    "[a]\nx = 1\n[a]\ny = 2\n",
    "a = { x = 1 }\n[a.b]\ny = 2\n",
    "a = { x = 1 }\na.y = 2\n",
    "a.b = 1\n[a]\nc = 2\n",
    "a = [1, 2]\n[[a]]\nx = 1\n",
    "s = \"unclosed\n",
    "s = 'unclosed\n",
    "s = \"\"\"unclosed",
    "s = \"bad \\q escape\"\n",
    "s = \"\\uD800\"\n",
    "[unclosed\n",
    "[[unclosed]\n",
    "[]\n",
    "[a] trailing\n",
    "n = 01\n",
    "n = 1__0\n",
    "n = 1_\n",
    "n = 999999999999999999999999999\n",
    "f = 1.\n",
    "f = .5\n",
    "t = { a = 1, }\n"
  ]
  for bad in bad_tomls {
    match std_toml.parse(bad) {
      Ok(_) => { return Err("expected TOML error for: " + bad) }
      Err(_) => {}
    }
  }

  print("TOML_OK")
  return Ok(())
}
"##;

    let out = run_rift_project(
        "std-toml-test",
        &[("main.rift", main_src), ("std_toml.rift", STD_TOML)],
    );
    assert_eq!(out.trim(), "TOML_OK");
}

#[test]
fn toml_comments_strings_and_signed_limits() {
    let src = r###"module test_layout
import std_toml

function main() -> Result<Unit, Text> effects { io } {
  const doc = "#\tλ\r\nn = [\r\n# one\r\n+9_223_372_036_854_775_807, # max\r\n" +
    " -9223372036854775808,\n] # min\n" +
    "a = \"\"\"\r\none\\ \t\r\n \n\ttwo\r\nthree\"\"\"\"\"\n" +
    "b = '''\n# one\\\r\ntwo''''\r\n# end"
  const root = std_toml.parse(doc)?
  const bounds = [std_toml.TomlValue.Int(9223372036854775807), std_toml.TomlValue.Int(-9223372036854775808)]
  if std_toml.get_array(root, "n") != Some(bounds) { return Err("integer limits") }
  if std_toml.get_text(root, "a") != Some("onetwo\nthree\"\"") { return Err("basic string") }
  if std_toml.get_text(root, "b") != Some("# one\\\ntwo'") { return Err("literal string") }

  var i = 0
  while i <= 127 {
    if (i < 32 && i != 9 && i != 10 && i != 13) || i == 127 {
      const bad = "# bad" + text_of_codes([i]) + "\n"
      for prefix in ["", "a = 1 ", "[table] ", "a = [1, ", "a = [1 ", "a = ["] {
        const suffix = if text_contains(prefix, "a = [") { "]" } else { "" }
        match std_toml.parse("# ok\r\n" + prefix + bad + suffix) {
          Ok(_) => { return Err("accepted a control character") }
          Err(msg) => {
            if msg != "line 2: control character not allowed" { return Err(msg) }
          }
        }
      }
    }
    i = i + 1
  }
  for s in ["\r", " # note\r", "n = 1\r", "n = [\r]", "n = [1,\r2]", "n = [1\r]"] {
    match std_toml.parse("\n# ok\r\n" + s) {
      Ok(_) => { return Err("accepted a bare carriage return") }
      Err(msg) => {
        if msg != "line 3: bare carriage return is not allowed" { return Err(msg) }
      }
    }
  }
  for n in ["9223372036854775808", "-9_223_372_036_854_775_809", "+0_1", "1__2", "9223372036854775808_"] {
    match std_toml.parse("n = " + n) {
      Ok(_) => { return Err("accepted " + n) }
      Err(msg) => {
        if n == "9223372036854775808_" && msg != "line 1: invalid underscore in number" { return Err(msg) }
      }
    }
  }
  print("LAYOUT_OK")
  return Ok(())
}
"###;
    let dir = TestDir::with_files(
        "std-toml-layout",
        &[("test.rift", src), ("std_toml.rift", STD_TOML)],
    );
    check_parser_build(dir, "LAYOUT_OK");
}

#[test]
fn toml_tables_and_arrays_grow_in_proportion_to_the_input() {
    use rift::host::LiveHost;
    use rift::vm::{self, Limits};
    use std::fmt::Write;

    let src = r#"module t
import std_toml
function main() -> Result<Unit, Text> effects { env, io } {
  const root = std_toml.parse(program_args()[0])?
  print(text_of_int(map_size<Text, std_toml.TomlValue>(root)))
  return Ok(())
}
"#;
    let ws = common::build(&[("t.rift", src), ("std_toml.rift", STD_TOML)]);
    assert!(ws.errors().is_empty(), "{:?}", ws.errors());
    let entry = ws.lookup("t", "main").unwrap();
    let run = |text: String, keys: u64| {
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false).with_args(vec![text]);
        let (_, bytes) = counting::allocated_by(|| {
            vm::run(&ws, entry, Vec::new(), &mut host, Limits::default()).unwrap()
        });
        drop(host);
        assert_eq!(out, format!("{keys}\n").as_bytes());
        bytes
    };
    // Compile once before counting either size.
    run(String::new(), 0);
    for case in ["flat", "section", "dotted", "headers", "array"] {
        common::assert_linear(case, 256, |n| {
            let mut text = String::new();
            if case == "section" {
                text.push_str("[section]\n");
            }
            for i in 0..n {
                match case {
                    "flat" | "section" => writeln!(text, "k{i} = {i}"),
                    "dotted" => writeln!(text, "group.k{i} = {i}"),
                    "headers" => writeln!(text, "[pkg{i}]\nid = {i}"),
                    "array" => writeln!(text, "[[products]]\nid = {i}"),
                    _ => unreachable!(),
                }
                .unwrap();
            }
            run(
                text,
                if matches!(case, "flat" | "headers") {
                    n
                } else {
                    1
                },
            )
        });
    }
}

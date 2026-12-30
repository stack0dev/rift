//! The search in the text built-ins (`src/search.rs`): its results against the built-ins
//! as they were written on the standard library, and the bound on its work.

mod common;

use common::*;
use rift::host::LiveHost;
use rift::search;
use rift::value::Value;
use rift::vm::{self, Limits};

/// `text_find` as it was before `src/search.rs`, the reference for the new one.
fn old_find(s: &str, ascii: bool, part: &str) -> Option<i64> {
    let b = s.find(part)?;
    Some(if ascii { b } else { s[..b].chars().count() } as i64)
}

/// `text_split` and `text_replace` as they were: the parts, each with its ASCII flag.
fn old_split(s: &str, ascii: bool, separator: &str) -> Vec<(String, bool)> {
    s.split(separator)
        .map(|p| (p.to_string(), ascii || p.is_ascii()))
        .collect()
}

fn old_replace(s: &str, ascii: bool, from: &str, to: &str) -> (String, bool) {
    let out = s.replace(from, to);
    let out_ascii = (ascii && to.is_ascii()) || out.is_ascii();
    (out, out_ascii)
}

fn text_and_flag(v: &Value) -> (String, bool) {
    let (s, ascii) = v.as_text_ascii();
    (s.to_string(), ascii)
}

fn found_position(v: &Value) -> Option<i64> {
    match v {
        Value::Variant(0, Some(values)) => Some(values[0].as_int()),
        Value::Variant(1, None) => None,
        other => panic!("not an Option<I64>: {other:?}"),
    }
}

/// Asserts that the built-ins give what the old ones gave for `s` and `part`.
fn builtins_agree(s: &str, part: &str) {
    let ascii = s.is_ascii();
    assert_eq!(
        found_position(&rift::text::find(s, ascii, part)),
        old_find(s, ascii, part),
        "text_find {part:?} in {s:?}"
    );
    assert_eq!(search::find(s, part).is_some(), s.contains(part));
    assert_eq!(search::contains(s, part), s.contains(part));
    if part.is_empty() {
        return;
    }
    let whole = Value::text(s);
    let parts = rift::text::split(&whole, part).unwrap();
    let parts: Vec<_> = parts.as_list().iter().map(|p| text_and_flag(&p)).collect();
    assert_eq!(
        parts,
        old_split(s, ascii, part),
        "text_split {s:?} at {part:?}"
    );
    for to in ["", "-", "é"] {
        let out = rift::text::replace(&whole, part, to).unwrap();
        assert_eq!(text_and_flag(&out), old_replace(s, ascii, part, to));
    }
}

#[test]
fn the_builtins_give_the_old_results() {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut below = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let alphabets: [&[char]; 3] = [&['a', 'b'], &['a', ';', '1', ' '], &['a', 'é', '日', '😀']];
    for alphabet in alphabets {
        for _ in 0..5_000 {
            let len = below(120);
            let text: Vec<char> = (0..len).map(|_| alphabet[below(alphabet.len())]).collect();
            let m = below(8);
            let part: String = if below(2) == 0 && m <= len {
                let at = below(len - m + 1);
                text[at..at + m].iter().collect()
            } else {
                (0..m).map(|_| alphabet[below(alphabet.len())]).collect()
            };
            let text: String = text.into_iter().collect();
            builtins_agree(&text, &part);
        }
    }
    let line: String = (0..2000).map(|i| format!("line {i};")).collect();
    for part in [
        "line 0;",
        "line 1999;",
        "line 1000;",
        "line 2000;",
        "e 19",
        ";",
    ] {
        builtins_agree(&line, part);
    }
}

#[test]
fn a_search_of_a_periodic_text_charges_linear_work() {
    // Every second position passes the two-byte test and fails the full comparison,
    // so without the change to `str::find` the work is quadratic.
    assert_linear("bytes charged for abab… and abab…abb", 4_000, |n| {
        let text = "ab".repeat(n as usize);
        let needle = "ab".repeat(n as usize / 4) + "b";
        let (at, work) = search::find_work(&text, &needle);
        assert_eq!(at, None);
        assert!(work.changed);
        work.charged
    });
    assert_linear("bytes charged for aab… and aab…ab", 4_000, |n| {
        let text = "aab".repeat(n as usize);
        let needle = "aab".repeat(16) + "ab";
        let (at, work) = search::find_work(&text, &needle);
        assert_eq!(at, text.find(&needle[..]));
        assert!(work.changed);
        work.charged
    });
}

/// Runs `t.main` with `body` and returns its output.
fn run(body: &str) -> String {
    let src = format!("module t\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n");
    let ws = build(&[("t.rift", &src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "the program has errors: {errors:#?}");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let main = ws.lookup("t", "main").unwrap();
    vm::run(&ws, main, Vec::new(), &mut host, Limits::default()).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn programs_search_long_texts_at_the_first_and_last_positions() {
    let body = r#"
  const text = "needle; a text longer than sixteen bytes, ñ日, ends with needle;"
  for part in ["needle;", "ends with needle;", "ñ日", "日,", "absent", "s"] {
    const at = match text_find(text, part) {
      Some(i) => text_of_int(i)
      None => "none"
    }
    const contains = if text_contains(text, part) { "yes" } else { "no" }
    const parts = text_of_int(list_length<Text>(text_split(text, part)))
    print(at + " " + contains + " " + parts + " " + text_replace(text, part, "_"))
  }"#;
    let text = "needle; a text longer than sixteen bytes, ñ日, ends with needle;";
    let expected: String = ["needle;", "ends with needle;", "ñ日", "日,", "absent", "s"]
        .iter()
        .map(|part| {
            let at = old_find(text, false, part).map_or("none".to_string(), |i| i.to_string());
            let contains = if text.contains(part) { "yes" } else { "no" };
            let parts = text.split(part).count();
            format!("{at} {contains} {parts} {}\n", text.replace(part, "_"))
        })
        .collect();
    assert_eq!(run(body), expected);
}

#[test]
fn repeated_search_keeps_character_positions_and_the_first_match() {
    let body = r#"
  var prefix = "é日"
  var i = 0
  while i < 16 {
    prefix = prefix + prefix
    i = i + 1
  }
  const text = prefix + "first日second:first日second"
  var hits = 0
  var n = 0
  while n < 30 {
    if text_contains(text, "first日second") { hits = hits + 1 }
    n = n + 1
  }
  print(text_of_int(hits))
  match text_find(text, "first日second") {
    Some(at) => print(text_of_int(at))
    None => print("missing")
  }
  for start in [0, 131072, 131073, 131085, 131086] {
    match text_find_from(text, "first日second", start) {
      Some(at) => print(text_of_int(at))
      None => print("missing")
    }
  }"#;
    assert_eq!(
        run(body),
        "30\n131072\n131072\n131072\n131085\n131085\nmissing\n"
    );
}

#[test]
fn repeated_unicode_positions_and_range_errors_match_both_interpreters() {
    use common::modes::{run_entry, workspace};
    use vm::Native;
    let source = r#"module t
function query(text: Text, other: Text, at: I64, search: Bool) -> I64 {
  var i = 0
  var total = 0
  while i < 400 {
    const p = i * 107 % text_length(text)
    const q = text_length(other) - i - 1
    const item = text_slice(other, q, q + 1)
    match text_find_from(text, item, p) {
      Some(n) => { total = total + n }
      None => {}
    }
    i = i + 1
  }
  if search {
    return match text_find_from(text, "", at) {
      Some(n) => total + n
      None => -1
    }
  }
  return total + text_length(text_slice(text, at, at))
}
"#;
    let ws = workspace(&[("t.rift", source)]);
    let entry = ws.lookup("t", "query").unwrap();
    let a = Value::text(&"aé界🤖".repeat(128));
    let b = Value::text(&"🇯🇵a\u{301}".repeat(128));
    for at in [-1, 0, 383, 511, 512, 513, i64::MAX] {
        for search in [true, false] {
            let run = |native, limit| {
                run_entry(
                    &ws,
                    entry,
                    vec![a.clone(), b.clone(), Value::Int(at), Value::Bool(search)],
                    native,
                    limit,
                )
                .0
            };
            let expected = run(Native::Off, None);
            assert_eq!(expected.result.is_ok(), (0..=512).contains(&at));
            for mode in [Native::Tir, Native::Typed] {
                assert_eq!(expected, run(mode, None));
                if at == 512 {
                    for limit in [1, 200, expected.steps - 1] {
                        assert_eq!(run(Native::Off, Some(limit)), run(mode, Some(limit)));
                    }
                }
            }
        }
    }
}

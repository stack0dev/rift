//! `json_parse`, `json_text`, and the prelude's `Json` union.

mod common;

use common::*;
use rift::host::LiveHost;
use rift::vm::{self, Limits};

fn run(body: &str) -> String {
    let src = format!(
        "module t\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n\nfunction show(text: Text) -> Text {{\n  match json_parse(text) {{\n    Ok(j) => {{\n      return json_text(j)\n    }}\n    Err(m) => {{\n      return m\n    }}\n  }}\n}}\n"
    );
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
    drop(host);
    String::from_utf8(out).unwrap()
}

/// `show` on each JSON text, one per line.
fn round_trip(texts: &[&str]) -> Vec<String> {
    let body: Vec<String> = texts
        .iter()
        .map(|t| {
            let mut quoted = String::new();
            rift::json::string(&mut quoted, t);
            format!("  print(show({quoted}))")
        })
        .collect();
    run(&body.join("\n"))
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn values_round_trip() {
    let got = round_trip(&[
        "null",
        " true ",
        "[1, -0, 2.5, 1e3, -1.5E-2, 9223372036854775807, 9223372036854775808]",
        r#""a\"b\\c\né😀\t\u0001""#,
        r#"{"z": 1, "a": {"b": []}, "z": 2}"#,
        "{}",
        "1e400",
    ]);
    assert_eq!(
        got,
        [
            "null",
            "true",
            "[1,0,2.5,1000.0,-0.015,9223372036854775807,9.223372036854776e18]",
            r#""a\"b\\c\né😀\t\u0001""#,
            r#"{"z":2,"a":{"b":[]}}"#,
            "{}",
            "null",
        ]
    );
}

#[test]
fn invalid_text_is_an_error_value() {
    let bad = [
        "",
        "[1,",
        "01",
        "1.",
        "-",
        "1e",
        "1.2.3",
        "+1",
        "\"tab\there\"",
        r#""\u+041""#,
        r#""\ud800""#,
        "[1] 2",
        "nul",
    ];
    let got = round_trip(&bad);
    assert_eq!(got.len(), bad.len());
    for (text, line) in bad.iter().zip(&got) {
        assert!(line.starts_with("invalid JSON: "), "{text:?} gave {line}");
    }
}

#[test]
fn nesting_is_limited_when_reading_but_not_when_writing() {
    let deep_ok = format!("{}{}", "[".repeat(512), "]".repeat(512));
    let too_deep = format!("{}{}", "[".repeat(600), "]".repeat(600));
    let got = round_trip(&[&deep_ok, &too_deep]);
    assert_eq!(got[0], deep_ok);
    assert_eq!(got[1], "invalid JSON: JSON is nested too deeply");
    // A value built by the program can be deeper than any text the reader accepts.
    let out = run(
        "  var j = Json.Null\n  var i = 0\n  while i < 200000 {\n    j = Json.Array([j])\n    i = i + 1\n  }\n  print(text_of_int(text_length(json_text(j))))",
    );
    assert_eq!(out, format!("{}\n", 200000 * 2 + 4));
}

#[test]
fn programs_build_and_read_json() {
    let out = run(r#"  var fields = map_empty<Text, Json>()
  fields = map_set<Text, Json>(fields, "name", Json.Text("Ada"))
  fields = map_set<Text, Json>(fields, "age", Json.Int(36))
  fields = map_set<Text, Json>(fields, "score", Json.Float(0.0 / 0.0))
  fields = map_set<Text, Json>(fields, "tags", Json.Array([Json.Bool(false), Json.Null]))
  print(json_text(Json.Object(fields)))
  match json_parse("{\"n\": 41}") {
    Ok(j) => {
      match j {
        Json.Object(m) => {
          match map_get<Text, Json>(m, "n") {
            Some(n) => {
              match n {
                Json.Int(i) => print(text_of_int(i + 1))
                _ => print("not an integer")
              }
            }
            None => print("no n")
          }
        }
        _ => print("not an object")
      }
    }
    Err(m) => print(m)
  }"#);
    assert_eq!(
        out,
        "{\"name\":\"Ada\",\"age\":36,\"score\":null,\"tags\":[false,null]}\n42\n"
    );
}

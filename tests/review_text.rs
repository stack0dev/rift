//! Tests from the text review.

mod common;

use common::*;
use rift::host::{LiveHost, Trace, TraceArg, TraceEntry, read_trace, write_trace};
use rift::tasks::TaskId;
use rift::value::Value;
use rift::vm::{self, Limits};

fn run(body: &str) -> Result<String, String> {
    let src = format!("module t\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n");
    let ws = build(&[("t.rift", &src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "the program has errors: {errors:#?}");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let result = vm::run(
        &ws,
        ws.lookup("t", "main").unwrap(),
        Vec::new(),
        &mut host,
        Limits::default(),
    );
    result
        .map(|_| String::from_utf8(out).unwrap())
        .map_err(|trap| trap.message)
}

#[test]
fn f64_text_reads_back_as_the_same_number() {
    // The review found that the guide promised the shortest text; `1000000.0` is
    // longer than `1e6`. The guide now describes the notation actually used.
    let out = run(r#"
        for value in [1000000.0, 0.0001, 0.00001, 10000000000000000.0, 0.1 + 0.2, -0.0] {
            const shown = text_of_f64(value)
            match f64_of_text(shown) {
                Some(back) => {
                    if back == value { print(shown) }
                }
                None => print("parse failed")
            }
        }
        "#)
    .unwrap();
    assert_eq!(
        out,
        "1000000.0\n0.0001\n1e-5\n1e16\n0.30000000000000004\n-0.0\n"
    );
}

#[test]
fn trace_text_flags_match_the_decoded_contents() {
    let samples = ["", "abc", "éa", "日本語", "😀x", "a\0b"];
    let trace = Trace {
        waiting: false,
        stopped: None,
        returned: None,
        entry: "t.main".into(),
        program: "review".into(),
        entries: samples
            .iter()
            .map(|s| TraceEntry {
                channel: None,
                task: TaskId::root(),
                effect: "sample".into(),
                args: vec![TraceArg::Value(Value::text(s))],
                result: Ok(Value::List(vec![Value::text(s)].into())),
            })
            .collect(),
    };
    let decoded = read_trace(&write_trace(&trace)).unwrap();
    for (entry, expected) in decoded.entries.iter().zip(samples) {
        let listed = entry.result.as_ref().unwrap().as_list().get(0).unwrap();
        for value in [entry.args[0].value().unwrap(), &listed] {
            let (s, ascii) = value.as_text_ascii();
            assert_eq!(s, expected);
            assert_eq!(ascii, s.is_ascii());
            assert_eq!(rift::text::length(s, ascii), s.chars().count());
            for (i, c) in s.chars().enumerate() {
                assert_eq!(
                    rift::text::slice(s, ascii, i as i64, i as i64 + 1).unwrap(),
                    Value::text(&c.to_string())
                );
            }
        }
    }
}

#[test]
fn unicode_results_keep_character_positions() {
    let out = run(r#"
        for value in [
            "é" + "a",
            text_join(["é", "a"], ""),
            text_replace("xa", "x", "é"),
            text_lower("ÉA"),
            text_trim("  éa  "),
            text_split("éa,x", ",")[0],
            text_of_codes([233, 97])
        ] {
            print(text_of_int(text_length(value)))
            print(text_slice(value, 1, 2))
            match text_find(value, "a") {
                Some(index) => print(text_of_int(index))
                None => print("missing")
            }
        }
        print(text_slice(text_upper("ıa"), 0, 2))
        print(text_slice(text_join(["abc"], "é"), 1, 2))
        if "😀" > "日" && "é" >= "é" && "a" <= "ab" { print("ordered") }
        "#)
    .unwrap();
    assert_eq!(out, "2\na\n1\n".repeat(7) + "IA\nb\nordered\n");
}

//! Tests from the JSON review, and of plan 066: `json_parse` builds values straight from
//! the text, and `json_text` writes into the text's own allocation.
//!
//! This test binary counts the allocations of each thread (`common/counting.rs`).

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::*;
use rift::host::{LiveHost, Trace, TraceArg, TraceEntry, read_trace, write_trace};
use rift::json;
use rift::json_value;
use rift::tasks::TaskId;
use rift::value::Value;
use rift::vm::{self, Limits};

fn run(body: &str) -> String {
    let src = format!("module t\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n");
    let ws = build(&[("t.rift", &src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "the program has errors: {errors:#?}");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    vm::run(
        &ws,
        ws.lookup("t", "main").unwrap(),
        Vec::new(),
        &mut host,
        Limits::default(),
    )
    .unwrap();
    drop(host);
    String::from_utf8(out).unwrap()
}

fn parsed(text: &str) -> Value {
    match json_value::parse(text) {
        Value::Variant(0, Some(fields)) => fields[0].clone(),
        other => panic!("parse failed for {text:?}: {other:?}"),
    }
}

#[test]
fn empty_containers_must_not_exceed_512_levels() {
    let mut body = String::new();
    for (open, close) in [("[", "]"), ("{\"k\":", "}")] {
        for leaf in ["[]", "{}"] {
            // 511 parents plus the empty leaf reach the documented limit.
            let at_limit = format!("{}{leaf}{}", open.repeat(511), close.repeat(511));
            assert!(json::parse(&at_limit).is_ok());
            let too_deep = format!("{}{leaf}{}", open.repeat(512), close.repeat(512));
            let mut quoted = String::new();
            json::string(&mut quoted, &too_deep);
            body.push_str(&format!(
                "match json_parse({quoted}) {{\n  Ok(_) => print(\"accepted\")\n  Err(_) => print(\"rejected\")\n}}\n"
            ));
        }
    }
    assert_eq!(run(&body), "rejected\nrejected\nrejected\nrejected\n");
}

#[test]
fn number_tags_and_float_bits_survive_text() {
    for (text, expected) in [
        ("-0", Value::variant(2, vec![Value::Int(0)])),
        (
            "9223372036854775807",
            Value::variant(2, vec![Value::Int(i64::MAX)]),
        ),
        (
            "-9223372036854775808",
            Value::variant(2, vec![Value::Int(i64::MIN)]),
        ),
        (
            "9223372036854775808",
            Value::variant(3, vec![Value::F64(9223372036854775808.0)]),
        ),
        ("1e0", Value::variant(3, vec![Value::F64(1.0)])),
    ] {
        assert_eq!(parsed(text), expected, "{text}");
    }
    for f in [
        0.0,
        -0.0,
        1.0,
        f64::MAX,
        f64::MIN,
        f64::MIN_POSITIVE,
        f64::from_bits(1),
        0.1,
    ] {
        let text = json_value::to_text(&Value::variant(3, vec![Value::F64(f)]));
        let Value::Variant(3, Some(fields)) = parsed(text.as_text()) else {
            panic!("float tag was lost: {text:?}");
        };
        assert_eq!(fields[0].as_f64().to_bits(), f.to_bits());
    }
    for text in ["1e400", "-1e400", &"9".repeat(10000)] {
        let Value::Variant(3, Some(fields)) = parsed(text) else {
            panic!("expected Float");
        };
        assert!(fields[0].as_f64().is_infinite());
    }
}

#[test]
fn escapes_and_object_keys_keep_values_and_ascii_flags() {
    for text in [
        r#""\u0000\b\f\n\r\t\"\\\/""#,
        r#""\u007f\u0080\ud800\udc00\udbff\udfff""#,
        r#"{"\u00e9":"😀","ascii":"\u0001","\ud83d\ude00":false}"#,
        r#"{"a":0,"\u0061":1,"z":2}"#,
    ] {
        let value = parsed(text);
        let written = json_value::to_text(&value);
        let (s, ascii) = written.as_text_ascii();
        assert_eq!(ascii, s.is_ascii());
        assert!(json::parse(s).is_ok());
        assert_eq!(parsed(s), value);
    }
    assert_eq!(
        parsed(r#""\ud83d\ude00""#),
        Value::variant(4, vec![Value::text("😀")])
    );
    assert_eq!(
        json_value::to_text(&parsed(r#"{"a":0,"\u0061":1,"z":2}"#)).as_text(),
        r#"{"a":1,"z":2}"#
    );
}

#[test]
fn invalid_grammar_is_rejected_without_panics() {
    for text in [
        "00",
        "-01",
        ".1",
        "1.",
        "1e+",
        "1e-",
        "--1",
        "NaN",
        "Infinity",
        "[0,]",
        "{\"a\":0,}",
        "[true false]",
        "truefalse",
        "/*x*/0",
        "0\u{b}",
        r#""\u+041""#,
        r#""\u-041""#,
        r#""\u００００""#,
        r#""\é""#,
        r#""\ud800\u0041""#,
    ] {
        assert!(json::parse(text).is_err(), "accepted {text:?}");
        assert!(matches!(json_value::parse(text), Value::Variant(1, _)));
    }
    for c in 0..32u8 {
        let text = format!("\"{}\"", char::from(c));
        assert!(json::parse(&text).is_err(), "accepted control {c}");
    }
}

#[test]
fn strict_reader_accepts_written_traces() {
    let trace = Trace {
        waiting: false,
        stopped: None,
        returned: None,
        entry: "t.main".into(),
        program: "review".into(),
        entries: [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.0]
            .into_iter()
            .map(|f| TraceEntry {
                channel: None,
                task: TaskId::root(),
                effect: "sample".into(),
                args: [Value::F64(f), Value::text("\0\n\té😀")]
                    .map(TraceArg::Value)
                    .into(),
                result: Ok(Value::Int(i64::MIN)),
            })
            .collect(),
    };
    let back = read_trace(&write_trace(&trace)).unwrap();
    for (before, after) in trace.entries.iter().zip(&back.entries) {
        assert_eq!(
            before.args[0].value().unwrap().as_f64().to_bits(),
            after.args[0].value().unwrap().as_f64().to_bits()
        );
        assert_eq!(before.args[1], after.args[1]);
        assert_eq!(before.result, after.result);
    }
}

/// The document of `bench/lang/rift/json.rift` with `n` records.
fn records(n: usize) -> String {
    let items: Vec<String> = (0..n)
        .map(|i| {
            format!(
                r#"{{"id":{i},"name":"item {i}","price":{:?},"tags":["a",{}]}}"#,
                (i % 1000) as f64 / 4.0,
                i % 2 == 0
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

#[test]
fn json_parse_keeps_every_allocation_it_makes_but_a_few_per_document() {
    let text = records(1000);
    let live = counting::live();
    let (value, made) = counting::made_by(|| json_value::parse(&text));
    let held = (counting::live() - live) as u64;
    // The reader's stack of items and its table of keys are made and freed once. A map
    // has no hash index (plan 069), which made 1 more per object, and reading into a
    // `Json` tree first made and freed 17 more per record.
    assert!(made - held <= 8, "made {made}, held {held}");
    drop(value);
    assert_eq!(counting::live(), live);
}

#[test]
fn json_writer_resumes_each_container_and_keeps_key_order() {
    for padding in ["", &" ".repeat(300)] {
        let input = format!(
            r#"{padding}{{"a":0,"é":[[],{{}},[1,{{"b":[]}},2]],"a":-9223372036854775808,"last":true}}"#
        );
        let text = json_value::to_text(&parsed(&input));
        assert_eq!(
            text.as_text_ascii(),
            (
                r#"{"a":-9223372036854775808,"é":[[],{},[1,{"b":[]},2]],"last":true}"#,
                false
            )
        );
    }
}

#[test]
fn json_text_makes_a_fixed_number_of_allocations() {
    for n in [10, 1000] {
        let value = parsed(&records(n));
        let (text, made) = counting::made_by(|| json_value::to_text(&value));
        assert_eq!(text.as_text(), records(n));
        // The text, and the list of what is left to write.
        assert!(made <= 2, "{n} records: {made} allocations");
    }
}

#[test]
fn parsing_any_prefix_of_a_document_leaves_no_allocation_behind() {
    let docs = [
        records(3),
        r#"{"a":[1,-0,2.5e3,{"b":"é😀\n"},[],{}],"a":null,"é":"😀"}"#.to_string(),
        format!("{}1{}", "[{\"k\":".repeat(300), "}]".repeat(300)),
    ];
    for doc in &docs {
        for end in (0..=doc.len()).filter(|&i| doc.is_char_boundary(i)) {
            let live = counting::live();
            drop(json_value::parse(&doc[..end]));
            assert_eq!(counting::live(), live, "{:?}", &doc[..end]);
        }
    }
}

#[test]
fn large_documents_share_repeated_strings_and_booleans_only_within_the_parse() {
    let text = format!(
        r#"[{}]"#,
        vec![r#""é",true,false,"\u00e9""#; 2048].join(",")
    );
    let expected = format!("[{}]", vec![r#""é",true,false,"é""#; 2048].join(","));
    let live = counting::live();
    let (value, made) = counting::made_by(|| parsed(&text));
    // One array, one payload per distinct scalar, and the reader's buffers.
    assert!(made <= 12, "made {made} allocations");
    assert_eq!(json_value::to_text(&value).as_text(), expected);
    drop(value);
    assert_eq!(counting::live(), live);
    let invalid = &text[..text.len() - 1];
    assert!(matches!(json_value::parse(invalid), Value::Variant(1, _)));
    assert_eq!(counting::live(), live);
}

#[test]
fn distinct_and_colliding_json_strings_round_trip_after_the_sample() {
    let mut fields = vec![r#""0""#.to_string(), r#""0""#.to_string()];
    // More distinct short strings than slots, followed by a repeat and
    // a long string. Keep booleans in the same document after the misses.
    fields.extend((1..2000).map(|i| format!(r#""{i}""#)));
    fields.push(r#""0","a long string with a 🦀",false,true,false"#.to_string());
    let text = format!("[{}]", fields.join(","));
    assert_eq!(json_value::to_text(&parsed(&text)).as_text(), text);
}

#[test]
fn shallow_json_needs_only_the_output_allocation() {
    for input in [
        r#"{"name":"é","tags":[true,false,null],"empty":{}}"#,
        r#"[[],{"a":"one"},{"b":"two"},[]]"#,
        r#"{"row":[1,2,3],"quoted":"escape\nthis"}"#,
    ] {
        let value = parsed(input);
        let (text, made) = counting::made_by(|| json_value::to_text(&value));
        assert_eq!(text.as_text(), input);
        assert_eq!(made, 1, "{input}");
    }
}

#[test]
fn repeated_json_containers_need_bounded_storage_and_release_it_on_error() {
    let block = r#"["é",true],["é",false],{"code":7},{"code":8}"#;
    let input = format!("[{}]", vec![block; 4096].join(","));
    let live = counting::live();
    let (value, made) = counting::made_by(|| parsed(&input));
    assert!(made < 64, "made {made} allocations");
    assert_eq!(json_value::to_text(&value).as_text(), input);
    drop(value);
    assert_eq!(counting::live(), live);
    let incomplete = &input[..input.len() - 1];
    assert!(matches!(
        json_value::parse(incomplete),
        Value::Variant(1, _)
    ));
    assert_eq!(counting::live(), live);
}

#[test]
fn short_decimals_share_fields_and_keep_their_sign_and_spelling_semantics() {
    let numbers = ["-0.0", "0.0", "-9.25", "9.25", "1e10", "1e-10", "0.0000003"];
    let input = format!("[{}]", vec![numbers.join(","); 2048].join(","));
    let live = counting::live();
    let (array, allocations) = counting::made_by(|| parsed(&input));
    let Value::Variant(5, Some(fields)) = &array else {
        panic!("expected an array")
    };
    let rows = fields[0].as_list().values();
    assert_eq!(rows.len(), numbers.len() * 2048);
    // At least the first spelling shares its allocation. Hash collisions can
    // send other spellings through the ordinary parser.
    assert!(allocations < rows.len() as u64 - 1000);
    for (v, spelling) in rows.iter().zip(numbers.iter().cycle()) {
        let Value::Variant(3, Some(fields)) = v else {
            panic!("expected a float")
        };
        assert_eq!(
            fields[0].as_f64().to_bits(),
            spelling.parse::<f64>().unwrap().to_bits()
        );
    }
    drop(array);
    assert_eq!(counting::live(), live);
    assert!(matches!(
        json_value::parse(&input[..input.len() - 1]),
        Value::Variant(1, _)
    ));
    assert_eq!(counting::live(), live);
}

#[test]
fn distinct_decimals_and_collisions_keep_their_values_after_misses() {
    let input = format!(
        "[{}]",
        (0..12000)
            .map(|i| format!("{i}.25"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let value = parsed(&input);
    assert_eq!(json_value::to_text(&value).as_text(), input);
}

//! `==`, drops, and JSON text of nested and of very deep values in compiled programs
//! and in WebAssembly modules.

mod common;
#[path = "common/compiled.rs"]
mod compiled;

use compiled::{RIFT, Random, agree_with_bytecode, compile, has_cc, output};
use std::process::Command;

fn agree(name: &str, source: &str) {
    if has_cc() {
        let dir = common::TestDir::new(name);
        compile(&dir, source);
        agree_with_bytecode(&dir, source);
    }
}

/// Runs the program as a WebAssembly module in Node.js, and compares what it prints with
/// what `rift run` prints.
fn agree_in_wasm(name: &str, source: &str) {
    let node = Command::new("node").arg("-v").output();
    if !node.is_ok_and(|o| o.status.success()) {
        return;
    }
    let dir = common::TestDir::new(name);
    std::fs::write(dir.join("main.rift"), source).unwrap();
    let run = |program: &str, args: &[&str]| {
        let out = output(Command::new(program).current_dir(&*dir).args(args));
        let errors = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{}: {errors}", out.status);
        String::from_utf8(out.stdout).unwrap()
    };
    run(RIFT, &["build", "--wasm", "main.rift", "-o", "main.wasm"]);
    let start = "const { WASI } = require('node:wasi');
        const wasi = new WASI({ version: 'preview1' });
        WebAssembly.instantiate(require('fs').readFileSync('main.wasm'), wasi.getImportObject())
            .then(m => wasi.start(m.instance));";
    // Node 22.24.0 on macOS crashes in its own garbage collector when one runs during a
    // direct call of a function of `node:wasi`. The option turns such calls off.
    let options = ["--no-turbo-fast-api-calls", "-e", start];
    assert_eq!(run("node", &options), run(RIFT, &["run", "main.rift"]));
}

/// Values whose parts come from few choices, so that many are equal, in another order of
/// keys and with NaN and both zeros. The program prints which pairs are equal.
const PAIRS: &str = r#"module main

type Shape = union {
  Empty
  Size(F64)
  Named(Text, List<Shape>)
}

type Item = record {
  weight: F64
  tags: Map<Text, List<F64>>
  shape: Shape
  data: Bytes
}

function number(n: I64, zero: F64) -> F64 {
  match n % 5 {
    0 => return zero
    1 => return zero * -1.0
    2 => return zero / zero
    _ => return 1.5
  }
}

function tags(n: I64, zero: F64) -> Map<Text, List<F64>> {
  var m: Map<Text, List<F64>> = map_empty()
  const keys = if n % 2 == 0 { ["a", "b", "c"] } else { ["c", "a", "b"] }
  for k in keys {
    m = map_set(m, k, [number(n / 2, zero), 2.0])
  }
  if n % 3 == 0 { m = map_remove(m, "b") }
  return m
}

function shape(n: I64, zero: F64) -> Shape {
  match n % 4 {
    0 => return Shape.Empty
    1 => return Shape.Size(number(n / 4, zero))
    _ => return Shape.Named("s", [shape(n / 4, zero), Shape.Empty])
  }
}

function item(n: I64, zero: F64) -> Item {
  return Item {
    weight: if n % 7 == 0 { number(n / 7, zero) } else { 1.0 },
    tags: tags(n / 3, zero),
    shape: shape(n / 5, zero),
    data: bytes_of_text(if n % 11 == 0 { "x" } else { "y" }),
  }
}

function digit(b: Bool) -> Text {
  return if b { "1" } else { "0" }
}

function main() -> Unit effects { io } {
  const zero = f64_of_int(text_length(""))
  const items = list_map(list_range(0, 60), fn(n: I64) -> Item { return item(n * 13, zero) })
  for a in items {
    var line = ""
    for b in items {
      line += digit(a == b) + digit(a.tags == b.tags) + digit(a.shape == b.shape)
      line += digit([a.weight] == [b.weight]) + digit(Some(a.tags) == Some(b.tags))
    }
    print(line + digit(list_contains(items, a)))
  }
  const none: Map<Text, I64> = map_empty()
  print(digit(none == map_remove(map_set(none, "a", 1), "a")))
}
"#;

#[test]
fn compiled_programs_and_modules_find_the_same_values_equal_as_bytecode() {
    agree("compiled_equality", PAIRS);
    agree_in_wasm("wasm_equality", PAIRS);
}

/// Each chain is far deeper than a stack has room for.
const DEEP: &str = r#"module main

type Chain = union {
  End
  Link(I64, Chain)
}

type Row = record { n: I64, next: Option<Row> }

function chain(n: I64) -> Chain {
  var c = Chain.End
  for i in list_range(0, n) { c = Chain.Link(i, c) }
  return c
}

function rows(n: I64) -> Row {
  var r = Row { n: 0, next: None }
  for i in list_range(0, n) { r = Row { n: i, next: Some(r) } }
  return r
}

function lists(n: I64) -> Json {
  var j = Json.Null
  for _ in list_range(0, n) { j = Json.Array([j]) }
  return j
}

function maps(n: I64) -> Json {
  var j = Json.Array([])
  for _ in list_range(0, n) { j = Json.Object(map_set(map_empty(), "k", j)) }
  return j
}

function in_task(n: I64) -> Bool {
  return chain(n) == chain(n)
}

function show(b: Bool) -> Unit effects { io } {
  print(if b { "true" } else { "false" })
}

function main() -> Unit effects { io } {
  const n = 400000
  show(chain(n) == chain(n))
  show(chain(n) == chain(n + 1))
  show(rows(n) == rows(n))
  show(lists(n) == lists(n))
  show(maps(n) == maps(n))
  print(text_of_int(text_length(json_text(lists(n)))))
  print(text_of_int(text_length(json_text(maps(n)))))
  show(wait(spawn in_task(n)))
}
"#;

#[test]
fn compiled_programs_and_modules_drop_and_compare_and_write_values_of_any_depth() {
    agree("compiled_deep", DEEP);
    agree_in_wasm("wasm_deep", DEEP);
}

/// A chain through channels, which a WebAssembly module does not have.
const CHANNELS: &str = r#"module main

type Mail = union {
  Last
  Next(Channel<Mail>)
}

function channels(n: I64) -> Mail {
  var m = Mail.Last
  for _ in list_range(0, n) {
    const c = channel<Mail>(1)
    send(c, m)
    m = Mail.Next(c)
  }
  return m
}

function main() -> Unit effects { io } {
  match channels(400000) {
    Mail.Last => print("last")
    Mail.Next(_) => print("next")
  }
}
"#;

#[test]
fn compiled_programs_drop_a_chain_of_channels_of_any_length() {
    agree("compiled_channels", CHANNELS);
}

/// What a program with `TEXTS` prints: the value or the error of each text, and then of
/// arrays nested up to and past the limit.
const JSON: &str = r#"module main

function nested(n: I64) -> Text {
  var open = ""
  var close = ""
  for _ in list_range(0, n) {
    open += "["
    close += "]"
  }
  return open + close
}

function show(t: Text) -> Unit effects { io } {
  match json_parse(t) {
    Ok(j) => print(json_text(j))
    Err(e) => print(e)
  }
}

function main() -> Unit effects { io } {
  for t in [TEXTS] { show(t) }
  for n in [511, 512, 513] { show(nested(n)) }
}
"#;

/// Texts that are JSON, and texts made from one by a change in one place.
fn json_texts() -> Vec<String> {
    let mut texts: Vec<String> = [
        "",
        " ",
        "[]",
        "{}",
        "[1,",
        "[1 2]",
        "{\"a\" 1}",
        "{\"a\":1,}",
        "{1:2}",
        "01",
        "[01]",
        "1.",
        "1e",
        "1e+",
        "- 1",
        "-",
        "+1",
        "-0",
        "0.5",
        "1.5e999",
        "[1] 2",
        "]",
        "tru",
        "nul",
        "falsy",
        "9223372036854775807",
        "9223372036854775808",
        "-9223372036854775808",
        "-9223372036854775809",
        "99999999999999999999",
        "18446744073709551617",
        "\"ab",
        "\"\\",
        "\"\\q\"",
        "\"\\é\"",
        "\"\\u12\"",
        "\"\\u12g4\"",
        "\"\\u00e9\\u20AC\"",
        "\"\\ud83d\\ude00\"",
        "\"\\ud800\"",
        "\"\\ud800x\"",
        "\"\\ud800\\n\"",
        "\"\\ud800\\u0041\"",
        "\"\\ud800\\u00\"",
        "\"\\udc00\"",
        "\"a\tb\"",
        "\"\\n\t\"",
    ]
    .map(String::from)
    .into();
    let whole =
        r#"{"a": [1, -2.5e3, true, null], "né": {"\ud83d\ude00\n": "x\\y"}, "a": [false, {}]}"#;
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let parts = [
        "", " ", "\"", "\\", ",", ":", "[", "]", "{", "}", "0", "-", ".", "e", "u", "null", "\t",
        "é",
    ];
    let places: Vec<usize> = whole.char_indices().map(|(at, _)| at).collect();
    for _ in 0..400 {
        let at = random.below(places.len());
        let end = random.below(3).min(places.len() - 1 - at) + at;
        let part = random.pick(&parts);
        texts.push([&whole[..places[at]], part, &whole[places[end]..]].concat());
    }
    texts
}

#[test]
fn compiled_programs_and_modules_read_json_and_report_its_errors_as_bytecode_does() {
    let literals: Vec<String> = json_texts()
        .iter()
        .map(|text| {
            let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
            format!("\"{}\"", escaped.replace('\t', "\\t"))
        })
        .collect();
    let source = JSON.replace("TEXTS", &literals.join(", "));
    agree("compiled_json", &source);
    agree_in_wasm("wasm_json", &source);
}

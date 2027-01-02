//! The reader and `parse` against the code they replaced (`reference`), which read the
//! text into a `Json` tree and then copied it into `Value`s.

use super::{parse, to_text};
use crate::json::{self, MAX_DEPTH};
use crate::value::Value;
use std::fmt::Write as _;

/// The reader, `from_json`, and `to_text` as they were at commit `df52452`, before
/// `json_parse` built values straight from the text.
mod reference {
    use super::super::{ARRAY, BOOL, FLOAT, INT, NULL, OBJECT, TEXT};
    use crate::json::{Json, MAX_DEPTH};
    use crate::value::{Key, Map, Value};
    use std::fmt::Write as _;

    pub fn parse(text: &str) -> Result<Json, String> {
        let mut p = Reader {
            b: text.as_bytes(),
            i: 0,
            text,
        };
        let v = p.value(0)?;
        p.ws();
        if p.i != p.b.len() {
            return Err(format!("unexpected text at byte {}", p.i));
        }
        Ok(v)
    }

    struct Reader<'a> {
        b: &'a [u8],
        i: usize,
        text: &'a str,
    }

    impl Reader<'_> {
        fn ws(&mut self) {
            while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
                self.i += 1;
            }
        }

        fn eat(&mut self, c: u8) -> bool {
            self.ws();
            if self.b.get(self.i) == Some(&c) {
                self.i += 1;
                true
            } else {
                false
            }
        }

        fn expect(&mut self, c: u8) -> Result<(), String> {
            if self.eat(c) {
                Ok(())
            } else {
                Err(format!("expected `{}` at byte {}", c as char, self.i))
            }
        }

        fn literal(&mut self, word: &str, v: Json) -> Result<Json, String> {
            if self.text[self.i..].starts_with(word) {
                self.i += word.len();
                Ok(v)
            } else {
                Err(format!("unexpected text at byte {}", self.i))
            }
        }

        fn value(&mut self, depth: usize) -> Result<Json, String> {
            if depth >= MAX_DEPTH {
                return Err("JSON is nested too deeply".into());
            }
            self.ws();
            match self.b.get(self.i) {
                None => Err("unexpected end of JSON".into()),
                Some(b'n') => self.literal("null", Json::Null),
                Some(b't') => self.literal("true", Json::Bool(true)),
                Some(b'f') => self.literal("false", Json::Bool(false)),
                Some(b'"') => Ok(Json::Str(self.string()?)),
                Some(b'[') => {
                    self.i += 1;
                    let mut items = Vec::new();
                    if !self.eat(b']') {
                        loop {
                            items.push(self.value(depth + 1)?);
                            if self.eat(b']') {
                                break;
                            }
                            self.expect(b',')?;
                        }
                    }
                    Ok(Json::Array(items))
                }
                Some(b'{') => {
                    self.i += 1;
                    let mut fields = Vec::new();
                    if !self.eat(b'}') {
                        loop {
                            self.ws();
                            let k = self.string()?;
                            self.expect(b':')?;
                            fields.push((k, self.value(depth + 1)?));
                            if self.eat(b'}') {
                                break;
                            }
                            self.expect(b',')?;
                        }
                    }
                    Ok(Json::Object(fields))
                }
                Some(c) if *c == b'-' || c.is_ascii_digit() => self.number(),
                Some(_) => Err(format!("unexpected text at byte {}", self.i)),
            }
        }

        fn number(&mut self) -> Result<Json, String> {
            let start = self.i;
            let bad = |at: usize| format!("bad number at byte {at}");
            if self.b.get(self.i) == Some(&b'-') {
                self.i += 1;
            }
            match self.b.get(self.i) {
                Some(b'0') => self.i += 1,
                Some(b'1'..=b'9') => self.digits(),
                _ => return Err(bad(start)),
            }
            if self.b.get(self.i) == Some(&b'.') {
                self.i += 1;
                if !self.b.get(self.i).is_some_and(u8::is_ascii_digit) {
                    return Err(bad(start));
                }
                self.digits();
            }
            if matches!(self.b.get(self.i), Some(b'e' | b'E')) {
                self.i += 1;
                if matches!(self.b.get(self.i), Some(b'+' | b'-')) {
                    self.i += 1;
                }
                if !self.b.get(self.i).is_some_and(u8::is_ascii_digit) {
                    return Err(bad(start));
                }
                self.digits();
            }
            Ok(Json::Num(self.text[start..self.i].to_string()))
        }

        fn digits(&mut self) {
            while self.b.get(self.i).is_some_and(u8::is_ascii_digit) {
                self.i += 1;
            }
        }

        fn hex4(&mut self) -> Result<u32, String> {
            let hex = self.text.get(self.i..self.i + 4).ok_or("bad \\u escape")?;
            if !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err("bad \\u escape".into());
            }
            self.i += 4;
            u32::from_str_radix(hex, 16).map_err(|_| "bad \\u escape".to_string())
        }

        fn unicode_escape(&mut self) -> Result<char, String> {
            let first = self.hex4()?;
            let code = match first {
                0xD800..=0xDBFF => {
                    if !self.text[self.i..].starts_with("\\u") {
                        return Err("a high surrogate must be followed by a low surrogate".into());
                    }
                    self.i += 2;
                    let second = self.hex4()?;
                    if !(0xDC00..=0xDFFF).contains(&second) {
                        return Err("a high surrogate must be followed by a low surrogate".into());
                    }
                    0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
                }
                0xDC00..=0xDFFF => return Err("a low surrogate without a high surrogate".into()),
                c => c,
            };
            char::from_u32(code).ok_or_else(|| "bad \\u escape".to_string())
        }

        fn string(&mut self) -> Result<String, String> {
            if self.b.get(self.i) != Some(&b'"') {
                return Err(format!("expected a string at byte {}", self.i));
            }
            self.i += 1;
            let mut out = String::new();
            loop {
                let rest = &self.text[self.i..];
                let mut chars = rest.char_indices();
                let Some((_, c)) = chars.next() else {
                    return Err("unterminated string".into());
                };
                self.i += c.len_utf8();
                match c {
                    '"' => return Ok(out),
                    '\\' => {
                        let e = self.b.get(self.i).copied().ok_or("unterminated string")?;
                        self.i += 1;
                        out.push(match e {
                            b'"' => '"',
                            b'\\' => '\\',
                            b'/' => '/',
                            b'n' => '\n',
                            b'r' => '\r',
                            b't' => '\t',
                            b'b' => '\u{8}',
                            b'f' => '\u{c}',
                            b'u' => self.unicode_escape()?,
                            _ => return Err(format!("bad escape at byte {}", self.i)),
                        });
                    }
                    c if (c as u32) < 0x20 => {
                        return Err(format!(
                            "a control character must be escaped in a string, at byte {}",
                            self.i - 1
                        ));
                    }
                    c => out.push(c),
                }
            }
        }
    }

    pub fn json_parse(text: &str) -> Value {
        match parse(text) {
            Ok(j) => Value::variant(0, vec![from_json(&j)]),
            Err(m) => Value::variant(1, vec![Value::text(&format!("invalid JSON: {m}"))]),
        }
    }

    fn from_json(j: &Json) -> Value {
        match j {
            Json::Null => Value::variant(NULL, Vec::new()),
            Json::Bool(b) => Value::variant(BOOL, vec![Value::Bool(*b)]),
            Json::Num(n) => {
                let integer = !n.contains(['.', 'e', 'E']);
                match n.parse::<i64>() {
                    Ok(i) if integer => Value::variant(INT, vec![Value::Int(i)]),
                    _ => Value::variant(FLOAT, vec![Value::F64(n.parse().unwrap_or(f64::NAN))]),
                }
            }
            Json::Str(s) => Value::variant(TEXT, vec![Value::text(s)]),
            Json::Array(items) => Value::variant(
                ARRAY,
                vec![Value::List(items.iter().map(from_json).collect())],
            ),
            Json::Object(fields) => {
                let mut map = Map::default();
                let data = map.make_mut();
                for (k, v) in fields {
                    data.insert(Key(Value::text(k)), from_json(v));
                }
                Value::variant(OBJECT, vec![Value::Map(map)])
            }
        }
    }

    pub fn to_text(v: &Value) -> Value {
        enum Part<'a> {
            Value(&'a Value),
            Raw(&'static str),
            Key(&'a str),
        }
        let mut out = String::new();
        let mut ascii = true;
        let mut todo = vec![Part::Value(v)];
        while let Some(part) = todo.pop() {
            let v = match part {
                Part::Raw(s) => {
                    out.push_str(s);
                    continue;
                }
                Part::Key(k) => {
                    string(&mut out, k);
                    out.push(':');
                    continue;
                }
                Part::Value(v) => v,
            };
            let Value::Variant(tag, fields) = v else {
                panic!("expected a Json value, found {v:?}");
            };
            let field = || &fields.as_deref().expect("this Json case has a value")[0];
            match *tag {
                NULL => out.push_str("null"),
                BOOL => out.push_str(if field().as_bool() { "true" } else { "false" }),
                INT => {
                    let _ = write!(out, "{}", field().as_int());
                }
                FLOAT => {
                    let f = field().as_f64();
                    if f.is_finite() {
                        let _ = write!(out, "{f:?}");
                    } else {
                        out.push_str("null");
                    }
                }
                TEXT => {
                    let (s, a) = field().as_text_ascii();
                    ascii &= a;
                    string(&mut out, s);
                }
                ARRAY => {
                    out.push('[');
                    todo.push(Part::Raw("]"));
                    let items = field().as_list().values();
                    for (i, item) in items.iter().enumerate().rev() {
                        todo.push(Part::Value(item));
                        if i > 0 {
                            todo.push(Part::Raw(","));
                        }
                    }
                }
                OBJECT => {
                    out.push('{');
                    todo.push(Part::Raw("}"));
                    let entries: Vec<(&Value, &Value)> = field().as_map().iter().collect();
                    for (i, (k, item)) in entries.into_iter().enumerate().rev() {
                        todo.push(Part::Value(item));
                        let (key, a) = k.as_text_ascii();
                        ascii &= a;
                        todo.push(Part::Key(key));
                        if i > 0 {
                            todo.push(Part::Raw(","));
                        }
                    }
                }
                other => panic!("Json has no case {other}"),
            }
        }
        Value::text_of(out, ascii)
    }

    fn string(out: &mut String, s: &str) {
        out.push('"');
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => {
                    let _ = write!(out, "\\u{:04x}", c as u32);
                }
                c => out.push(c),
            }
        }
        out.push('"');
    }
}

/// The value with what equality skips: the order of a map's entries, the bits of a
/// float, the ASCII flag of a text, and the kind of a list.
fn shape(v: &Value, out: &mut String) {
    match v {
        Value::Unit => out.push_str("unit"),
        Value::Bool(b) => {
            let _ = write!(out, "{b}");
        }
        Value::Int(i) => {
            let _ = write!(out, "int {i}");
        }
        Value::F64(f) => {
            let _ = write!(out, "f64 {:#x}", f.to_bits());
        }
        Value::Text(t) => {
            let _ = write!(out, "text {:?} ascii {}", t.as_str(), t.ascii());
        }
        Value::Variant(tag, fields) => {
            let _ = write!(out, "case {tag} (");
            for f in fields.as_deref().unwrap_or(&[]) {
                shape(f, out);
                out.push_str(", ");
            }
            out.push(')');
        }
        Value::List(items) => {
            let _ = write!(out, "list {:?} [", items.kind());
            for item in items.iter() {
                shape(&item, out);
                out.push_str(", ");
            }
            out.push(']');
        }
        Value::Map(m) => {
            let _ = write!(out, "map {} {{", m.len());
            for (k, v) in m.iter() {
                shape(k, out);
                out.push_str(": ");
                shape(v, out);
                out.push_str(", ");
            }
            out.push('}');
        }
        other => panic!("JSON has no value {other:?}"),
    }
}

fn shape_of(v: &Value) -> String {
    let mut out = String::new();
    shape(v, &mut out);
    out
}

/// The reader's `Json` or error, `json_parse`'s value, and `json_text` of that value are
/// those of the reference on `text`.
fn agrees(text: &str) {
    let old = reference::parse(text);
    assert_eq!(json::parse(text), old, "json::parse of {text:?}");
    let old_value = reference::json_parse(text);
    let new_value = parse(text);
    assert_eq!(
        shape_of(&new_value),
        shape_of(&old_value),
        "json_parse of {text:?}"
    );
    if let Value::Variant(0, Some(fields)) = &old_value {
        let old_text = reference::to_text(&fields[0]);
        let new_text = to_text(&fields[0]);
        assert_eq!(
            shape_of(&new_text),
            shape_of(&old_text),
            "json_text of {text:?}"
        );
    }
}

/// xorshift64*, so the documents are the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.below(xs.len())]
    }
}

const NUMBERS: &[&str] = &[
    "0",
    "-0",
    "-0.0",
    "0.0",
    "1",
    "-1",
    "9223372036854775807",
    "-9223372036854775808",
    "9223372036854775808",
    "-9223372036854775809",
    "18446744073709551616",
    "1e400",
    "-1e400",
    "1E400",
    "1e-400",
    "5e-324",
    "1.7976931348623157e308",
    "1e0",
    "1E+2",
    "2.5e-3",
    "0.1",
    "123456789012345678901234567890",
    "-123456789012345678901234567890.5",
];

/// Parts of a valid string: plain characters, every escape, and surrogate pairs.
const PIECES: &[&str] = &[
    "a",
    "Z",
    " ",
    "é",
    "😀",
    "\u{7f}",
    "\u{80}",
    "\u{ffff}",
    "\\\"",
    "\\\\",
    "\\/",
    "\\b",
    "\\f",
    "\\n",
    "\\r",
    "\\t",
    "\\u0041",
    "\\u00e9",
    "\\u0000",
    "\\u001f",
    "\\u007f",
    "\\u0080",
    "\\u07ff",
    "\\u0800",
    "\\uffff",
    "\\uFFFF",
    "\\ud83d\\ude00",
    "\\uD83D\\uDE00",
    "\\udbff\\udfff",
    "\\ud800\\udc00",
    "item ",
];

/// Parts that make a string invalid: lone and unpaired surrogates, bad escapes, and
/// control characters.
const BAD_PIECES: &[&str] = &[
    "\\ud800",
    "\\udc00",
    "\\udfff",
    "\\ud800\\u0041",
    "\\ud800\\ud800",
    "\\ud800x",
    "\\ud800\\",
    "\\x",
    "\\u12",
    "\\u12g4",
    "\\u+041",
    "\\u-041",
    "\\é",
    "\\",
    "\u{1}",
    "\t",
    "\n",
    "\u{1f}",
];

/// Keys that repeat, so objects have repeated keys.
const KEYS: &[&str] = &[
    "a",
    "b",
    "id",
    "name",
    "\\u0061",
    "é",
    "",
    "k",
    "\\ud83d\\ude00",
];

fn space(r: &mut Rng, out: &mut String) {
    while r.one_in(5) {
        out.push(*r.pick(&[' ', '\t', '\n', '\r']));
    }
}

fn digit(r: &mut Rng) -> char {
    char::from(b'0' + r.below(10) as u8)
}

fn number(r: &mut Rng, out: &mut String) {
    if r.one_in(2) {
        out.push_str(r.pick(NUMBERS));
        return;
    }
    if r.one_in(3) {
        out.push('-');
    }
    if r.one_in(4) {
        out.push('0');
    } else {
        out.push(char::from(b'1' + r.below(9) as u8));
        for _ in 0..r.below(20) {
            out.push(digit(r));
        }
    }
    if r.one_in(3) {
        out.push('.');
        for _ in 0..=r.below(6) {
            out.push(digit(r));
        }
    }
    if r.one_in(4) {
        out.push(*r.pick(&['e', 'E']));
        if r.one_in(2) {
            out.push(*r.pick(&['+', '-']));
        }
        for _ in 0..=r.below(3) {
            out.push(digit(r));
        }
    }
}

fn string(r: &mut Rng, out: &mut String, bad: bool) {
    out.push('"');
    for _ in 0..r.below(6) {
        if bad && r.one_in(4) {
            out.push_str(r.pick(BAD_PIECES));
        } else if r.one_in(8) {
            let _ = write!(out, "\\u{:04x}", r.below(0x10000));
        } else {
            out.push_str(r.pick(PIECES));
        }
    }
    out.push('"');
}

fn value(r: &mut Rng, out: &mut String, depth: usize, bad: bool) {
    space(r, out);
    let container = depth < 6 && r.below(10) < 4;
    if container && r.one_in(2) {
        out.push('[');
        for i in 0..r.below(5) {
            if i > 0 {
                out.push(',');
            }
            value(r, out, depth + 1, bad);
        }
        space(r, out);
        out.push(']');
    } else if container {
        out.push('{');
        for i in 0..r.below(5) {
            if i > 0 {
                out.push(',');
            }
            space(r, out);
            if r.one_in(2) {
                let _ = write!(out, "\"{}\"", r.pick(KEYS));
            } else {
                string(r, out, bad);
            }
            space(r, out);
            out.push(':');
            value(r, out, depth + 1, bad);
        }
        space(r, out);
        out.push('}');
    } else {
        match r.below(6) {
            0 => out.push_str(r.pick(&["null", "true", "false"])),
            1 | 2 => number(r, out),
            _ => string(r, out, bad),
        }
    }
    space(r, out);
}

/// Arrays and objects nested `levels` deep around a value, as `[{"k":[...]}]`.
fn nested(r: &mut Rng, levels: usize) -> String {
    let mut open = String::new();
    let mut close = Vec::new();
    for _ in 0..levels {
        if r.one_in(2) {
            open.push('[');
            close.push("]");
        } else {
            open.push_str("{\"k\":");
            close.push("}");
        }
        space(r, &mut open);
    }
    let mut inner = String::new();
    if r.one_in(3) {
        inner.push_str(r.pick(&["[]", "{}"]));
    } else {
        value(r, &mut inner, 6, false);
    }
    close.reverse();
    format!("{open}{inner}{}", close.concat())
}

/// A document: valid, or with an invalid string, one character added or removed, or cut
/// short. One in 200 is nested within two levels of `MAX_DEPTH`.
fn document(r: &mut Rng) -> String {
    let mut text = if r.one_in(200) {
        let levels = MAX_DEPTH - 2 + r.below(4);
        nested(r, levels)
    } else {
        let mut out = String::new();
        let bad = r.one_in(8);
        value(r, &mut out, 0, bad);
        out
    };
    if r.one_in(6) {
        let bounds: Vec<usize> = (0..=text.len())
            .filter(|&i| text.is_char_boundary(i))
            .collect();
        let at = *r.pick(&bounds);
        match r.below(4) {
            0 => text.truncate(at),
            1 => {
                let c = *r.pick(&[
                    ',', ']', '}', ':', '"', '\\', 'x', '-', '.', 'e', '7', '\u{1}', 'é',
                ]);
                text.insert(at, c);
            }
            2 => {
                if let Some(c) = text[at..].chars().next() {
                    text.replace_range(at..at + c.len_utf8(), "");
                }
            }
            _ => text.push_str(r.pick(&[" 1", "]", ",", "x", " "])),
        }
    }
    text
}

/// The JSON texts of the test files in `tests/`, and the example's data.
const CASES: &[&str] = &[
    "",
    "null",
    " true ",
    "[1, -0, 2.5, 1e3, -1.5E-2, 9223372036854775807, 9223372036854775808]",
    r#""a\"b\\c\né😀\t\u0001""#,
    r#"{"z": 1, "a": {"b": []}, "z": 2}"#,
    "{}",
    "1e400",
    "-1e400",
    "[1,",
    "01",
    "00",
    "-01",
    ".1",
    "1.",
    "1e+",
    "1e-",
    "--1",
    "NaN",
    "Infinity",
    "-",
    "1e",
    "1.2.3",
    "+1",
    "\"tab\there\"",
    r#""\u+041""#,
    r#""\u-041""#,
    r#""\u００００""#,
    r#""\é""#,
    r#""\ud800""#,
    r#""\ud800A""#,
    r#""😀""#,
    "[1] 2",
    "nul",
    "[0,]",
    "{\"a\":0,}",
    "[true false]",
    "truefalse",
    "/*x*/0",
    "0\u{b}",
    "{",
    "{\"n\": 41}",
    r#""\u0000\b\f\n\r\t\"\\\/""#,
    r#""\u007f\u0080𐀀􏿿""#,
    r#"{"é":"😀","ascii":"\u0001","😀":false}"#,
    r#"{"a":0,"a":1,"z":2}"#,
    "9223372036854775807",
    "-9223372036854775808",
    "9223372036854775808",
    "1e0",
    include_str!("../../examples/orders/orders.json"),
];

#[test]
fn short_documents_agree_with_the_old_path() {
    // Small enough for Miri, which checks the unsafe code that builds the values.
    for text in [
        r#"{"a":[1,-0,2.5e3,null,true],"a":{"b":"é😀\n"},"é":[]}"#,
        r#"[{"id":1,"name":"item 1","price":0.25,"tags":["a",false]}]"#,
        r#""plain""#,
        r#"[1,"#,
        r#"{"k":"\ud800"}"#,
        "\"\u{1}\"",
    ] {
        agrees(text);
    }
}

#[test]
#[cfg_attr(miri, ignore = "too slow under Miri")]
fn the_reader_and_json_parse_agree_with_the_old_path_on_the_test_cases() {
    for text in CASES {
        agrees(text);
    }
    for c in 0..32u8 {
        agrees(&format!("\"{}\"", char::from(c)));
    }
    agrees(&"9".repeat(10000));
    for (open, close) in [("[", "]"), ("{\"k\":", "}")] {
        for leaf in ["[]", "{}", "1", "\"x\""] {
            for levels in [MAX_DEPTH - 2, MAX_DEPTH - 1, MAX_DEPTH, MAX_DEPTH + 1] {
                agrees(&format!(
                    "{}{leaf}{}",
                    open.repeat(levels),
                    close.repeat(levels)
                ));
            }
        }
    }
}

#[test]
#[cfg_attr(miri, ignore = "too slow under Miri")]
fn every_prefix_of_200_documents_agrees_with_the_old_path() {
    let mut r = Rng(0x0660_0001);
    for _ in 0..200 {
        let text = document(&mut r);
        for end in (0..=text.len()).filter(|&i| text.is_char_boundary(i)) {
            agrees(&text[..end]);
        }
    }
}

#[test]
#[cfg_attr(miri, ignore = "too slow under Miri")]
fn generated_documents_agree_with_the_old_path() {
    let mut r = Rng(0x0660_0002);
    let (mut valid, mut deep, mut too_deep) = (0, 0, 0);
    for _ in 0..100_000 {
        let text = document(&mut r);
        agrees(&text);
        match reference::parse(&text) {
            Ok(_) => valid += 1,
            Err(m) if m == "JSON is nested too deeply" => too_deep += 1,
            Err(_) => {}
        }
        if text.len() > 2 * MAX_DEPTH {
            deep += 1;
        }
    }
    // The documents reach both outcomes and both sides of the depth limit.
    assert!((50_000..95_000).contains(&valid), "{valid} valid");
    assert!(deep > 200, "{deep} deep");
    assert!(too_deep > 50, "{too_deep} too deep");
}

#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
#[test]
#[cfg_attr(miri, ignore = "generated documents")]
fn repeated_reads_match_fresh_parses_and_keep_previous_results() {
    let mut reader = super::Documents::default();
    reader.parse("null");
    assert!(reader.buffers.is_none());
    let first = r#"{"a":[1,true,"é","escaped\n"],"a":"first","b":{"東京":true}}"#;
    let held = reader.parse(first);
    assert!(reader.buffers.is_some());
    let want_held = shape_of(&parse(first));
    let mut compare = |text: &str| {
        let result = reader.parse(text);
        assert_eq!(
            shape_of(&result),
            shape_of(&reference::json_parse(text)),
            "{text:?}"
        );
        assert_eq!(shape_of(&held), want_held);
    };
    for input in [
        r#"[1,{"a":"é"},[false,"x\n",{"b":"oops\u"}"#,
        r#"{"a":false,"\u0061":true,"b":"é"}"#,
        r#"["next","東京"]"#,
        r#"[1, 2, [null, false,"unfinished"#,
        "[]",
        "{}",
        "null",
    ] {
        compare(input);
    }
    for len in [255, 256, 257, 4095, 4096, 4097] {
        compare(&format!(r#"{{"a":"{}"}}"#, "x".repeat(len - 8)));
    }
    for i in 0..600 {
        compare(&format!(r#"{{"key{i}":"item{i}","a":[{i},"shared"]}}"#));
    }
    let mut rng = Rng(0x0066_0049);
    for _ in 0..3000 {
        compare(&document(&mut rng));
    }
}

#[test]
fn keys_with_one_hash_remain_distinct_after_the_cache_fills() {
    crate::hash::with_one_hash(|| {
        let mut keys = super::Keys::default();
        for i in (0..300).chain((0..300).rev()) {
            // The slot of a key depends on its length and its first and last bytes.
            let s = format!("the same {i:03} the same");
            let key = keys.get(&s, true);
            assert_eq!(key.0.as_text_ascii(), (s.as_str(), true));
        }
        assert_eq!(keys.slots.iter().flatten().count(), 1);
        assert_eq!(keys.other.len(), super::MAX_KEYS - keys.slots.len());
        let mut input = String::from("{");
        for i in 0..300 {
            write!(input, r#""key{i}":{i},"#).unwrap();
        }
        input.push_str(r#""key1":true,"key291":false}"#);
        agrees(&input);
    });
}

#[test]
fn numbers_at_the_edges_of_the_short_path_agree_with_the_old_path() {
    let mut numbers: Vec<String> = [i64::MAX, i64::MIN, 0, 1]
        .iter()
        .map(|n| n.to_string())
        .collect();
    for len in 17..=21 {
        for digit in ["1", "9"] {
            numbers.push(digit.repeat(len));
            numbers.push(format!("1{}", "0".repeat(len - 1)));
        }
    }
    numbers.extend(
        [
            "9223372036854775808",
            "18446744073709551617",
            "00",
            "01",
            "+1",
        ]
        .map(str::to_owned),
    );
    for n in numbers {
        for sign in ["", "-", "--"] {
            for end in ["", ".5", ".", "e2", "E-3", "e", " ", ",", "]", "x"] {
                agrees(&format!("{sign}{n}{end}"));
                agrees(&format!("[{sign}{n}{end}]"));
                agrees(&format!("{{\"n\":{sign}{n}{end}}}"));
            }
        }
    }
}

#[test]
fn rows_written_one_at_a_time_are_the_text_of_the_array() {
    use crate::vm::stream;
    let text = |s: &str| Value::variant(super::TEXT, [Value::text(s)]);
    let row = |parts: Vec<Value>| {
        Value::variant(super::ARRAY, [Value::List(parts.into_iter().collect())])
    };
    // Texts that end before, at, and after the end of the writer's 256 bytes.
    let mut rows = Vec::new();
    for len in (0..20).chain(240..262).chain([511, 512, 2000]) {
        for (start, end) in [("", ""), ("é", ""), ("", "\n"), ("\"", "東")] {
            let s = format!("{start}{}{end}", "x".repeat(len));
            rows.push(row(vec![
                text(&s),
                Value::variant(super::INT, [Value::Int(i64::MIN)]),
                text(&s),
                Value::variant(super::FLOAT, [Value::F64(-1.25)]),
                Value::Variant(super::NULL, None),
            ]));
        }
    }
    for rows in [&rows[..0], &rows[..1], &rows[..]] {
        let mut buf = Value::Bytes(crate::items::Bytes::default());
        for row in rows {
            buf = stream::json_push(buf, row.clone());
        }
        let whole = to_text(&row(rows.to_vec()));
        assert_eq!(
            stream::json_finish(&buf).as_text_ascii(),
            whole.as_text_ascii()
        );
    }
}

#[test]
fn short_and_full_precision_floats_keep_their_json_spelling() {
    for x in [
        -0.0,
        0.0001,
        -1.25,
        0.1 + 0.2,
        1e11,
        1e16,
        f64::MAX,
        f64::NAN,
        f64::INFINITY,
    ] {
        let number = Value::variant(super::FLOAT, [Value::F64(x)]);
        let expected = if x.is_finite() {
            format!("{x:?}")
        } else {
            "null".to_string()
        };
        assert_eq!(to_text(&number).as_text(), expected);
    }
}

#[test]
fn repeated_containers_preserve_spelling_boundaries_and_errors() {
    let mut build = super::ValueBuild::new(true, true);
    let mut reuse = super::Repeated::new(true);
    let mut scratch = String::new();
    let mut read = |s: &str| {
        let value = build.read(s, &mut scratch, &mut reuse);
        assert_eq!(
            shape_of(&value),
            shape_of(&reference::json_parse(s)),
            "{s:?}"
        );
        value
    };
    let input = r#"[{"x":[-0.0,true],"x":2,"y":"☀"},[1,2]]"#;
    let first = read(input);
    let held = shape_of(&first);
    read(input);
    for s in [
        r#"[{"x":[0.0,true],"x":3,"y":"☀"},[1,2]]"#,
        r#"[{"y":"☀","x":2},[1,2.0]]"#,
        r#"[[1,2], [1,2], [1,2]3]"#,
        r#"[[1,2],"bad\q"]"#,
        r#"[["]"],["]"],[1,2]]"#,
        r#"[{"}":1},{"}":1},{"}":2}]"#,
        r#"[[1,2],[1,2],]"#,
        r#"[[1,2],[1,2]"#,
    ] {
        read(s);
    }
    for (end, _) in input.char_indices() {
        read(&input[..end]);
    }
    read(&format!("{input}0"));
    assert_eq!(shape_of(&first), held);
}

#[test]
fn a_short_array_read_at_a_shallow_depth_cannot_bypass_the_nesting_limit() {
    // Prime a slot at depth three. Depth 511 selects the same slot.
    let mut build = super::ValueBuild::new(true, true);
    let mut reuse = super::Repeated::new(true);
    let mut scratch = String::new();
    for depth in [3, MAX_DEPTH - 2, MAX_DEPTH - 1] {
        let input = format!("{}[0]{}", "[".repeat(depth), "]".repeat(depth));
        let value = build.read(&input, &mut scratch, &mut reuse);
        assert_eq!(matches!(value, Value::Variant(0, _)), depth + 1 < MAX_DEPTH);
    }
}

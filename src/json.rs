//! A minimal JSON reader and writer. Rift has no dependencies, so this replaces serde.

use std::fmt::{self, Write};

/// A JSON value. Numbers keep their source text so 64-bit integers stay exact.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Array(Vec<Json>),
    /// Keys in source order.
    Object(Vec<(String, Json)>),
}

impl Json {
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = String::new();
        write_json(&mut out, self);
        f.write_str(&out)
    }
}

fn write_json(out: &mut String, j: &Json) {
    match j {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Num(n) => out.push_str(n),
        Json::Str(s) => string(out, s),
        Json::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json(out, item);
            }
            out.push(']');
        }
        Json::Object(fields) => {
            out.push('{');
            for (i, (k, v)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                string(out, k);
                out.push(':');
                write_json(out, v);
            }
            out.push('}');
        }
    }
}

/// What the reader makes of each part of a document. The reader checks the grammar and
/// the limits and calls these in document order; `parse` builds a `Json` with them, and
/// `json_value::parse` builds the prelude's `Json` values with no `Json` in between.
pub trait Build {
    type Value;
    /// An object key.
    type Key;
    /// An array whose items are still being read.
    type Array;
    /// An object whose entries are still being read.
    type Object;

    fn null(&mut self) -> Self::Value;
    fn bool(&mut self, b: bool) -> Self::Value;
    /// `text` follows the JSON grammar for a number. `integer` is its value when it has no
    /// fraction and no exponent and fits an `i64`.
    fn number(&mut self, text: &str, integer: Option<i64>) -> Self::Value;
    /// A string with its escapes decoded. `ascii` is whether every character is ASCII.
    fn string(&mut self, s: &str, ascii: bool) -> Self::Value;
    fn key(&mut self, s: &str, ascii: bool) -> Self::Key;
    fn array(&mut self) -> Self::Array;
    fn push(&mut self, array: &mut Self::Array, item: Self::Value);
    fn end_array(&mut self, array: Self::Array) -> Self::Value;
    fn object(&mut self) -> Self::Object;
    /// Adds an entry, in document order. A key can repeat.
    fn insert(&mut self, object: &mut Self::Object, key: Self::Key, value: Self::Value);
    fn end_object(&mut self, object: Self::Object) -> Self::Value;
}

/// Parses one JSON document.
pub fn parse(text: &str) -> Result<Json, String> {
    read(text, &mut JsonBuild)
}

/// Reads one JSON document with `build`. On an error, the parts already built are
/// dropped as the reader returns.
pub fn read<B: Build>(text: &str, build: &mut B) -> Result<B::Value, String> {
    read_using(text, build, &mut String::new(), &mut ())
}

/// Only an immutable builder can reuse a complete array or object.
/// A hit must match a previously parsed value at this depth and return
/// its exact byte length. Public builders still see every token.
pub(crate) trait Reuse<V> {
    fn get(&mut self, _input: &[u8], _depth: usize) -> Option<(V, usize)> {
        None
    }
    fn keep(&mut self, _input: &[u8], _depth: usize, _value: &V) {}
}

impl<V> Reuse<V> for () {}

/// An escaped string uses the same temporary space as the previous one.
/// Only decoded slices reach the builder. No slice escapes the call.
pub(crate) fn read_using<B: Build>(
    text: &str,
    build: &mut B,
    scratch: &mut String,
    reuse: &mut impl Reuse<B::Value>,
) -> Result<B::Value, String> {
    let mut p = Reader {
        b: text.as_bytes(),
        i: 0,
        text,
        scratch,
    };
    let v = p.value(build, 0, reuse)?;
    p.ws();
    if p.i != p.b.len() {
        return Err(format!("unexpected text at byte {}", p.i));
    }
    Ok(v)
}

/// Builds a `Json`.
struct JsonBuild;

impl Build for JsonBuild {
    type Value = Json;
    type Key = String;
    type Array = Vec<Json>;
    type Object = Vec<(String, Json)>;

    fn null(&mut self) -> Json {
        Json::Null
    }

    fn bool(&mut self, b: bool) -> Json {
        Json::Bool(b)
    }

    fn number(&mut self, text: &str, _: Option<i64>) -> Json {
        Json::Num(text.to_string())
    }

    fn string(&mut self, s: &str, _: bool) -> Json {
        Json::Str(s.to_string())
    }

    fn key(&mut self, s: &str, _: bool) -> String {
        s.to_string()
    }

    fn array(&mut self) -> Vec<Json> {
        Vec::new()
    }

    fn push(&mut self, array: &mut Vec<Json>, item: Json) {
        array.push(item);
    }

    fn end_array(&mut self, array: Vec<Json>) -> Json {
        Json::Array(array)
    }

    fn object(&mut self) -> Vec<(String, Json)> {
        Vec::new()
    }

    fn insert(&mut self, object: &mut Vec<(String, Json)>, key: String, value: Json) {
        object.push((key, value));
    }

    fn end_object(&mut self, object: Vec<(String, Json)>) -> Json {
        Json::Object(object)
    }
}

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
    text: &'a str,
    /// The decoded characters of a string with an escape. A string without one is a
    /// slice of `text`.
    scratch: &'a mut String,
}

/// How deeply arrays and objects can nest. Reading is recursive, so this bounds the
/// stack it uses.
pub const MAX_DEPTH: usize = 512;

/// Any number of this many digits fits an `i64`.
const EXACT_DIGITS: usize = 18;

/// Mark a quote, backslash or control character in each byte's high bit.
/// A borrow can also mark a later byte. In little-endian order, the
/// lowest set bit always identifies the first match.
#[inline]
fn special_mask(word: u64) -> u64 {
    const HIGH: u64 = 0x8080_8080_8080_8080;
    const ONES: u64 = 0x0101_0101_0101_0101;
    let quote = word ^ (ONES * b'"' as u64);
    let slash = word ^ (ONES * b'\\' as u64);
    let control = word.wrapping_sub(ONES * 32) & !word;
    ((quote.wrapping_sub(ONES) & !quote) | (slash.wrapping_sub(ONES) & !slash) | control) & HIGH
}

/// Count complete UTF-8 characters up to the first special byte, in bytes.
/// A block can end inside a character. Only ASCII bytes end the scan.
#[inline]
fn plain(bytes: &[u8]) -> (usize, bool) {
    let mut high = 0;
    let mut i = 0;
    for &block in bytes.as_chunks::<8>().0 {
        let word = u64::from_le_bytes(block);
        let mask = special_mask(word);
        if mask != 0 {
            let first = mask.trailing_zeros() / 8;
            // Bytes after the match belong to a different run.
            high |= word & ((1_u64 << (first * 8)) - 1);
            return (i + first as usize, high & 0x8080_8080_8080_8080 == 0);
        }
        high |= word;
        i += 8;
    }
    let mut ascii = high & 0x8080_8080_8080_8080 == 0;
    for &c in &bytes[i..] {
        if c == b'"' || c == b'\\' || c < 0x20 {
            break;
        }
        ascii &= c.is_ascii();
        i += 1;
    }
    (i, ascii)
}

impl Reader<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    /// After an item of an array or an object that ends with `close`: whether it ends
    /// here. Otherwise moves past the comma before the next item.
    #[inline(always)]
    fn ends(&mut self, close: u8) -> Result<bool, String> {
        self.ws();
        match self.b.get(self.i) {
            Some(&c) if c == close || c == b',' => {
                self.i += 1;
                Ok(c == close)
            }
            _ => Err(format!("expected `,` at byte {}", self.i)),
        }
    }

    #[inline(always)]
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

    fn literal(&mut self, word: &str) -> Result<(), String> {
        if self.text[self.i..].starts_with(word) {
            self.i += word.len();
            Ok(())
        } else {
            Err(format!("unexpected text at byte {}", self.i))
        }
    }

    /// Inlined into the loops of `container`, the only part that recurses, so a number or
    /// a string does not take the frame of an array or an object.
    #[inline(always)]
    fn value<B: Build>(
        &mut self,
        build: &mut B,
        depth: usize,
        reuse: &mut impl Reuse<B::Value>,
    ) -> Result<B::Value, String> {
        if depth >= MAX_DEPTH {
            return Err("JSON is nested too deeply".into());
        }
        self.ws();
        match self.b.get(self.i) {
            None => Err("unexpected end of JSON".into()),
            Some(b'n') => self.literal("null").map(|()| build.null()),
            Some(b't') => self.literal("true").map(|()| build.bool(true)),
            Some(b'f') => self.literal("false").map(|()| build.bool(false)),
            Some(b'"') => {
                let (s, ascii) = self.string()?;
                Ok(build.string(s, ascii))
            }
            Some(&open @ (b'[' | b'{')) => self.container(build, depth, reuse, open),
            Some(c) if *c == b'-' || c.is_ascii_digit() => self.number(build),
            Some(_) => Err(format!("unexpected text at byte {}", self.i)),
        }
    }

    /// Reads the array or the object that starts here with `open`.
    #[inline(never)]
    fn container<B: Build>(
        &mut self,
        build: &mut B,
        depth: usize,
        reuse: &mut impl Reuse<B::Value>,
        open: u8,
    ) -> Result<B::Value, String> {
        let start = self.i;
        if let Some((value, len)) = reuse.get(&self.b[start..], depth) {
            self.i += len;
            return Ok(value);
        }
        self.i += 1;
        let value = if open == b'[' {
            let mut items = build.array();
            if !self.eat(b']') {
                loop {
                    let item = self.value(build, depth + 1, reuse)?;
                    build.push(&mut items, item);
                    if self.ends(b']')? {
                        break;
                    }
                }
            }
            build.end_array(items)
        } else {
            let mut fields = build.object();
            if !self.eat(b'}') {
                loop {
                    self.ws();
                    let (k, ascii) = self.string()?;
                    let k = build.key(k, ascii);
                    self.expect(b':')?;
                    let v = self.value(build, depth + 1, reuse)?;
                    build.insert(&mut fields, k, v);
                    if self.ends(b'}')? {
                        break;
                    }
                }
            }
            build.end_object(fields)
        };
        reuse.keep(&self.b[start..self.i], depth, &value);
        Ok(value)
    }

    /// `-? (0 | [1-9][0-9]*) (. [0-9]+)? ([eE] [+-]? [0-9]+)?`
    fn number<B: Build>(&mut self, build: &mut B) -> Result<B::Value, String> {
        let start = self.i;
        let bad = |at: usize| format!("bad number at byte {at}");
        let mut integer = true;
        let negative = self.b.get(self.i) == Some(&b'-');
        self.i += usize::from(negative);
        let first = self.i;
        let whole = match self.b.get(self.i) {
            Some(b'0') => {
                self.i += 1;
                0
            }
            Some(b'1'..=b'9') => self.digits(),
            _ => return Err(bad(start)),
        };
        let short = self.i - first <= EXACT_DIGITS;
        if self.b.get(self.i) == Some(&b'.') {
            integer = false;
            self.i += 1;
            if !self.b.get(self.i).is_some_and(u8::is_ascii_digit) {
                return Err(bad(start));
            }
            self.digits();
        }
        if matches!(self.b.get(self.i), Some(b'e' | b'E')) {
            integer = false;
            self.i += 1;
            if matches!(self.b.get(self.i), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !self.b.get(self.i).is_some_and(u8::is_ascii_digit) {
                return Err(bad(start));
            }
            self.digits();
        }
        let text = &self.text[start..self.i];
        let value = if !integer {
            None
        } else if !short {
            text.parse().ok()
        } else if negative {
            Some(-whole)
        } else {
            Some(whole)
        };
        Ok(build.number(text, value))
    }

    /// Moves past digits. Returns the number they write when there are at most
    /// `EXACT_DIGITS`.
    #[inline(always)]
    fn digits(&mut self) -> i64 {
        let mut n = 0_i64;
        while let Some(&c) = self.b.get(self.i)
            && c.is_ascii_digit()
        {
            n = n.wrapping_mul(10).wrapping_add(i64::from(c - b'0'));
            self.i += 1;
        }
        n
    }

    /// Reads the four hex digits after `\u`.
    fn hex4(&mut self) -> Result<u32, String> {
        let hex = self.text.get(self.i..self.i + 4).ok_or("bad \\u escape")?;
        // `from_str_radix` accepts a sign; JSON allows only hex digits.
        if !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err("bad \\u escape".into());
        }
        self.i += 4;
        u32::from_str_radix(hex, 16).map_err(|_| "bad \\u escape".to_string())
    }

    /// Decodes `\uXXXX`, joining a UTF-16 surrogate pair into one character.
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

    /// Moves past the characters that a string holds as they are: every byte but `"`,
    /// `\`, and the control characters below 0x20. Those are ASCII, so this stops on a
    /// character boundary. Returns whether every byte passed was ASCII.
    fn plain(&mut self) -> bool {
        let (n, ascii) = plain(&self.b[self.i..]);
        self.i += n;
        ascii
    }

    /// Reads a string and decodes its escapes. Returns its characters, a slice of the
    /// text when it has no escape, and whether they are all ASCII.
    fn string(&mut self) -> Result<(&str, bool), String> {
        if self.b.get(self.i) != Some(&b'"') {
            return Err(format!("expected a string at byte {}", self.i));
        }
        self.i += 1;
        let start = self.i;
        let mut ascii = self.plain();
        if self.b.get(self.i) == Some(&b'"') {
            self.i += 1;
            return Ok((&self.text[start..self.i - 1], ascii));
        }
        self.scratch.clear();
        self.scratch.push_str(&self.text[start..self.i]);
        loop {
            match self.b.get(self.i) {
                None => return Err("unterminated string".into()),
                Some(b'"') => {
                    self.i += 1;
                    return Ok((self.scratch, ascii));
                }
                Some(b'\\') => {
                    self.i += 1;
                    let e = self.b.get(self.i).copied().ok_or("unterminated string")?;
                    self.i += 1;
                    let c = match e {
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
                    };
                    ascii &= c.is_ascii();
                    self.scratch.push(c);
                }
                Some(&c) if c < 0x20 => {
                    return Err(format!(
                        "a control character must be escaped in a string, at byte {}",
                        self.i
                    ));
                }
                Some(_) => {
                    let run = self.i;
                    ascii &= self.plain();
                    self.scratch.push_str(&self.text[run..self.i]);
                }
            }
        }
    }
}

/// Where JSON is written. Writing does not fail.
pub trait Sink: Write {
    /// Writes a number, which is ASCII.
    fn number(&mut self, digits: &[u8]) {
        let _ = self.write_str(std::str::from_utf8(digits).expect("a number is ASCII"));
    }

    /// Writes `s` between two quotes. It has no character that needs an escape.
    fn quoted(&mut self, s: &str) {
        let _ = self.write_char('"');
        let _ = self.write_str(s);
        let _ = self.write_char('"');
    }
}

impl Sink for String {}

/// Writes `s` as a JSON string.
#[inline]
pub fn string(out: &mut impl Sink, s: &str) {
    if plain(s.as_bytes()).0 == s.len() {
        out.quoted(s);
    } else {
        escaped(out, s);
    }
}

/// `string` of a text with a character that needs an escape. The others are written in
/// runs.
#[inline(never)]
fn escaped(out: &mut impl Sink, s: &str) {
    let _ = out.write_char('"');
    let mut run = 0;
    while run < s.len() {
        let i = run + plain(&s.as_bytes()[run..]).0;
        let Some(&b) = s.as_bytes().get(i) else {
            break;
        };
        let escape = match b {
            b'"' => "\\\"",
            b'\\' => "\\\\",
            b'\n' => "\\n",
            b'\r' => "\\r",
            b'\t' => "\\t",
            0..0x20 => "",
            _ => unreachable!("plain stops at a quote, backslash or control byte"),
        };
        // Every byte matched above is ASCII, so `run..i` are whole characters.
        let _ = out.write_str(&s[run..i]);
        if escape.is_empty() {
            let _ = write!(out, "\\u{b:04x}");
        } else {
            let _ = out.write_str(escape);
        }
        run = i + 1;
    }
    let _ = out.write_str(&s[run..]);
    let _ = out.write_char('"');
}

/// Writes `"key":` with a leading comma when `first` is false.
pub fn key(out: &mut String, first: &mut bool, k: &str) {
    if !*first {
        out.push(',');
    }
    *first = false;
    string(out, k);
    out.push(':');
}

pub fn field_str(out: &mut String, first: &mut bool, k: &str, v: &str) {
    key(out, first, k);
    string(out, v);
}

pub fn field_num(out: &mut String, first: &mut bool, k: &str, v: impl std::fmt::Display) {
    key(out, first, k);
    let _ = write!(out, "{v}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_stop_at_the_first_special_byte_and_count_only_the_prefix_for_ascii() {
        let check = |bytes: &[u8]| {
            let len = bytes
                .iter()
                .position(|&b| b < 32 || b == b'"' || b == b'\\')
                .unwrap_or(bytes.len());
            assert_eq!(plain(bytes), (len, bytes[..len].is_ascii()), "{bytes:?}");
        };
        // Check high bits and adjacent bytes that can borrow in subtraction.
        for at in 0..17 {
            for b in 0..=255 {
                let mut bytes = [b'a'; 24];
                bytes[at] = b;
                for c in [0, 31, 32, b'!', b'"', b'#', b'\\', b']', 127, 128, 255] {
                    bytes[at + 1] = c;
                    check(&bytes);
                    check(&bytes[..at + 1]);
                }
            }
        }
        for len in 0..24 {
            for tail in ["é", "東京🦀", "é\\", "東京\"", "\n🦀", "\0", ""] {
                check(format!("{}{tail}", "x".repeat(len)).as_bytes());
            }
        }
    }
}

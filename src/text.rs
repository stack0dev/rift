//! The text functions in the prelude.
//!
//! Positions count characters (Unicode scalar values), the same unit as `text_length`.
//! Text that is all ASCII has one byte per character, so its positions need no scan.

use crate::value::{Items, Value};

/// The number of characters in `s`.
pub fn length(s: &str, ascii: bool) -> usize {
    if ascii { s.len() } else { s.chars().count() }
}

/// The byte offset of character `index`, or `s.len()` when `index` is the length.
/// `None` when `index` is past the end.
fn byte_of(s: &str, ascii: bool, index: usize) -> Option<usize> {
    if ascii {
        return (index <= s.len()).then_some(index);
    }
    s.char_indices()
        .map(|(b, _)| b)
        .chain(std::iter::once(s.len()))
        .nth(index)
}

/// The character position of byte offset `b`, which is on a character boundary.
fn char_of(s: &str, ascii: bool, b: usize) -> usize {
    if ascii { b } else { s[..b].chars().count() }
}

/// The byte range of characters `start` up to `end`, or `None` when it is not in `s`.
fn byte_range(s: &str, ascii: bool, start: i64, end: i64) -> Option<(usize, usize)> {
    if start < 0 || end < start {
        return None;
    }
    let from = byte_of(s, ascii, start as usize)?;
    let to = from + byte_of(&s[from..], ascii, (end - start) as usize)?;
    Some((from, to))
}

pub fn slice(s: &str, ascii: bool, start: i64, end: i64) -> Result<Value, String> {
    let Some((from, to)) = byte_range(s, ascii, start, end) else {
        return Err(format!(
            "text_slice from {start} to {end} is outside the text (length {})",
            length(s, ascii)
        ));
    };
    Ok(part(&s[from..to], ascii))
}

pub fn find(s: &str, ascii: bool, part: &str) -> Value {
    match crate::search::find(s, part) {
        Some(b) => some(Value::Int(char_of(s, ascii, b) as i64)),
        None => none(),
    }
}

pub fn split(s: &str, ascii: bool, separator: &str) -> Result<Value, String> {
    if separator.is_empty() {
        return Err("text_split needs a separator that is not empty".into());
    }
    Ok(Value::List(
        crate::search::split(s, separator)
            .map(|p| part(p, ascii))
            .collect(),
    ))
}

pub fn join(parts: &[Value], separator: &str) -> Value {
    let mut ascii = separator.is_ascii() || parts.len() < 2;
    let mut out = String::new();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            out.push_str(separator);
        }
        let (t, a) = p.as_text_ascii();
        ascii &= a;
        out.push_str(t);
    }
    Value::text_of(out, ascii)
}

pub fn replace(s: &str, ascii: bool, from: &str, to: &str) -> Result<Value, String> {
    if from.is_empty() {
        return Err("text_replace needs a text to replace that is not empty".into());
    }
    let out = crate::search::replace(s, from, to);
    let out_ascii = (ascii && to.is_ascii()) || out.is_ascii();
    Ok(Value::text_of(out, out_ascii))
}

pub fn chars(s: &str) -> Value {
    Value::List(
        s.chars()
            .map(|c| Value::text_of(c.to_string(), c.is_ascii()))
            .collect(),
    )
}

pub fn codes(s: &str) -> Value {
    Value::List(s.chars().map(|c| Value::Int(c as i64)).collect())
}

pub fn of_codes(codes: &Items) -> Result<Value, String> {
    let mut out = String::with_capacity(codes.len());
    let words: Vec<i64>;
    let codes = match codes.as_ints() {
        Some(words) => words,
        None => {
            words = codes.iter().map(|v| v.as_int()).collect();
            &words
        }
    };
    for &n in codes {
        let c = u32::try_from(n).ok().and_then(char::from_u32);
        let Some(c) = c else {
            return Err(format!("{n} is not a Unicode character code"));
        };
        out.push(c);
    }
    let ascii = out.is_ascii();
    Ok(Value::text_of(out, ascii))
}

/// A decimal integer: an optional `+` or `-`, then digits.
pub fn parse_int(s: &str) -> Value {
    match s.parse::<i64>() {
        Ok(n) => some(Value::Int(n)),
        Err(_) => none(),
    }
}

/// Decimal or exponent notation, `inf`, `infinity`, or `NaN` (any case), with an
/// optional sign.
pub fn parse_f64(s: &str) -> Value {
    match s.parse::<f64>() {
        Ok(f) => some(Value::F64(f)),
        Err(_) => none(),
    }
}

/// The fewest digits that read back as the same number, in decimal notation, or in
/// exponent notation below 1e-4 or from 1e16. Always has a `.` or an exponent.
pub fn of_f64(f: f64) -> Value {
    Value::text(&format!("{f:?}"))
}

/// Rounds toward zero. Stops the program for NaN and for values outside `I64`.
pub fn int_of_f64(f: f64) -> Result<Value, String> {
    // -2^63 is exact in F64; 2^63 is the first value above `i64::MAX`.
    if f.is_nan() || f < -9_223_372_036_854_775_808.0 || f >= 9_223_372_036_854_775_808.0 {
        return Err(format!("int_of_f64: {f:?} does not fit in I64"));
    }
    Ok(Value::Int(f as i64))
}

/// Part of a text whose ASCII flag is `ascii`.
pub fn part(p: &str, ascii: bool) -> Value {
    Value::text_of(p.to_string(), ascii || p.is_ascii())
}

/// `s` in capitals, or in small letters when `upper` is false. Uses the Unicode case
/// mappings, which do not depend on a locale.
pub fn case(s: &str, ascii: bool, upper: bool) -> Value {
    match (ascii, upper) {
        (true, true) => Value::text_of(s.to_ascii_uppercase(), true),
        (true, false) => Value::text_of(s.to_ascii_lowercase(), true),
        // Some mappings leave ASCII, like `ı` to `I`, so scan the result.
        (false, true) => Value::text(&s.to_uppercase()),
        (false, false) => Value::text(&s.to_lowercase()),
    }
}

fn some(v: Value) -> Value {
    Value::variant(0, vec![v])
}

fn none() -> Value {
    Value::variant(1, Vec::new())
}

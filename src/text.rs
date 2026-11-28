//! The text functions in the prelude.
//!
//! Positions count characters (Unicode scalar values), the same unit as `text_length`.
//! Text that is all ASCII has one byte per character, so its positions need no scan.

use crate::value::{Items, Text, Value};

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

pub fn find_from(s: &str, ascii: bool, part: &str, from: i64) -> Result<Value, String> {
    let Some(start) = usize::try_from(from)
        .ok()
        .and_then(|i| byte_of(s, ascii, i))
    else {
        return Err(format!(
            "text_find_from from {from} is outside the text (length {})",
            length(s, ascii)
        ));
    };
    let tail = &s[start..];
    Ok(match crate::search::find(tail, part) {
        Some(b) => some(Value::Int((from as usize + char_of(tail, ascii, b)) as i64)),
        None => none(),
    })
}

pub fn trim_set(s: &str, ascii: bool, set: &str) -> Value {
    if set.is_empty() {
        return part(s, ascii);
    }
    if ascii && set.is_ascii() {
        let mut table = [false; 128];
        for &b in set.as_bytes() {
            table[b as usize] = true;
        }
        let bytes = s.as_bytes();
        let mut start = 0;
        while start < bytes.len() && table[bytes[start] as usize] {
            start += 1;
        }
        let mut end = bytes.len();
        while end > start && table[bytes[end - 1] as usize] {
            end -= 1;
        }
        return part(&s[start..end], true);
    }
    let trimmed = s.trim_matches(|c: char| set.contains(c));
    part(trimmed, ascii)
}

#[inline]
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
    let mut len = separator.len() * parts.len().saturating_sub(1);
    for p in parts {
        let (t, a) = p.as_text_ascii();
        ascii &= a;
        len += t.len();
    }
    Value::Text(Text::build(len, ascii, |fill| {
        for (i, p) in parts.iter().enumerate() {
            if i > 0 {
                fill.push(separator);
            }
            fill.push(p.as_text());
        }
    }))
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
    let mut buf = [0; 4];
    Value::List(
        s.chars()
            .map(|c| Value::Text(Text::new(c.encode_utf8(&mut buf), c.is_ascii())))
            .collect(),
    )
}

pub fn codes(s: &str) -> Value {
    Value::List(s.chars().map(|c| Value::Int(c as i64)).collect())
}

pub fn of_codes(codes: &Items) -> Result<Value, String> {
    let words: Vec<i64>;
    let codes = match codes.as_ints() {
        Some(words) => words,
        None => {
            words = codes.iter().map(|v| v.as_int()).collect();
            &words
        }
    };
    let char_of = |n: i64| u32::try_from(n).ok().and_then(char::from_u32);
    let (mut len, mut ascii) = (0, true);
    for &n in codes {
        let Some(c) = char_of(n) else {
            return Err(format!("{n} is not a Unicode character code"));
        };
        len += c.len_utf8();
        ascii &= c.is_ascii();
    }
    let mut buf = [0; 4];
    Ok(Value::Text(Text::build(len, ascii, |fill| {
        for &n in codes {
            let c = char_of(n).expect("every code was checked above");
            fill.push(c.encode_utf8(&mut buf));
        }
    })))
}

/// A decimal integer that fits in `I64`: an optional `-`, then one or more digits, and
/// nothing else, as `int_of_text` and `int_of_bytes` read it.
pub fn int_of_digits(b: &[u8]) -> Option<i64> {
    let (negative, digits) = match b {
        [b'-', rest @ ..] => (true, rest),
        _ => (false, b),
    };
    if digits.is_empty() {
        return None;
    }
    let mut n: i64 = 0;
    for &d in digits {
        if !d.is_ascii_digit() {
            return None;
        }
        let v = i64::from(d - b'0');
        n = n.checked_mul(10)?;
        n = if negative {
            n.checked_sub(v)?
        } else {
            n.checked_add(v)?
        };
    }
    Some(n)
}

/// A decimal integer: an optional `+` or `-`, then digits. `int_of_digits` reads no
/// `+`.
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
    Value::text(Formatted::new(format_args!("{f:?}")).as_str())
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
#[inline]
pub fn part(p: &str, ascii: bool) -> Value {
    Value::Text(Text::new(p, ascii || p.is_ascii()))
}

/// The decimal digits of `n`, after a `-` when it is negative, written at the end of
/// `buf`: what `format!("{n}")` writes, without the formatting machinery.
pub fn int_digits(n: i64, buf: &mut [u8; 20]) -> &str {
    let mut at = buf.len();
    let mut u = n.unsigned_abs();
    loop {
        at -= 1;
        buf[at] = b'0' + (u % 10) as u8;
        u /= 10;
        if u == 0 {
            break;
        }
    }
    if n < 0 {
        at -= 1;
        buf[at] = b'-';
    }
    std::str::from_utf8(&buf[at..]).expect("digits and `-` are ASCII")
}

/// Text written by `format_args!`, kept on the stack when it fits, so that the `Text`
/// made from it is the only allocation. Longer text goes to a `String`.
pub struct Formatted {
    buf: [u8; 64],
    len: usize,
    long: Option<String>,
}

impl Formatted {
    pub fn new(args: std::fmt::Arguments<'_>) -> Formatted {
        let mut f = Formatted {
            buf: [0; 64],
            len: 0,
            long: None,
        };
        std::fmt::Write::write_fmt(&mut f, args).expect("writing to `Formatted` does not fail");
        f
    }

    pub fn as_str(&self) -> &str {
        match &self.long {
            Some(s) => s,
            // Only whole `&str`s are copied into `buf`, so its bytes are UTF-8.
            None => std::str::from_utf8(&self.buf[..self.len]).expect("the parts are UTF-8"),
        }
    }
}

impl std::fmt::Write for Formatted {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        if let Some(long) = &mut self.long {
            long.push_str(s);
        } else if let Some(room) = self.buf.get_mut(self.len..self.len + s.len()) {
            room.copy_from_slice(s.as_bytes());
            self.len += s.len();
        } else {
            let mut long = String::with_capacity(self.len + s.len());
            long.push_str(self.as_str());
            long.push_str(s);
            self.long = Some(long);
        }
        Ok(())
    }
}

/// `s` in capitals, or in small letters when `upper` is false. Uses the Unicode case
/// mappings, which do not depend on a locale.
pub fn case(s: &str, ascii: bool, upper: bool) -> Value {
    match (ascii, upper) {
        (true, _) => Value::Text(Text::ascii_case(s, upper)),
        // Some mappings leave ASCII, like `ı` to `I`, so scan the result.
        (false, true) => Value::text(&s.to_uppercase()),
        (false, false) => Value::text(&s.to_lowercase()),
    }
}

fn some(v: Value) -> Value {
    Value::variant(0, [v])
}

fn none() -> Value {
    Value::variant(1, [])
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_digits_of_an_integer_are_what_format_writes() {
        let mut values = vec![
            0,
            1,
            -1,
            9,
            10,
            -10,
            99,
            100,
            i64::MAX,
            i64::MIN,
            i64::MIN + 1,
        ];
        let mut x: i64 = 1;
        for _ in 0..18 {
            values.extend([x - 1, x, x + 1, -x]);
            x *= 10;
        }
        for n in values {
            let mut buf = [0; 20];
            assert_eq!(super::int_digits(n, &mut buf), format!("{n}"));
        }
    }
}

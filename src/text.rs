//! The text functions in the prelude.
//!
//! Positions count characters (Unicode scalar values), the same unit as `text_length`.
//! Text that is all ASCII has one byte per character, so its positions need no scan.

pub(crate) mod decimal;
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) mod positions;

use crate::value::{Items, Text, Value};

/// Whether two texts are equal. Texts of up to 16 bytes, as most map keys are, are compared
/// here, since a call of `memcmp` costs more than their bytes: as two words, or two halves
/// of a word, that overlap when the length is between two sizes.
#[inline(always)]
pub(crate) fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    match a.len() {
        0 => true,
        1..=3 => {
            let at = |s: &[u8]| (s[0], s[s.len() / 2], s[s.len() - 1]);
            at(a) == at(b)
        }
        4..=7 => same_ends::<4>(a, b),
        8..=16 => same_ends::<8>(a, b),
        _ => a == b,
    }
}

/// Whether the first `N` bytes and the last `N` bytes are equal, of slices with at least
/// `N` bytes.
#[inline(always)]
fn same_ends<const N: usize>(a: &[u8], b: &[u8]) -> bool {
    (a.first_chunk::<N>() == b.first_chunk::<N>()) & (a.last_chunk::<N>() == b.last_chunk::<N>())
}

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
#[inline]
fn byte_range(
    s: &str,
    ascii: bool,
    start: i64,
    end: i64,
    seek: impl FnOnce(usize) -> Option<usize>,
) -> Option<(usize, usize)> {
    if start < 0 || end < start {
        return None;
    }
    let from = seek(usize::try_from(start).ok()?)?;
    let to = from + byte_of(&s[from..], ascii, usize::try_from(end - start).ok()?)?;
    Some((from, to))
}

pub fn slice(whole: &Value, start: i64, end: i64) -> Result<Value, String> {
    let (s, ascii) = whole.as_text_ascii();
    let p = slice_with(s, ascii, start, end, |n| byte_of(s, ascii, n))?;
    Ok(part_of(whole, p))
}

#[inline]
pub(crate) fn slice_with(
    s: &str,
    ascii: bool,
    start: i64,
    end: i64,
    seek: impl FnOnce(usize) -> Option<usize>,
) -> Result<&str, String> {
    let Some((from, to)) = byte_range(s, ascii, start, end, seek) else {
        return Err(format!(
            "text_slice from {start} to {end} is outside the text (length {})",
            length(s, ascii)
        ));
    };
    Ok(&s[from..to])
}

pub fn find(s: &str, ascii: bool, part: &str) -> Value {
    found(s, ascii, crate::search::find(s, part))
}

pub(crate) fn found(s: &str, ascii: bool, position: Option<usize>) -> Value {
    match position {
        Some(b) => some(Value::Int(char_of(s, ascii, b) as i64)),
        None => none(),
    }
}

pub fn find_from(s: &str, ascii: bool, part: &str, from: i64) -> Result<Value, String> {
    find_from_with(
        s,
        ascii,
        from,
        |n| byte_of(s, ascii, n),
        |start| crate::search::find(&s[start..], part),
    )
}

pub(crate) fn find_from_with(
    s: &str,
    ascii: bool,
    from: i64,
    seek: impl FnOnce(usize) -> Option<usize>,
    find: impl FnOnce(usize) -> Option<usize>,
) -> Result<Value, String> {
    let Some(start) = usize::try_from(from).ok().and_then(seek) else {
        return Err(format!(
            "text_find_from from {from} is outside the text (length {})",
            length(s, ascii)
        ));
    };
    let tail = &s[start..];
    Ok(match find(start) {
        Some(b) => some(Value::Int((from as usize + char_of(tail, ascii, b)) as i64)),
        None => none(),
    })
}

pub fn trim_set(whole: &Value, set: &str) -> Value {
    let (s, ascii) = whole.as_text_ascii();
    part_of(whole, trim_set_str(s, ascii, set))
}

pub(crate) fn trim_set_str<'a>(s: &'a str, ascii: bool, set: &str) -> &'a str {
    if set.is_empty() {
        return s;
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
        return &s[start..end];
    }
    s.trim_matches(|c: char| set.contains(c))
}

pub(crate) const SHORT_FIELD: usize = 16;

// A field selects one slot. The full string comparison decides equality.
// Even if all fields select the same slot, a miss inspects only one text.
// Map keys still use the process's keyed hash.
pub(crate) fn field_slot(bytes: &[u8], slots: usize) -> usize {
    (word(bytes).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 48) as usize % slots
}

/// A number made of the length and the first and last bytes, which most short texts that
/// differ have different. Equal bytes have equal numbers. It is no hash for a table: a
/// program's input can choose many texts with one number.
#[inline(always)]
pub(crate) fn word(bytes: &[u8]) -> u64 {
    let n = bytes.len();
    let word = if n >= 8 {
        let a = u64::from_le_bytes(bytes[..8].try_into().unwrap());
        let b = u64::from_le_bytes(bytes[n - 8..].try_into().unwrap());
        a ^ b.rotate_left(17)
    } else if n >= 4 {
        let a = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        let b = u32::from_le_bytes(bytes[n - 4..].try_into().unwrap());
        u64::from(a) | (u64::from(b) << 32)
    } else {
        bytes.iter().fold(0, |acc, &b| (acc << 8) | u64::from(b))
    };
    word ^ n as u64
}

/// Skip the cache for mostly distinct fields. Check at most 256 fields
/// and 8 KiB. A partial field at the end can only affect this estimate.
fn repeats_short_fields(s: &str, sep: u8) -> bool {
    let mut sample = [None; 256];
    let mut hits = 0;
    for field in s.as_bytes()[..s.len().min(8192)]
        .split(|&b| b == sep)
        .take(256)
    {
        if field.len() > SHORT_FIELD {
            continue;
        }
        let slot = &mut sample[field_slot(field, 256)];
        if slot.replace(field) == Some(field) {
            hits += 1;
            if hits >= 8 {
                return true;
            }
        }
    }
    false
}

const FIELD_SLOTS: usize = 4096;

/// Share repeated short fields in a large split. Each lookup checks two
/// slots. Collisions can cause a miss but cannot change the result.
fn split_large(s: &str, ascii: bool, sep: char) -> Items {
    let mut slots: Vec<[Option<Text>; 2]> = vec![[None, None]; FIELD_SLOTS];
    s.split(sep)
        .map(|p| {
            if p.len() > SHORT_FIELD {
                return part(p, ascii);
            }
            let slot = &mut slots[field_slot(p.as_bytes(), FIELD_SLOTS)];
            for t in slot.iter().flatten() {
                if t.as_str() == p {
                    return Value::Text(t.clone());
                }
            }
            let t = Text::new(p, ascii || p.is_ascii());
            slot[1] = slot[0].replace(t.clone());
            Value::Text(t)
        })
        .collect()
}

/// The two parts of a text of at most 64 bytes with one byte `sep`, an ASCII character.
pub(crate) fn split_pair(s: &str, sep: u8) -> Option<(&str, &str)> {
    if s.len() > 64 {
        return None;
    }
    let at = crate::search::find_byte(s.as_bytes(), sep)?;
    let (left, right) = (&s[..at], &s[at + 1..]);
    (crate::search::find_byte(right.as_bytes(), sep).is_none()).then_some((left, right))
}

#[inline]
pub fn split(s: &Value, separator: &str) -> Result<Value, String> {
    let ascii = s.as_text_ascii().1;
    split_with(s, separator, |left, right| {
        Value::List(
            [part(left, ascii), part(right, ascii)]
                .into_iter()
                .collect(),
        )
    })
}

/// The parts of the text `whole` between the separators. A part that is all of the text
/// shares its allocation. `pair` makes the list of two parts of a short text.
#[inline]
pub(crate) fn split_with(
    whole: &Value,
    separator: &str,
    pair: impl FnOnce(&str, &str) -> Value,
) -> Result<Value, String> {
    let (s, ascii) = whole.as_text_ascii();
    if separator.is_empty() {
        return Err("text_split needs a separator that is not empty".into());
    }
    if let &[byte] = separator.as_bytes() {
        if s.len() >= 65_536 && repeats_short_fields(s, byte) {
            return Ok(Value::List(split_large(s, ascii, char::from(byte))));
        }
        if let Some((left, right)) = split_pair(s, byte) {
            return Ok(pair(left, right));
        }
        let parts = crate::search::split_at_byte(s, byte);
        return Ok(Value::List(parts.map(|p| part_of(whole, p)).collect()));
    }
    let parts = crate::search::split(s, separator);
    Ok(Value::List(parts.map(|p| part_of(whole, p)).collect()))
}

pub fn join(parts: &[Value], separator: &str) -> Value {
    if let [only] = parts {
        return only.clone();
    }
    let mut ascii = separator.is_ascii() || parts.is_empty();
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

pub fn replace(whole: &Value, from: &str, to: &str) -> Result<Value, String> {
    let (s, ascii) = whole.as_text_ascii();
    if from.is_empty() {
        return Err("text_replace needs a text to replace that is not empty".into());
    }
    let mut matches = crate::search::matches(s, from);
    let Some(first) = matches.next() else {
        return Ok(whole.clone());
    };
    let mut out = crate::value::TextGrow::new(s.len() - from.len() + to.len());
    let mut last = 0;
    let mut out_ascii = to.is_ascii();
    for at in std::iter::once(first).chain(matches) {
        let part = &s[last..at];
        out_ascii &= ascii || part.is_ascii();
        out.push(part);
        out.push(to);
        last = at + from.len();
    }
    let tail = &s[last..];
    out_ascii &= ascii || tail.is_ascii();
    out.push(tail);
    Ok(Value::Text(out.finish(out_ascii)))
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
    Value::List(Items::from_codes(s))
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

/// Parse the decimal text after deleting every occurrence of one ASCII
/// byte. The sign, if any, is the first byte that survives deletion.
/// Accumulate negative values so I64::MIN is representable.
pub(crate) fn int_removing(s: &Value, skip: &Value) -> Option<i64> {
    int_without(s.as_text(), skip.as_text().as_bytes()[0])
}

pub(crate) fn int_without(s: &str, byte: u8) -> Option<i64> {
    let mut bytes = s.bytes().filter(|&b| b != byte).peekable();
    let negative = matches!(bytes.peek(), Some(b'-'));
    if negative || matches!(bytes.peek(), Some(b'+')) {
        bytes.next();
    }
    bytes.peek()?;
    let n = bytes.try_fold(0_i64, |n, b| {
        if !b.is_ascii_digit() {
            return None;
        }
        n.checked_mul(10)?.checked_sub(i64::from(b - b'0'))
    });
    n.and_then(|v| if negative { Some(v) } else { v.checked_neg() })
}

pub(crate) fn optional_int(n: Option<i64>) -> Value {
    match n {
        Some(n) => some(Value::Int(n)),
        None => none(),
    }
}

/// A decimal integer: an optional `+` or `-`, then digits. `int_of_digits` reads no
/// `+`.
pub fn parse_int(s: &str) -> Value {
    optional_int(s.parse().ok())
}

/// Decimal or exponent notation, `inf`, `infinity`, or `NaN` (any case), with an
/// optional sign.
///
/// For strings longer than 100 bytes, normalizes the mantissa and exponent in `i64` before
/// delegating to `str::parse::<f64>()` so massive compensating exponents (e.g.
/// `"1" + "0"*70000 + "e-70000"`) do not hit Rust std's `0x10000` exponent clamp.
pub fn parse_f64_str(s: &str) -> Option<f64> {
    if s.len() <= 100 {
        return s.parse::<f64>().ok();
    }
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut neg = false;
    match bytes.first().copied() {
        Some(b'-') => {
            neg = true;
            i = 1;
        }
        Some(b'+') => {
            i = 1;
        }
        _ => {}
    }

    const MAX_SIG_DIGITS: usize = 768;
    let mut digits: Vec<u8> = Vec::with_capacity(64);
    let mut exp10: i64 = 0;
    let mut trunc_nz = false;
    let mut has_digit = false;

    while i < bytes.len() && bytes[i].is_ascii_digit() {
        has_digit = true;
        let d = bytes[i];
        if !(digits.is_empty() && d == b'0') {
            if digits.len() < MAX_SIG_DIGITS {
                digits.push(d);
            } else {
                exp10 += 1;
                if d != b'0' {
                    trunc_nz = true;
                }
            }
        }
        i += 1;
    }

    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            has_digit = true;
            let d = bytes[i];
            if digits.len() < MAX_SIG_DIGITS {
                exp10 -= 1;
                if !(digits.is_empty() && d == b'0') {
                    digits.push(d);
                }
            } else if d != b'0' {
                trunc_nz = true;
            }
            i += 1;
        }
    }

    if !has_digit {
        return None;
    }

    let mut parsed_exp: i64 = 0;
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        let mut exp_neg = false;
        if i < bytes.len() {
            if bytes[i] == b'-' {
                exp_neg = true;
                i += 1;
            } else if bytes[i] == b'+' {
                i += 1;
            }
        }
        let mut has_exp_digit = false;
        let mut exp_val: i64 = 0;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            has_exp_digit = true;
            if exp_val < 1_000_000_000_000_000 {
                exp_val = exp_val * 10 + i64::from(bytes[i] - b'0');
            }
            i += 1;
        }
        if !has_exp_digit {
            return None;
        }
        parsed_exp = if exp_neg { -exp_val } else { exp_val };
    }

    if i != bytes.len() {
        return None;
    }

    if digits.is_empty() {
        return Some(if neg { -0.0 } else { 0.0 });
    }

    if trunc_nz {
        digits.push(b'1');
        exp10 -= 1;
    } else {
        while digits.len() > 1 && digits.last() == Some(&b'0') {
            digits.pop();
            exp10 += 1;
        }
    }

    let total_exp = exp10.saturating_add(parsed_exp);
    let sci_exp = total_exp.saturating_add(digits.len() as i64 - 1);
    if sci_exp > 309 {
        return Some(if neg {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    if sci_exp < -326 {
        return Some(if neg { -0.0 } else { 0.0 });
    }

    let mut norm = String::with_capacity(digits.len() + 16);
    if neg {
        norm.push('-');
    }
    // `digits` only contains ASCII '0'..='9'.
    norm.push_str(std::str::from_utf8(&digits).expect("digits are ASCII"));
    let mut ebuf = [0u8; 20];
    norm.push('e');
    norm.push_str(int_digits(total_exp, &mut ebuf));
    norm.parse::<f64>().ok()
}

/// Decimal or exponent notation, `inf`, `infinity`, or `NaN` (any case), with an
/// optional sign.
pub fn parse_f64(s: &str) -> Value {
    match parse_f64_str(s) {
        Some(f) => some(Value::F64(f)),
        None => none(),
    }
}

/// The fewest digits that read back as the same number, in decimal notation, or in
/// exponent notation below 1e-4 or from 1e16. Always has a `.` or an exponent.
pub fn of_f64(f: f64) -> Value {
    match decimal::short(f, &mut decimal::Buffer::default()) {
        Some(s) => Value::Text(Text::new(s, true)),
        None => Value::text(Formatted::new(format_args!("{f:?}")).as_str()),
    }
}

/// Rounds toward zero. Stops the program for NaN and for values outside `I64`.
pub fn int_of_f64(f: f64) -> Result<Value, String> {
    // -2^63 is exact in F64; 2^63 is the first value above `i64::MAX`.
    if f.is_nan() || f < -9_223_372_036_854_775_808.0 || f >= 9_223_372_036_854_775_808.0 {
        return Err(format!("int_of_f64: {f:?} does not fit in I64"));
    }
    Ok(Value::Int(f as i64))
}

/// Part `p` of the text `whole`: `whole` itself, with one more reference, when the part is
/// all of it.
#[inline]
pub fn part_of(whole: &Value, p: &str) -> Value {
    let (s, ascii) = whole.as_text_ascii();
    if p.len() == s.len() {
        return whole.clone();
    }
    part(p, ascii)
}

/// Part of a text whose ASCII flag is `ascii`.
#[inline]
pub fn part(p: &str, ascii: bool) -> Value {
    Value::Text(Text::new(p, ascii || p.is_ascii()))
}

/// The decimal digits of `n`, after a `-` when it is negative, written at the end of
/// `buf`: what `format!("{n}")` writes, without the formatting machinery.
pub fn int_digits(n: i64, buf: &mut [u8; 20]) -> &str {
    std::str::from_utf8(int_digit_bytes(n, buf)).expect("digits and `-` are ASCII")
}

/// A byte buffer can take the digits without validating each integer as UTF-8.
#[inline(always)]
pub(crate) fn int_digit_bytes(n: i64, buf: &mut [u8; 20]) -> &[u8] {
    // Write two digits per division. Only the leading group may be one digit.
    const PAIRS: [[u8; 2]; 100] = {
        let mut pairs = [[0; 2]; 100];
        let mut i = 0;
        while i < pairs.len() {
            pairs[i] = [b'0' + (i / 10) as u8, b'0' + (i % 10) as u8];
            i += 1;
        }
        pairs
    };
    let mut at = buf.len();
    let mut u = n.unsigned_abs();
    while u >= 100 {
        at -= 2;
        buf[at..at + 2].copy_from_slice(&PAIRS[(u % 100) as usize]);
        u /= 100;
    }
    if u < 10 {
        at -= 1;
        buf[at] = b'0' + u as u8;
    } else {
        at -= 2;
        buf[at..at + 2].copy_from_slice(&PAIRS[u as usize]);
    }
    if n < 0 {
        at -= 1;
        buf[at] = b'-';
    }
    &buf[at..]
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
    fn texts_are_the_same_only_when_every_byte_and_the_length_are() {
        for len in 0..=40 {
            let a: String = (0..len).map(|i| (b'a' + i % 26) as char).collect();
            assert!(super::same(&a, &a.clone()), "length {len}");
            for at in 0..a.len() {
                let mut b = a.clone();
                b.replace_range(at..=at, "-");
                assert!(!super::same(&a, &b), "length {len}, byte {at}");
            }
            for shorter in 0..a.len() {
                assert!(!super::same(&a, &a[..shorter]), "{len} and {shorter}");
                assert!(!super::same(&a[..shorter], &a), "{shorter} and {len}");
            }
        }
    }

    #[test]
    fn deleting_a_byte_before_integer_parsing_matches_the_two_calls() {
        use crate::value::Value;
        for skip in ['.', '_', '+', '-', '0', '9', '\0'] {
            let sep = Value::text(&skip.to_string());
            let check = |s: &str| {
                let want = s.replace(skip, "").parse::<i64>().ok();
                assert_eq!(
                    super::int_removing(&Value::text(s), &sep),
                    want,
                    "{s:?} {skip:?}"
                );
            };
            for s in [
                "",
                "+",
                "-",
                "0",
                "1_000",
                "..+.1.0.",
                ".-.0",
                "1.2.3",
                "++1",
                "-+1",
                "٠",
                "12é",
                " 1",
                "1\0",
                "00000000000000000000000042",
                "9223372036854775807",
                "9223372036854775808",
                "-9223372036854775808",
                "-9223372036854775809",
            ] {
                check(s);
            }
            for i in -100..=100 {
                let s = ((i64::MAX / 100) * i).to_string();
                for at in 0..=s.len() {
                    check(&format!("{}{skip}{}", &s[..at], &s[at..]));
                }
            }
        }
    }

    #[test]
    fn split_samples_short_fields_before_allocating_a_cache() {
        let unique = (0..1000)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        assert!(!super::repeats_short_fields(&unique, b','));
        assert!(!super::repeats_short_fields(
            &"日本語日本語,".repeat(1000),
            b','
        ));
        assert!(super::repeats_short_fields(&"a,é,,a,".repeat(1000), b','));
    }

    #[test]
    fn split_shares_two_different_fields_in_the_same_slot() {
        let mut first = vec![None; super::FIELD_SLOTS];
        for i in 0..=super::FIELD_SLOTS {
            let field = i.to_string();
            let slot = super::field_slot(field.as_bytes(), first.len());
            if let Some(other) = first[slot].replace(field.clone()) {
                let input = format!("{field},{other},{field},{other}");
                let items = super::split_large(&input, true, ',');
                let fields = items.values();
                for (v, expected) in fields.iter().zip(input.split(',')) {
                    assert_eq!(v.as_text(), expected);
                    assert_eq!(v.count(), Some(2));
                }
                return;
            }
        }
        unreachable!("more fields than slots");
    }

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
        // Cover every pair of digits, including zeros inside a number.
        values.extend(-10_000..=10_000);
        for n in values {
            let mut buf = [0; 20];
            assert_eq!(super::int_digits(n, &mut buf), format!("{n}"));
        }
    }
}

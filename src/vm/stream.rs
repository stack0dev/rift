//! A private list that a loop only appends to and serializes once can
//! instead hold the UTF-8 bytes written so far. The buffer is an ordinary
//! owned value, so stops and early returns need no separate cleanup.
use super::{Bytes, Text, Value};
use crate::{json, json_value, text, thin};
use std::fmt::Write;

/// Store a separator after each element, including empty ones. This
/// distinguishes one empty element from an empty list for the next push.
#[inline]
pub(crate) fn append<const N: usize>(buf: Value, sep: &Value, parts: [&str; N]) -> Value {
    append_bytes(buf, sep, parts.map(str::as_bytes))
}

#[inline]
fn append_bytes<const N: usize>(buf: Value, sep: &Value, parts: [&[u8]; N]) -> Value {
    let mut bytes = buf.into_bytes();
    bytes.extend_parts(parts, sep.as_text().as_bytes());
    Value::Bytes(bytes)
}

pub(crate) fn decimal(buf: Value, sep: &Value, a: &Value, n: i64, c: &Value) -> Value {
    append_bytes(
        buf,
        sep,
        [
            a.as_text().as_bytes(),
            text::int_digit_bytes(n, &mut [0; 20]),
            c.as_text().as_bytes(),
        ],
    )
}

pub(crate) fn finish(buf: &Value, sep: &Value) -> Value {
    let bytes = buf.as_bytes().as_slice();
    let len = bytes.len().saturating_sub(sep.as_text().len());
    Value::text(std::str::from_utf8(&bytes[..len]).expect("joined complete UTF-8 strings"))
}

pub(crate) fn json_push(buf: Value, item: Value) -> Value {
    let mut bytes = buf.into_bytes();
    let comma = !bytes.is_empty();
    let mut row = Row::new(&mut bytes);
    if comma {
        row.push(",");
    }
    json_value::write_to(&mut row, &item);
    row.flush();
    Value::Bytes(bytes)
}

pub(crate) fn json_finish(buf: &Value) -> Value {
    let s = std::str::from_utf8(buf.as_bytes().as_slice()).expect("complete JSON values");
    Value::Text(Text::build(s.len() + 2, s.is_ascii(), |out| {
        out.push("[");
        out.push(s);
        out.push("]");
    }))
}

/// Stage short writes on the stack to reserve space in the owned buffer
/// only once per row. Long strings go straight into the buffer.
const ROW_BYTES: usize = 256;

struct Row<'a> {
    out: &'a mut Bytes,
    data: [u8; ROW_BYTES],
    len: usize,
}

impl<'a> Row<'a> {
    fn new(out: &'a mut Bytes) -> Self {
        Self {
            out,
            data: [0; ROW_BYTES],
            len: 0,
        }
    }

    /// The next `len` bytes of the row, or `None` when they do not fit in an empty one.
    #[inline(always)]
    fn take(&mut self, len: usize) -> Option<&mut [u8]> {
        if len > ROW_BYTES - self.len {
            self.flush();
            if len > ROW_BYTES {
                return None;
            }
        }
        let start = self.len;
        self.len += len;
        Some(&mut self.data[start..self.len])
    }

    #[inline(always)]
    fn bytes(&mut self, s: &[u8]) {
        match self.take(s.len()) {
            Some(to) => thin::copy_bytes(s, to),
            None => self.out.extend_from_slice(s),
        }
    }

    #[inline(always)]
    fn push(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }

    fn flush(&mut self) {
        self.out.extend_from_slice(&self.data[..self.len]);
        self.len = 0;
    }
}

impl json::Sink for Row<'_> {
    #[inline(always)]
    fn number(&mut self, digits: &[u8]) {
        self.bytes(digits);
    }

    #[inline]
    fn quoted(&mut self, s: &str) {
        if let Some([first, text @ .., last]) = self.take(s.len() + 2) {
            *first = b'"';
            thin::copy_bytes(s.as_bytes(), text);
            *last = b'"';
        } else {
            self.push("\"");
            self.push(s);
            self.push("\"");
        }
    }
}

impl Write for Row<'_> {
    #[inline(always)]
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.push(s);
        Ok(())
    }
}

/// Join a repeated literal in one allocation. Copy short runs in blocks
/// so each small piece does not need its own pair of writes.
pub(crate) fn repeat(count: i64, sep: &Value, item: Value) -> Value {
    if count == 0 {
        return Value::text("");
    }
    if count == 1 {
        return item;
    }
    let (part, ascii) = item.as_text_ascii();
    let (sep, sep_ascii) = sep.as_text_ascii();
    let stride = part.len() + sep.len();
    if stride == 0 {
        return item;
    }
    let copies = count as usize - 1;
    let len = stride
        .checked_mul(copies)
        .and_then(|n| n.checked_add(part.len()))
        .expect("joined text too large");
    Value::Text(Text::build(len, ascii && sep_ascii, |out| {
        out.push(part);
        const BLOCK: usize = 512;
        let batch = (BLOCK / stride).min(copies);
        if batch > 1 {
            let mut buf = [0; BLOCK];
            let buf = &mut buf[..batch * stride];
            for pair in buf.chunks_exact_mut(stride) {
                pair[..sep.len()].copy_from_slice(sep.as_bytes());
                pair[sep.len()..].copy_from_slice(part.as_bytes());
            }
            let block = std::str::from_utf8(buf).expect("complete UTF-8 strings");
            for _ in 0..copies / batch {
                out.push(block);
            }
            out.push(&block[..(copies % batch) * stride]);
        } else {
            for _ in 0..copies {
                out.push(sep);
                out.push(part);
            }
        }
    }))
}

/// A one-byte separator cannot occur inside a UTF-8 code point.
/// After the final field start is one past the end, even for empty input.
#[inline]
pub(crate) fn split_end(s: &Value, start: i64, sep: i64) -> i64 {
    split_bound(s, start, s.as_text().len() as i64, sep)
}

/// The separator must occur inside this row. Return an absolute byte
/// offset so field reads can keep using the original text. Always inline: a loop over the
/// parts of a text runs this once for each part.
#[inline(always)]
pub(crate) fn split_bound(s: &Value, start: i64, limit: i64, sep: i64) -> i64 {
    if start < limit
        && let Some(n) = crate::search::find_byte(
            &s.as_text().as_bytes()[start as usize..limit as usize],
            sep as u8,
        )
    {
        return start + n as i64;
    }
    limit
}

#[inline]
pub(crate) fn split_field(s: &Value, start: i64, end: i64) -> (&str, bool) {
    let (text, ascii) = s.as_text_ascii();
    (&text[start as usize..end as usize], ascii)
}

/// `vm::map_find` with the field from `start` to `end` of `s` as the key.
#[inline]
pub(crate) fn find(map: &Value, s: &Value, start: i64, end: i64) -> i64 {
    let (key, _) = split_field(s, start, end);
    super::entry_address(map.as_map().text_value(key))
}

#[inline]
pub(crate) fn get_or(
    map: &Value,
    s: &Value,
    start: i64,
    end: i64,
    default: Value,
    release: impl FnOnce(Value),
) -> Value {
    let (key, _) = split_field(s, start, end);
    if let Some(value) = map.as_map().text_value_noting(key) {
        release(default);
        value.clone()
    } else {
        default
    }
}

#[inline]
pub(crate) fn set(
    map: Value,
    s: &Value,
    start: i64,
    end: i64,
    v: Value,
    release: impl FnOnce(Value),
) -> Value {
    let (key, _) = split_field(s, start, end);
    let mut map = map.into_map();
    if let Some(old) = map.make_mut().insert_text(key, v) {
        release(old);
    }
    Value::Map(map)
}

#[inline]
pub(crate) fn split_second(s: &Value, first_end: i64, sep: i64) -> Result<(&str, bool), String> {
    split_second_bound(s, first_end, s.as_text().len() as i64, sep)
}

#[inline]
pub(crate) fn split_second_bound(
    s: &Value,
    first_end: i64,
    limit: i64,
    sep: i64,
) -> Result<(&str, bool), String> {
    let (text, ascii) = s.as_text_ascii();
    if first_end == limit {
        return Err(super::list_index_error(1, 1));
    }
    let rest = &text[first_end as usize + 1..limit as usize];
    let field =
        crate::search::find_byte(rest.as_bytes(), sep as u8).map_or(rest, |end| &rest[..end]);
    Ok((field, ascii))
}

/// Read a number directly from the second field of a row. An ASCII
/// byte requests deletion of that byte. A negative value keeps all bytes.
pub(crate) fn split_number(
    s: &Value,
    first_end: i64,
    limit: i64,
    sep: i64,
    skip: i64,
) -> Result<Option<i64>, String> {
    let (part, _) = split_second_bound(s, first_end, limit, sep)?;
    Ok(if let Ok(byte) = u8::try_from(skip) {
        text::int_without(part, byte)
    } else {
        part.parse().ok()
    })
}

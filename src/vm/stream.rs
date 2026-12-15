//! A private list that a loop only appends to and serializes once can
//! instead hold the UTF-8 bytes written so far. The buffer is an ordinary
//! owned value, so stops and early returns need no separate cleanup.
use super::{Bytes, Text, Value};
use crate::{json_value, text};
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
    for part in parts {
        bytes.extend_from_slice(part);
    }
    bytes.extend_from_slice(sep.as_text().as_bytes());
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

    #[inline]
    fn push(&mut self, s: &str) {
        if s.len() > ROW_BYTES - self.len {
            self.flush();
            if s.len() > ROW_BYTES {
                self.out.extend_from_slice(s.as_bytes());
                return;
            }
        }
        let end = self.len + s.len();
        self.data[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
    }

    fn flush(&mut self) {
        self.out.extend_from_slice(&self.data[..self.len]);
        self.len = 0;
    }
}

impl Write for Row<'_> {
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

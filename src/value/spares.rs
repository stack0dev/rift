//! A native run can reuse short temporary texts after their last use.
//! Each slot accepts just one byte length. The header and the allocation
//! layout never change. No spare outlives the native context.
//! A two-field split can also reuse a list. Clear both fields before
//! storing the list so no spare keeps a shared or large value alive.
use super::{Items, Text, Thin, Value};
use crate::items::ViewMut;
use crate::text;

// Enough bytes for any decimal I64, including its sign.
const MAX: usize = 20;

#[derive(Default)]
pub(crate) struct TextBuffers {
    bytes: [Option<Thin<u8>>; MAX + 1],
    pair: Option<Items>,
}

impl TextBuffers {
    #[inline]
    fn save(&mut self, t: Text) {
        if let Some(slot) = self.bytes.get_mut(t.as_str().len())
            && slot.is_none()
            && t.count() == 1
        {
            *slot = Some(t.0);
        }
    }

    #[inline]
    pub(crate) fn release(&mut self, value: Value) {
        match value {
            Value::Text(t) => self.save(t),
            Value::List(mut items)
                if self.pair.is_none()
                    && items.len() == 2
                    && items.cap() == 2
                    && matches!(items.as_values(), Some([Value::Text(_), Value::Text(_)]))
                    && items.is_unique() =>
            {
                let ViewMut::Values(values) = items.view_mut() else {
                    unreachable!()
                };
                for v in values {
                    if let Value::Text(t) = std::mem::replace(v, Value::Unit) {
                        self.save(t);
                    }
                }
                self.pair = Some(items);
            }
            _ => {}
        }
    }

    #[inline]
    fn write(&mut self, a: &str, b: &str, ascii: bool) -> Value {
        debug_assert_eq!(ascii, a.is_ascii() && b.is_ascii());
        let len = a.len() + b.len();
        if let Some(slot) = self.bytes.get_mut(len)
            && let Some(mut bytes) = slot.take()
            && bytes.flag() == ascii
            && let Some(data) = bytes.get_mut()
        {
            let (left, right) = data.split_at_mut(a.len());
            left.copy_from_slice(a.as_bytes());
            right.copy_from_slice(b.as_bytes());
            // Both parts are complete UTF-8 strings. The flag agrees with
            // the new contents, and no other handle sees the write.
            return Value::Text(Text(bytes));
        }
        Value::Text(Text::build(len, ascii, |fill| {
            fill.push(a);
            fill.push(b);
        }))
    }

    pub(crate) fn concat(&mut self, a: &Value, b: &Value) -> Value {
        let (a, x) = a.as_text_ascii();
        let (b, y) = b.as_text_ascii();
        self.write(a, b, x && y)
    }

    pub(crate) fn decimal(&mut self, n: i64) -> Value {
        self.write(text::int_digits(n, &mut [0; MAX]), "", true)
    }

    #[inline]
    pub(crate) fn part(&mut self, s: &str, ascii: bool) -> Value {
        self.write(s, "", ascii || s.is_ascii())
    }

    pub(crate) fn split(&mut self, s: &Value, sep: &Value) -> Result<Value, String> {
        let (s, ascii) = s.as_text_ascii();
        text::split_with(s, ascii, sep.as_text(), |a, b| {
            let left = self.part(a, ascii);
            let right = self.part(b, ascii);
            if let Some(mut pair) = self.pair.take() {
                let ViewMut::Values(values) = pair.view_mut() else {
                    unreachable!()
                };
                values[0] = left;
                values[1] = right;
                Value::List(pair)
            } else {
                Value::List([left, right].into_iter().collect())
            }
        })
    }

    pub(crate) fn replace(&mut self, s: &Value, from: &Value, to: &Value) -> Result<Value, String> {
        let (src, ascii) = s.as_text_ascii();
        if to.as_text().is_empty()
            && let &[byte] = from.as_text().as_bytes()
            && let Some((left, right)) = text::split_pair(src, char::from(byte))
        {
            // Removing an ASCII byte preserves the ASCII flag.
            return Ok(self.write(left, right, ascii));
        }
        text::replace(src, ascii, from.as_text(), to.as_text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm;

    #[test]
    fn only_unique_short_texts_can_supply_storage() {
        let mut spares = TextBuffers::default();
        let keep = Value::text("é");
        spares.release(keep.clone());
        spares.release(Value::text(&"a".repeat(MAX + 1)));
        assert!(spares.bytes.iter().all(Option::is_none));
        assert_eq!(keep.count(), Some(1));
        spares.release(keep);
        assert!(spares.bytes[2].is_some());
        assert_eq!(spares.decimal(19).as_text_ascii(), ("19", true));
        for n in [i64::MIN, i64::MAX, -1, 0, 1] {
            let out = spares.decimal(n);
            assert_eq!(out.as_text(), n.to_string());
            spares.release(out);
        }
    }

    #[test]
    fn a_shared_list_or_field_survives_reuse() {
        let mut spares = TextBuffers::default();
        let sep = Value::text(";");
        let pair = spares.split(&Value::text("é;a"), &sep).unwrap();
        spares.release(pair.clone());
        assert!(spares.pair.is_none());
        let first = pair.as_list().values()[0].clone();
        spares.release(pair);
        assert_eq!(first.count(), Some(1));
        assert!(spares.pair.is_some());
        let next = spares.split(&Value::text("xx;b"), &sep).unwrap();
        assert!(spares.pair.is_none());
        assert_eq!(first.as_text_ascii(), ("é", false));
        assert_eq!(next.as_list().values()[0].as_text_ascii(), ("xx", true));
        assert_eq!(next.as_list().values()[1].as_text(), "b");
    }

    #[test]
    fn recycled_text_matches_the_interpreter_including_ascii_flags() {
        let mut spares = TextBuffers::default();
        for a in [
            "",
            ";",
            ";é",
            "東京;",
            "a;;b",
            "a;b",
            "a\0;b",
            "🦀;日",
            &"a;".repeat(40),
        ] {
            let input = Value::text(a);
            for sep in [";", "a", "é", ";;", "\0", "🦀", "none", ""] {
                let part = Value::text(sep);
                for to in ["", "Ω"] {
                    let to = Value::text(to);
                    let got = spares.replace(&input, &part, &to);
                    let want = vm::text_replace(&input, &part, &to);
                    assert_eq!(got, want);
                    if let Ok(out) = got {
                        assert_eq!(out.as_text_ascii().1, out.as_text().is_ascii());
                        spares.release(out);
                    }
                }
                let got = spares.split(&input, &part);
                assert_eq!(got, vm::text_split(&input, &part));
                if let Ok(pair) = got {
                    for field in pair.as_list().values() {
                        assert_eq!(field.as_text_ascii().1, field.as_text().is_ascii());
                    }
                    spares.release(pair);
                }
                let joined = spares.concat(&input, &part);
                assert_eq!(joined, vm::concat(&input, &part));
                assert_eq!(joined.as_text_ascii().1, joined.as_text().is_ascii());
                spares.release(joined);
            }
        }
    }
}

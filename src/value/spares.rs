//! A native run can reuse short temporary texts after their last use.
//! A spare must have the requested byte length. The header and the allocation
//! layout never change. No spare outlives the native context.
//! A two-field split can also reuse a list. Clear both fields before
//! storing the list so no spare keeps a shared or large value alive.
use super::{Items, Text, Thin, Value};
use crate::items::ViewMut;
use crate::text;

// Enough bytes for any decimal I64, including its sign.
const MAX: usize = 20;
// Longer fields share a small table. Even if all slots hold their
// largest text, the run retains at most 4 KiB of extra text bytes.
const FIELD_MAX: usize = 256;
const SLOTS: usize = 16;

#[derive(Default)]
pub(crate) struct TextBuffers {
    bytes: [Option<Thin<u8>>; MAX + 1],
    longer: [Option<Thin<u8>>; SLOTS],
    pair: Option<Items>,
}

impl TextBuffers {
    #[inline]
    fn slot(&mut self, len: usize) -> Option<&mut Option<Thin<u8>>> {
        if len <= MAX {
            Some(&mut self.bytes[len])
        } else if len <= FIELD_MAX {
            Some(&mut self.longer[len % SLOTS])
        } else {
            None
        }
    }

    #[inline]
    fn save(&mut self, t: Text) {
        if let Some(slot) = self.slot(t.as_str().len())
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
        if let Some(slot) = self.slot(len)
            && let Some(mut bytes) = slot.take()
            && bytes.as_slice().len() == len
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

    /// Part `p` of the text `whole`, as `text::part_of` makes it.
    #[inline]
    pub(crate) fn part_of(&mut self, whole: &Value, p: &str) -> Value {
        let (s, ascii) = whole.as_text_ascii();
        if p.len() == s.len() {
            return whole.clone();
        }
        self.part(p, ascii)
    }

    pub(crate) fn split(&mut self, s: &Value, sep: &Value) -> Result<Value, String> {
        let ascii = s.as_text_ascii().1;
        text::split_with(s, sep.as_text(), |a, b| {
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
            && let Some((left, right)) = text::split_pair(src, byte)
        {
            // Removing an ASCII byte preserves the ASCII flag.
            return Ok(self.write(left, right, ascii));
        }
        text::replace(s, from.as_text(), to.as_text())
    }
}

/// A discarded record can supply storage for the next record of the
/// same size. Release every field now, including resources, and keep at
/// most one empty allocation per size in this native run.
#[derive(Default)]
pub(crate) struct Records([Option<super::Fields>; 9]);

impl Records {
    #[inline]
    pub(crate) fn save(&mut self, value: Value) {
        if let Value::Record(fields) = value {
            self.save_fields(fields)
        }
    }

    #[inline]
    pub(crate) fn save_fields(&mut self, mut fields: super::Fields) {
        if let Some(slot) = self.0.get_mut(fields.len())
            && slot.is_none()
            && let Some(data) = fields.get_mut()
        {
            data.fill_with(|| Value::Unit);
            *slot = Some(fields);
        }
    }

    #[inline]
    pub(crate) fn take(&mut self, n: usize) -> Option<super::Fields> {
        self.0.get_mut(n)?.take()
    }

    #[inline]
    pub(crate) fn integer(&mut self, n: Option<i64>) -> Value {
        if let Some(n) = n
            && let Some(mut fields) = self.take(1)
        {
            fields.get_mut().expect("the spare has one owner")[0] = Value::Int(n);
            return Value::Variant(0, Some(fields));
        }
        text::optional_int(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm;

    #[test]
    fn longer_fields_must_match_the_length_and_the_ascii_flag() {
        let mut spares = TextBuffers::default();
        let a = "a".repeat(MAX + 1);
        let b = "b".repeat(MAX + 1 + SLOTS);
        spares.release(Value::text(&a));
        let out = spares.part(&b, true);
        assert_eq!(out.as_text_ascii(), (b.as_str(), true));
        spares.release(out);
        let c = "é".to_owned() + &b[2..];
        let out = spares.part(&c, false);
        assert_eq!(out.as_text_ascii(), (c.as_str(), false));
        spares.release(out);
        assert_eq!(spares.part(&b, true).as_text_ascii(), (b.as_str(), true));
    }

    #[test]
    fn record_spares_release_their_contents_and_never_change_shared_fields() {
        use crate::value::Fields;
        let mut pool = Records::default();
        let held = Value::text("old");
        for n in [0, 1, 8, 9] {
            let fields = Fields::from_exact((0..n).map(|_| held.clone()));
            let ptr = fields.as_ptr();
            pool.save(Value::Record(fields.clone()));
            assert!(pool.take(n).is_none());
            assert!(fields.iter().all(|v| v == &held));
            pool.save(Value::Record(fields));
            assert_eq!(held.count(), Some(1));
            if n == 9 {
                assert!(pool.take(n).is_none());
            } else {
                let empty = pool.take(n).unwrap();
                assert_eq!(empty.as_ptr(), ptr);
                assert_eq!(empty.len(), n);
                assert!(empty.iter().all(|v| matches!(v, Value::Unit)));
            }
        }
        pool.save_fields([Value::Int(4)].into());
        let first = pool.integer(Some(i64::MIN));
        assert_eq!(first, text::optional_int(Some(i64::MIN)));
        assert!(pool.take(1).is_none());
        assert_eq!(pool.integer(None), text::optional_int(None));
    }

    #[test]
    fn only_unique_short_texts_can_supply_storage() {
        let mut spares = TextBuffers::default();
        let keep = Value::text("é");
        spares.release(keep.clone());
        spares.release(Value::text(&"a".repeat(FIELD_MAX + 1)));
        assert!(spares.longer.iter().all(Option::is_none));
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

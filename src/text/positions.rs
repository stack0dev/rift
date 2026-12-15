//! A native run can reuse character positions in an immutable UTF-8 text.
//! Sequential reads continue at the last position. Repeated long seeks
//! build a sparse index. ASCII already has constant-time indexing.
use crate::value::{Text, Value};

const MIN: usize = 128;
const MAX: usize = 8 * 1024 * 1024;
const STRIDE: usize = 128;

#[derive(Default)]
pub(crate) struct Positions {
    slots: [Slot; 2],
    next: usize,
}

#[derive(Default)]
struct Slot {
    address: usize,
    index: Option<Index>,
}

struct Index {
    text: Text,
    length: Option<usize>,
    character: usize,
    byte: usize,
    scanned: usize,
    offsets: Vec<u32>,
}

impl Positions {
    fn index(&mut self, value: &Value) -> Option<&mut Index> {
        let Value::Text(text) = value else {
            unreachable!("expected text")
        };
        debug_assert!(!text.ascii());
        if !(MIN..=MAX).contains(&text.as_str().len()) {
            return None;
        }
        let address = text.as_ptr() as usize;
        let Some(i) = self.slots.iter().position(|s| s.address == address) else {
            self.slots[self.next] = Slot {
                address,
                index: None,
            };
            self.next ^= 1;
            return None;
        };
        self.next = i ^ 1;
        // An address seen once is only a hint. The index owns a reference
        // from its first use so no other text can reuse that address.
        Some(self.slots[i].index.get_or_insert_with(|| Index {
            text: text.clone(),
            length: None,
            character: 0,
            byte: 0,
            scanned: 0,
            offsets: Vec::new(),
        }))
    }

    #[inline]
    pub(crate) fn length(&mut self, value: &Value) -> i64 {
        let (s, ascii) = value.as_text_ascii();
        if ascii {
            return s.len() as i64;
        }
        let Some(index) = self.index(value) else {
            return s.chars().count() as i64;
        };
        *index.length.get_or_insert_with(|| s.chars().count()) as i64
    }

    #[inline]
    pub(crate) fn byte_of(&mut self, value: &Value, n: usize) -> Option<usize> {
        let (s, ascii) = value.as_text_ascii();
        if !ascii && let Some(index) = self.index(value) {
            return index.seek(n);
        }
        super::byte_of(s, ascii, n)
    }
}

impl Index {
    fn seek(&mut self, n: usize) -> Option<usize> {
        let s = self.text.as_str();
        if n > self.length.unwrap_or(s.len()) {
            return None;
        }
        let byte = if n < self.character && self.character - n <= STRIDE && self.character - n < n {
            s[..self.byte]
                .char_indices()
                .rev()
                .nth(self.character - n - 1)?
                .0
        } else {
            let (mut at, mut base) = if n >= self.character {
                (self.character, self.byte)
            } else {
                (0, 0)
            };
            if !self.offsets.is_empty() && n - at >= STRIDE {
                base = *self.offsets.get(n / STRIDE)? as usize;
                at = n / STRIDE * STRIDE;
            }
            let result = base + super::byte_of(&s[base..], false, n - at)?;
            if self.scanned < 2 * s.len() {
                self.scanned += result - base;
                if self.scanned >= 2 * s.len() {
                    self.build();
                }
            }
            result
        };
        self.byte = byte;
        self.character = n;
        Some(byte)
    }

    fn build(&mut self) {
        let s = self.text.as_str();
        // The final boundary is a valid position, even when the number
        // of characters is an exact multiple of STRIDE.
        if self
            .offsets
            .try_reserve_exact(s.len() / STRIDE + 1)
            .is_err()
        {
            return;
        }
        self.offsets.extend(
            s.char_indices()
                .map(|(i, _)| i)
                .chain(std::iter::once(s.len()))
                .step_by(STRIDE)
                .map(|i| i as u32),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn positions(s: &str) -> Vec<usize> {
        s.char_indices()
            .map(|(b, _)| b)
            .chain(std::iter::once(s.len()))
            .collect()
    }

    #[test]
    fn walks_reuse_the_last_boundary_and_long_seeks_build_an_index() {
        let mut cache = Positions::default();
        for n in [STRIDE * 5 - 1, STRIDE * 5, STRIDE * 5 + 1] {
            let s: String = "aé\u{301}🤖界".chars().cycle().take(n).collect();
            let want = positions(&s);
            let v = Value::text(&s);
            for (i, &b) in want.iter().enumerate() {
                assert_eq!(cache.byte_of(&v, i), Some(b));
            }
            for (i, &b) in want.iter().enumerate().rev() {
                assert_eq!(cache.byte_of(&v, i), Some(b));
            }
            let index = cache.index(&v).unwrap();
            assert!(index.offsets.is_empty());
            assert!(index.scanned <= s.len() + 4);
            for _ in 0..4 {
                cache.byte_of(&v, n);
                cache.byte_of(&v, 0);
            }
            assert_eq!(cache.index(&v).unwrap().offsets.len(), n / STRIDE + 1);
            for i in (0..=n).map(|i| i * 373 % (n + 1)) {
                assert_eq!(cache.byte_of(&v, i), Some(want[i]));
            }
            assert_eq!(cache.byte_of(&v, n), Some(s.len()));
            assert_eq!(cache.byte_of(&v, n + 1), None);
            assert_eq!(cache.byte_of(&v, usize::MAX), None);
            assert_eq!(cache.length(&v), n as i64);
        }
    }

    #[test]
    fn only_repeated_reads_retain_a_text_and_eviction_releases_it() {
        let mut cache = Positions::default();
        let a = Value::text(&"aé".repeat(256));
        let b = Value::text(&"界".repeat(256));
        let c = Value::text(&"éa".repeat(256));
        let count = |v: &Value| match v {
            Value::Text(t) => t.count(),
            _ => unreachable!(),
        };
        for v in [&a, &b] {
            cache.length(v);
            assert_eq!(count(v), 1);
        }
        for i in 0..=256 {
            assert_eq!(cache.length(&a), 512);
            assert_eq!(cache.byte_of(&b, i), Some(3 * i));
        }
        assert_eq!((count(&a), count(&b)), (2, 2));
        for _ in 0..3 {
            assert_eq!(cache.byte_of(&c, 1), Some(2));
        }
        assert_eq!((count(&a), count(&b), count(&c)), (1, 2, 2));
        let plain = Value::text(&"a".repeat(512));
        for _ in 0..4 {
            assert_eq!(cache.length(&plain), 512);
        }
        assert_eq!(count(&plain), 1);
        drop(cache);
        assert_eq!((count(&b), count(&c)), (1, 1));
    }
}

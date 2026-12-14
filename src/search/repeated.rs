//! Index one large, immutable text after repeated scans in a native run.
//! A short search, a single scan, and searches on different allocations
//! pay no index allocation. The run owns the index and drops it on exit.

use crate::value::{Text, Value};

const STRIDE: usize = 4;
const WIDTH: usize = 6;
const BUCKETS: usize = 1 << 16;
const MIN_TEXT: usize = 256 * 1024;
const MAX_TEXT: usize = 16 * 1024 * 1024;
const SCANS: usize = 24;

#[derive(Default)]
pub(crate) struct Repeated {
    // Reuse of a freed address can only affect when we start indexing.
    // The index itself keeps its text alive and checks its identity.
    address: usize,
    scanned: usize,
    index: Option<Index>,
}

impl Repeated {
    pub(crate) fn find(&mut self, value: &Value, part: &str, start: usize) -> Option<usize> {
        let Value::Text(text) = value else {
            unreachable!("expected a text")
        };
        let s = text.as_str();
        let tail = &s[start..];
        if !(MIN_TEXT..=MAX_TEXT).contains(&s.len())
            || !(WIDTH + STRIDE - 1..=256).contains(&part.len())
        {
            return super::find(tail, part);
        }
        let address = text.as_ptr() as usize;
        if self.address != address {
            self.address = address;
            self.scanned = 0;
            self.index = None;
        }
        if let Some(index) = &self.index {
            if let Some(found) = index.lookup(part.as_bytes(), start) {
                return found.map(|at| at - start);
            }
            return super::find(tail, part);
        }
        let found = super::find(tail, part);
        self.scanned += found.unwrap_or(tail.len());
        if self.scanned >= SCANS * s.len() {
            self.index = Index::build(text);
            self.scanned = 0;
        }
        found
    }

    pub(crate) fn contains(&mut self, value: &Value, part: &str) -> bool {
        if value.as_text().len() < MIN_TEXT {
            return super::contains(value.as_text(), part);
        }
        self.find(value, part, 0).is_some()
    }
}

#[derive(Clone, Copy, Default)]
struct Bucket {
    head: u32,
    count: u32,
}

struct Index {
    text: Text,
    buckets: Vec<Bucket>,
    // One link per four bytes. A link of zero ends the chain. Other
    // links are one-based sample numbers in increasing position order.
    next: Vec<u32>,
}

// Only equality needs to imply equal buckets. Always check the full
// needle, and bound the number of probes even if every hash collides.
fn bucket(bytes: &[u8]) -> usize {
    let lo = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as u64;
    let hi = u16::from_le_bytes(bytes[4..WIDTH].try_into().unwrap()) as u64;
    ((lo | (hi << 32)).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 48) as usize
}

impl Index {
    fn build(text: &Text) -> Option<Index> {
        let h = text.as_str().as_bytes();
        let samples = (h.len() - WIDTH) / STRIDE + 1;
        let mut buckets = Vec::new();
        buckets.try_reserve_exact(BUCKETS).ok()?;
        buckets.resize(BUCKETS, Bucket::default());
        let mut next = Vec::new();
        next.try_reserve_exact(samples).ok()?;
        next.resize(samples, 0);
        for (i, link) in next.iter_mut().enumerate().rev() {
            let slot = &mut buckets[bucket(&h[i * STRIDE..])];
            *link = slot.head;
            slot.head = (i + 1) as u32;
            slot.count += 1;
        }
        Some(Index {
            text: text.clone(),
            buckets,
            next,
        })
    }

    /// Outer None requests the linear scan. The inner result is the
    /// absolute position of the first match, if any.
    fn lookup(&self, needle: &[u8], start: usize) -> Option<Option<usize>> {
        let h = self.text.as_str().as_bytes();
        let mut best = None;
        // Count full comparisons even for hash collisions. A late start
        // can cost less to scan directly than to walk a long chain.
        let mut remaining = ((h.len() - start) / (needle.len() * 4)).min(4096);
        // Every match has one offset r in 0..STRIDE at which a sample
        // starts. For that alignment any complete sample in the needle
        // is sufficient. Choose the one with the shortest chain.
        for r in 0..STRIDE {
            let (offset, slot) = (r..=needle.len() - WIDTH)
                .step_by(STRIDE)
                .map(|i| (i, self.buckets[bucket(&needle[i..])]))
                .min_by_key(|(_, b)| b.count)
                .unwrap();
            let mut link = slot.head;
            while link != 0 {
                remaining = remaining.checked_sub(1)?;
                let sample = (link - 1) as usize;
                link = self.next[sample];
                let Some(at) = (sample * STRIDE).checked_sub(offset) else {
                    continue;
                };
                if at < start {
                    continue;
                }
                if best.is_some_and(|b| at >= b) || at + needle.len() > h.len() {
                    break;
                }
                if &h[at..at + needle.len()] == needle {
                    if at == start {
                        return Some(Some(at));
                    }
                    best = Some(at);
                    break;
                }
            }
        }
        Some(best)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_alignment_finds_the_first_match_after_the_start() {
        let mut state = 71_u32;
        let bytes: String = (0..4096)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                char::from(b'a' + ((state >> 24) % 16) as u8)
            })
            .collect();
        let hay = format!("{bytes}xyz{bytes}");
        let index = Index::build(&Text::new(&hay, true)).unwrap();
        for n in [9, 10, 11, 12, 21, 64, 256] {
            for i in 0..8 {
                for at in [i, bytes.len() - n - i] {
                    let part = &hay[at..at + n];
                    for start in [0, at, at + 1, hay.len() - n, hay.len()] {
                        let expected = hay[start..].find(part).map(|j| j + start);
                        let indexed = index.lookup(part.as_bytes(), start);
                        if start < 16 {
                            assert_eq!(indexed, Some(expected));
                        } else if let Some(found) = indexed {
                            assert_eq!(found, expected);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn collisions_require_a_full_match_and_excess_work_requests_a_scan() {
        let text = format!("{}z", "a".repeat(4096));
        let index = Index::build(&Text::new(&text, true)).unwrap();
        assert_eq!(index.lookup(b"aaaaaaaaa", 0), Some(Some(0)));
        // Starting past the beginning requires traversing a long chain.
        assert_eq!(index.lookup(b"aaaaaaaaa", 4000), None);
        assert_eq!(index.lookup(b"aaaazaaaa", 0), Some(None));
    }

    #[test]
    #[cfg(not(miri))]
    fn repeated_scans_share_only_the_indexed_allocation() {
        let mut search = Repeated::default();
        let a = Value::text(&format!("{}{}", "a".repeat(MIN_TEXT), "a🥝b東京"));
        let b = Value::text(&"a".repeat(a.as_text().len()));
        for _ in 0..100 {
            assert_eq!(search.find(&a, "aaaaaaaaa", 0), Some(0));
        }
        assert!(search.index.is_none());
        for _ in 0..SCANS {
            assert!(!search.contains(&a, "arbitrary miss"));
        }
        assert!(search.index.is_some());
        let shared = a.clone();
        assert!(search.contains(&shared, "a🥝b東京"));
        assert_eq!(search.find(&a, "a🥝b東京", 7), Some(MIN_TEXT - 7));
        assert_eq!(search.find(&a, "aaaaaaaaa", MIN_TEXT - 4), None);
        assert!(!search.contains(&b, "a🥝b東京"));
        assert!(search.index.is_none());
        assert_eq!(a.count(), Some(2));
    }
}

//! Substring search for the text built-ins (`text_contains`, `text_find`, `text_split`,
//! `text_replace`).
//!
//! Each function gives the result of the standard library function it is named after,
//! for every text and pattern: `find` is `str::find`, `matches` gives the positions of
//! `str::match_indices`, `split` is `str::split`, and `replace` is `str::replace`.
//!
//! On arm64 the search takes the two bytes of the pattern that `RANK` ranks rarest,
//! compares them with 16 positions of the text at once with NEON instructions, and
//! compares the whole pattern only at the positions where both are equal. A text of
//! fewer than 16 positions left is compared one position at a time. On other
//! architectures the search is `str::find`.
//!
//! The search compares bytes, and still finds what `str::find` finds: a match can only
//! start at a character boundary of the text. The pattern is valid UTF-8, so its first
//! byte starts a character and is not a continuation byte (`10xxxxxx`), and every byte
//! of the text that is not at a character boundary is a continuation byte.
//!
//! The worst case: a text and pattern can make most positions pass the two-byte test
//! and fail the full comparison, as `abab…` and `abab…abb` do. Each full comparison is
//! charged the pattern's length `m`. When the charge passes `CHARGE_PER_BYTE` times the
//! number of positions scanned plus `CHARGE_AT_START` times `m`, the search finishes
//! the rest of the text with `str::find`, the standard library's Two-Way search, whose
//! work is linear in the length of the text. Before that change the charge is at most
//! 8 p + 5 m for p positions scanned, which is at most 13 times the text's length,
//! because p and m are each at most that length.

/// The rank of each byte value, from 0 for the rarest. It was made by counting each
/// byte value in the 279 files tracked in this repository at commit `3537d85`
/// (3,229,104 bytes of Rust, Rift, Markdown, and other source): `RANK[b]` is the number
/// of byte values that occur fewer times than `b`. The 131 values that do not occur,
/// most of them control bytes and bytes of non-ASCII characters, have rank 0. Space
/// ranks 255, `e` 254, and digits and capital letters rank below small letters.
const RANK: [u8; 256] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 165, 246, 0, 0, 0, 0, 0, //
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, //
    255, 206, 231, 187, 164, 166, 216, 182, 244, 243, 183, 191, 240, 207, 234, 226, //
    220, 214, 202, 197, 212, 186, 208, 177, 184, 176, 237, 227, 203, 228, 217, 174, //
    157, 196, 181, 190, 179, 199, 188, 168, 171, 204, 170, 173, 194, 175, 195, 200, //
    189, 159, 193, 205, 211, 178, 198, 172, 169, 167, 161, 209, 213, 210, 160, 233, //
    222, 250, 223, 239, 241, 254, 238, 224, 232, 247, 180, 215, 245, 235, 251, 248, //
    236, 192, 249, 252, 253, 242, 218, 225, 221, 219, 185, 230, 201, 229, 0, 0, //
    158, 134, 0, 0, 0, 0, 0, 0, 0, 131, 0, 0, 0, 0, 0, 0, //
    141, 0, 0, 141, 0, 0, 0, 149, 154, 0, 0, 0, 141, 0, 138, 156, //
    131, 0, 0, 0, 0, 149, 147, 0, 0, 162, 138, 0, 134, 0, 0, 0, //
    0, 151, 131, 0, 0, 0, 141, 0, 0, 0, 0, 0, 141, 0, 0, 0, //
    0, 0, 0, 163, 134, 0, 0, 0, 0, 0, 0, 0, 134, 0, 147, 0, //
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, //
    0, 0, 152, 0, 0, 0, 152, 0, 138, 0, 0, 0, 0, 0, 0, 141, //
    154, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, //
];

/// The bytes charged per position scanned before the search changes to `str::find`.
const CHARGE_PER_BYTE: u64 = 8;

/// The patterns' worth of bytes charged before the search changes to `str::find`, so
/// that a few early comparisons of a long pattern do not end the scan.
const CHARGE_AT_START: u64 = 4;

/// The byte offset of the first match of `needle` in `haystack`, as `str::find`.
pub fn find(haystack: &str, needle: &str) -> Option<usize> {
    Finder::new(needle).find_from(haystack, 0, &mut Work::default())
}

/// The work of one search, for tests of its bound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work {
    /// The bytes charged for full comparisons of the pattern.
    pub charged: u64,
    /// Whether the search finished with `str::find`.
    pub changed: bool,
}

/// `find`, and its work.
pub fn find_work(haystack: &str, needle: &str) -> (Option<usize>, Work) {
    let mut work = Work::default();
    let at = Finder::new(needle).find_from(haystack, 0, &mut work);
    (at, work)
}

/// The byte offsets of the matches that `str::match_indices` gives: the first match,
/// then the first that starts at or after its end, and so on. An empty pattern matches
/// at every character boundary, the end included.
pub fn matches<'h>(haystack: &'h str, needle: &'h str) -> impl Iterator<Item = usize> + 'h {
    let finder = Finder::new(needle);
    // Where the next search starts, always a character boundary; `None` after the last.
    let mut from = Some(0);
    std::iter::from_fn(move || {
        let found = finder.find_from(haystack, from?, &mut Work::default());
        from = match found {
            None => None,
            Some(at) if !needle.is_empty() => Some(at + needle.len()),
            Some(at) => haystack[at..].chars().next().map(|c| at + c.len_utf8()),
        };
        found
    })
}

/// The parts of `haystack` between the matches of `separator`, as `str::split`.
pub fn split<'h>(haystack: &'h str, separator: &'h str) -> impl Iterator<Item = &'h str> {
    let mut found = matches(haystack, separator);
    // Where the next part starts; `None` after the last part.
    let mut from = Some(0);
    std::iter::from_fn(move || {
        let start = from?;
        match found.next() {
            Some(at) => {
                from = Some(at + separator.len());
                Some(&haystack[start..at])
            }
            None => {
                from = None;
                Some(&haystack[start..])
            }
        }
    })
}

/// `haystack` with each match of `from` replaced by `to`, as `str::replace`.
pub fn replace(haystack: &str, from: &str, to: &str) -> String {
    let mut out = String::new();
    let mut last = 0;
    for at in matches(haystack, from) {
        out.push_str(&haystack[last..at]);
        out.push_str(to);
        last = at + from.len();
    }
    out.push_str(&haystack[last..]);
    out
}

/// A pattern and the positions in it of the two bytes the scan compares first.
struct Finder<'n> {
    needle: &'n str,
    /// The position of the rarest byte, the first if several are as rare.
    first: usize,
    /// The position of the rarest byte at another position, preferring a byte that is
    /// not equal to the first one. Equal to `first` only for a pattern of one byte.
    second: usize,
}

impl<'n> Finder<'n> {
    fn new(needle: &'n str) -> Finder<'n> {
        let bytes = needle.as_bytes();
        let rank = |i: usize| RANK[bytes[i] as usize];
        let mut first = 0;
        for i in 1..bytes.len() {
            if rank(i) < rank(first) {
                first = i;
            }
        }
        let mut second = first;
        let key = |i: usize| (bytes[i] == bytes[first], rank(i));
        for i in (0..bytes.len()).filter(|&i| i != first) {
            if second == first || key(i) < key(second) {
                second = i;
            }
        }
        Finder {
            needle,
            first,
            second,
        }
    }

    /// The first match at or after `start`, a character boundary of `haystack`. Adds
    /// its work to `work`.
    fn find_from(&self, haystack: &str, start: usize, work: &mut Work) -> Option<usize> {
        if self.needle.is_empty() {
            return Some(start);
        }
        if haystack.len() - start < self.needle.len() {
            return None;
        }
        #[cfg(target_arch = "aarch64")]
        {
            self.scan(haystack, start, work)
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let _ = work;
            haystack[start..].find(self.needle).map(|at| start + at)
        }
    }

    /// `find_from` for a pattern of one byte or more that fits in the text after
    /// `start`.
    #[cfg(target_arch = "aarch64")]
    fn scan(&self, haystack: &str, start: usize, work: &mut Work) -> Option<usize> {
        let h = haystack.as_bytes();
        let n = self.needle.as_bytes();
        let (first, second) = (self.first, self.second);
        let (x, y) = (n[first], n[second]);
        // The last position where the pattern fits. A block is the 16 positions from
        // `i`, all at or before `last`; for those it reads `h[i + k..i + k + 16]` with `k`
        // below `n.len()`, which ends at or before `last + n.len()`, the text's length.
        let last = h.len() - n.len();
        let mut i = start;
        while i + 16 <= last + 1 {
            let a = block(h, i + first);
            let b = block(h, i + second);
            // One bit per position: bit 3 of each lane's four.
            let mut lanes = equal_lanes(a, b, x, y) & 0x8888_8888_8888_8888;
            while lanes != 0 {
                let at = i + (lanes.trailing_zeros() / 4) as usize;
                if let Some(found) = self.check(haystack, start, at, work) {
                    return found;
                }
                lanes &= lanes - 1;
            }
            i += 16;
        }
        while i <= last {
            if h[i + first] == x
                && h[i + second] == y
                && let Some(found) = self.check(haystack, start, i, work)
            {
                return found;
            }
            i += 1;
        }
        None
    }

    /// Compares the whole pattern at `at`, a position where both bytes are equal, after
    /// every earlier position from `start` failed. `Some` is the result of the search:
    /// `at` when the pattern is there, or the result of `str::find` from `at` when the
    /// charge passes the limit. `None` when the pattern is not at `at`.
    #[cfg(target_arch = "aarch64")]
    #[inline]
    fn check(
        &self,
        haystack: &str,
        start: usize,
        at: usize,
        work: &mut Work,
    ) -> Option<Option<usize>> {
        let n = self.needle.as_bytes();
        let m = n.len() as u64;
        work.charged += m;
        if work.charged > CHARGE_PER_BYTE * (at - start + 1) as u64 + CHARGE_AT_START * m {
            work.changed = true;
            // A match starts at a character boundary, so none is skipped.
            let from = (at..=haystack.len())
                .find(|&b| haystack.is_char_boundary(b))
                .unwrap_or(haystack.len());
            return Some(haystack[from..].find(self.needle).map(|p| from + p));
        }
        (&haystack.as_bytes()[at..at + n.len()] == n).then_some(Some(at))
    }
}

/// The 16 bytes of `h` from `at`. Panics when they are not all in `h`, which the
/// callers rule out.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn block(h: &[u8], at: usize) -> &[u8; 16] {
    h[at..at + 16].try_into().unwrap()
}

/// A mask with the four bits of lane `k` (bits `4 k` to `4 k + 3`) set when
/// `a[k] == x` and `b[k] == y`, and clear otherwise, for `k` from 0 to 15.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn equal_lanes(a: &[u8; 16], b: &[u8; 16], x: u8, y: u8) -> u64 {
    use std::arch::aarch64::{
        vandq_u8, vceqq_u8, vdupq_n_u8, vget_lane_u64, vld1q_u8, vreinterpret_u64_u8,
        vreinterpretq_u16_u8, vshrn_n_u16,
    };
    // SAFETY: `vld1q_u8` reads the 16 bytes at its pointer. Each pointer here is the
    // start of a `[u8; 16]` borrowed for the call, so both reads are inside those arrays,
    // which `block` takes from inside the text with a checked slice. The other
    // intrinsics read and write registers only. NEON is part of the arm64 baseline: every
    // `aarch64` target enables the `neon` feature, so the instructions exist on every
    // machine this code runs on and need no check at run time.
    unsafe {
        let ea = vceqq_u8(vld1q_u8(a.as_ptr()), vdupq_n_u8(x));
        let eb = vceqq_u8(vld1q_u8(b.as_ptr()), vdupq_n_u8(y));
        // Each lane is 0xFF or 0. Shifting each 16-bit pair right by 4 and keeping the
        // low byte gives 4 bits per lane in a 64-bit value.
        let pairs = vreinterpretq_u16_u8(vandq_u8(ea, eb));
        vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(pairs)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed-seed xorshift generator, so a failure repeats.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    /// `s` in an allocation of exactly its length, so that a read past its end is a
    /// read outside the allocation, which Miri reports.
    fn exact(s: &str) -> Box<str> {
        s.into()
    }

    /// Asserts that `find` gives what `str::find` gives.
    fn finds_as_std(h: &str, n: &str) {
        assert_eq!(find(h, n), h.find(n), "find {n:?} in {h:?}");
    }

    /// Asserts that every function here gives what the standard library gives. Under
    /// Miri only `find`: the rest is safe code over the same scan, and Miri is slow.
    fn agrees_with_std(h: &str, n: &str) {
        finds_as_std(h, n);
        if cfg!(miri) {
            return;
        }
        assert_eq!(find(h, n).is_some(), h.contains(n));
        assert_eq!(
            matches(h, n).collect::<Vec<_>>(),
            h.match_indices(n).map(|(at, _)| at).collect::<Vec<_>>(),
            "matches of {n:?} in {h:?}"
        );
        assert_eq!(
            split(h, n).collect::<Vec<_>>(),
            h.split(n).collect::<Vec<_>>(),
            "split {h:?} at {n:?}"
        );
        assert_eq!(replace(h, n, "<>"), h.replace(n, "<>"));
    }

    /// A text of `len` bytes over `a` and `b`, with runs, so that patterns taken from it
    /// match at several places and nearly match at many.
    fn ab_text(len: usize, seed: u64) -> String {
        let mut rng = Rng(seed);
        (0..len)
            .map(|_| if rng.below(3) == 0 { 'b' } else { 'a' })
            .collect()
    }

    #[test]
    fn every_pattern_length_at_every_alignment_and_tail_length() {
        let text = ab_text(16 + 40 + 24, 7);
        let lengths: Vec<usize> = if cfg!(miri) {
            vec![1, 2, 17, 40]
        } else {
            (0..=40).collect()
        };
        let offsets: Vec<usize> = if cfg!(miri) {
            vec![0, 1, 15, 16]
        } else {
            (0..=16).collect()
        };
        for &m in &lengths {
            let found = &text[20..20 + m];
            // The same pattern with its last byte changed to one the text does not have.
            let missing = format!("{}z", &found[..m.saturating_sub(1)]);
            for end in 0..=text.len() {
                let owned = exact(&text[..end]);
                for &off in offsets.iter().filter(|&&off| off <= end) {
                    let h = &owned[off..];
                    agrees_with_std(h, found);
                    agrees_with_std(h, &missing);
                }
            }
        }
    }

    #[test]
    fn a_match_at_every_position_of_a_100_byte_text() {
        let needles = [
            "q",
            "qz",
            "q;9",
            "line 5983;",
            "0123456789abcdefg",
            "the last pattern here is forty bytes lon",
        ];
        for needle in needles {
            let fillers: &[&str] = if cfg!(miri) {
                &["ab"]
            } else {
                &["x", "ab", "q;"]
            };
            for &filler in fillers {
                for p in 0..=100 - needle.len() {
                    let mut text = filler.repeat(p).chars().take(p).collect::<String>();
                    text.push_str(needle);
                    while text.len() < 100 {
                        text.push_str(filler);
                    }
                    text.truncate(100);
                    let owned = exact(&text);
                    finds_as_std(&owned, needle);
                    if !filler.contains(needle) && !needle.contains(filler) {
                        assert_eq!(find(&owned, needle), Some(p), "{needle:?} in {text:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn no_match() {
        for len in 0..if cfg!(miri) { 40 } else { 200 } {
            let owned = exact(&"x".repeat(len));
            for needle in ["y", "yx", "xy", "xxxxxxxxxxxxxxxxxy", "yxxxxxxxxxxxxxxxxx"] {
                assert_eq!(find(&owned, needle), None);
                agrees_with_std(&owned, needle);
            }
        }
    }

    #[test]
    fn random_texts_over_alphabets_of_1_2_4_and_256_symbols() {
        let cases = if cfg!(miri) { 50 } else { 25_000 };
        let latin: Vec<char> = (0..=255u8).map(char::from).collect();
        let alphabets: [&[char]; 4] = [&['a'], &['a', 'b'], &['a', 'b', 'c', 'd'], &latin];
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for alphabet in alphabets {
            for _ in 0..cases {
                let len = rng.below(300);
                let text: Vec<char> = (0..len)
                    .map(|_| alphabet[rng.below(alphabet.len())])
                    .collect();
                let m = rng.below(13);
                let needle: String = if rng.below(2) == 0 && m <= len {
                    let at = rng.below(len - m + 1);
                    text[at..at + m].iter().collect()
                } else {
                    (0..m)
                        .map(|_| alphabet[rng.below(alphabet.len())])
                        .collect()
                };
                let text: String = text.into_iter().collect();
                let owned = exact(&text);
                agrees_with_std(&owned, &needle);
            }
        }
    }

    #[test]
    fn non_ascii_texts_and_patterns() {
        let texts = [
            "日本語のテキストを検索する日本語",
            "añb añb añb añb añb añb añb añb",
            "é©éé©©é©é©é©é©é©é©é©é©é©é©é©",
            "😀x😀😁😀x😀😁😀x😀😁😀x😀😁😀x😀😁",
            "ascii first, then ünïcödé, then ascii again at the end",
        ];
        // `©` and `é` share their second byte (A9); `😀` and `😁` share three bytes.
        let needles = [
            "日本語",
            "語",
            "本語の",
            "ñb",
            "b a",
            "é©",
            "©é",
            "©",
            "😁",
            "😀x",
            "x😀😁",
            "ünïcödé",
            "end",
            "ñ",
            "日本語のテキストを検索する日本語",
        ];
        for text in texts {
            let owned = exact(text);
            for needle in needles {
                agrees_with_std(&owned, needle);
            }
            for (at, _) in text.char_indices() {
                agrees_with_std(&owned[at..], "©");
                agrees_with_std(&owned, &text[at..]);
                agrees_with_std(&owned, &text[..at]);
            }
        }
    }

    #[test]
    fn periodic_texts_charge_at_most_13_bytes_per_byte_of_text() {
        let n = if cfg!(miri) { 64 } else { 4096 };
        let late = "ab".repeat(32) + "b";
        // (text, pattern, whether the search changes to `str::find`)
        let cases = [
            ("ab".repeat(n), "ab".repeat(n / 4) + "b", true),
            ("ab".repeat(n), late.clone(), true),
            ("ab".repeat(n) + &late + "ab", late.clone(), true),
            ("aab".repeat(n), "aab".repeat(n / 4) + "ab", true),
            ("a".repeat(n), "a".repeat(n / 4) + "b", false),
            ("a".repeat(n), "a".repeat(n / 4), false),
            // `2`, the rarest byte, is not in the text, so no position passes.
            (
                "line 1;".repeat(n),
                "line 1;".repeat(n / 8) + "line 2;",
                false,
            ),
            (
                "line 1;".repeat(n),
                "line 1;".repeat(n / 8) + "lin 1;",
                true,
            ),
            ("x".repeat(n) + "abc", "abc".to_string(), false),
        ];
        for (text, needle, changes) in cases {
            let owned = exact(&text);
            let (at, work) = find_work(&owned, &needle);
            assert_eq!(at, text.find(&needle[..]), "{needle:?}");
            assert_eq!(work.changed, changes, "{needle:?}: {work:?}");
            assert!(
                work.charged <= 13 * text.len() as u64,
                "{} bytes charged for a text of {}",
                work.charged,
                text.len()
            );
        }
    }

    #[test]
    fn periodic_non_ascii_texts_give_the_results_of_str_find() {
        // Units of characters whose UTF-8 forms share bytes, repeated, so that most
        // positions pass the two-byte test, some of them inside a character, and the
        // search changes to `str::find` at a position that may not be a boundary.
        let chars = ['a', 'é', '©', '日', '本', '😀', '😁', 'ñ'];
        let mut rng = Rng(0x0123_4567_89ab_cdef);
        let cases = if cfg!(miri) { 20 } else { 3_000 };
        let mut changed = 0;
        for _ in 0..cases {
            let unit: String = (0..1 + rng.below(4))
                .map(|_| chars[rng.below(chars.len())])
                .collect();
            let other = chars[rng.below(chars.len())];
            let needle = unit.repeat(1 + rng.below(12)) + &other.to_string();
            let mut text = unit.repeat(rng.below(if cfg!(miri) { 40 } else { 400 }));
            if rng.below(2) == 0 {
                text.push_str(&needle);
                text.push_str(&unit);
            }
            let owned = exact(&text);
            let (at, work) = find_work(&owned, &needle);
            assert_eq!(at, text.find(&needle[..]), "{needle:?} in {text:?}");
            assert!(work.charged <= 13 * text.len() as u64);
            changed += work.changed as usize;
            agrees_with_std(&owned, &needle);
        }
        if !cfg!(miri) {
            assert!(
                changed > cases / 10,
                "{changed} of {cases} changed to str::find"
            );
        }
    }

    #[test]
    fn the_two_bytes_are_at_different_positions() {
        for needle in ["ab", "aa", "line 5983;", "日本", "zzzzzz", "e"] {
            let f = Finder::new(needle);
            assert_eq!(f.first == f.second, needle.len() == 1, "{needle:?}");
        }
        // The rarest bytes of the benchmark's patterns are digits.
        let f = Finder::new("line 5983;");
        assert!(f.first >= 5 && f.second >= 5 && f.first < 9 && f.second < 9);
    }
}

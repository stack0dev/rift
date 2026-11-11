//! Substring search for the text built-ins (`text_contains`, `text_find`, `text_split`,
//! `text_replace`).
//!
//! Each function gives the result of the standard library function it is named after,
//! for every text and pattern: `find` is `str::find`, `matches` gives the positions of
//! `str::match_indices`, `split` is `str::split`, and `replace` is `str::replace`.

/// The byte offset of the first match of `needle` in `haystack`, as `str::find`.
pub fn find(haystack: &str, needle: &str) -> Option<usize> {
    haystack.find(needle)
}

/// `find`, and the bytes charged for full comparisons of the pattern. For tests of the
/// bound on the work of a search.
pub fn find_work(haystack: &str, needle: &str) -> (Option<usize>, u64) {
    (haystack.find(needle), 0)
}

/// The byte offsets of the matches that `str::match_indices` gives.
pub fn matches<'h>(haystack: &'h str, needle: &'h str) -> impl Iterator<Item = usize> + 'h {
    haystack.match_indices(needle).map(|(at, _)| at)
}

/// The parts of `haystack` between the matches of `separator`, as `str::split`.
pub fn split<'h>(haystack: &'h str, separator: &'h str) -> impl Iterator<Item = &'h str> {
    haystack.split(separator)
}

/// `haystack` with each match of `from` replaced by `to`, as `str::replace`.
pub fn replace(haystack: &str, from: &str, to: &str) -> String {
    haystack.replace(from, to)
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

    /// Asserts that every function here gives what the standard library gives.
    fn agrees_with_std(h: &str, n: &str) {
        finds_as_std(h, n);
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
    #[ignore = "the search is written in the next commit"]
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
                    if cfg!(miri) {
                        finds_as_std(h, found);
                        finds_as_std(h, &missing);
                    } else {
                        agrees_with_std(h, found);
                        agrees_with_std(h, &missing);
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "the search is written in the next commit"]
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
            for filler in ["x", "ab", "q;"] {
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
    #[ignore = "the search is written in the next commit"]
    fn no_match() {
        for len in 0..200 {
            let owned = exact(&"x".repeat(len));
            for needle in ["y", "yx", "xy", "xxxxxxxxxxxxxxxxxy", "yxxxxxxxxxxxxxxxxx"] {
                assert_eq!(find(&owned, needle), None);
                agrees_with_std(&owned, needle);
            }
        }
    }

    #[test]
    #[ignore = "the search is written in the next commit"]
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
                if cfg!(miri) {
                    finds_as_std(&owned, &needle);
                } else {
                    agrees_with_std(&owned, &needle);
                }
            }
        }
    }

    #[test]
    #[ignore = "the search is written in the next commit"]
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
    #[ignore = "the search is written in the next commit"]
    fn periodic_texts_charge_at_most_13_bytes_per_byte_of_text() {
        let n = if cfg!(miri) { 64 } else { 4096 };
        let cases = [
            ("ab".repeat(n), "ab".repeat(n / 4) + "b"),
            ("ab".repeat(n), "ab".repeat(32) + "b"),
            ("aab".repeat(n), "aab".repeat(n / 4) + "ab"),
            ("a".repeat(n), "a".repeat(n / 4) + "b"),
            ("a".repeat(n), "a".repeat(n / 4)),
            ("line 1;".repeat(n), "line 1;".repeat(n / 8) + "line 2;"),
        ];
        for (text, needle) in cases {
            let owned = exact(&text);
            let (at, charge) = find_work(&owned, &needle);
            assert_eq!(at, text.find(&needle[..]));
            assert!(
                charge <= 13 * text.len() as u64,
                "{charge} bytes charged for a text of {}",
                text.len()
            );
        }
    }
}

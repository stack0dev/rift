//! Substring search for the text built-ins (`text_contains`, `text_find`, `text_split`,
//! `text_replace`), and for `Bytes` (`find_bytes`).
//!
//! Each function gives the result of the standard library function it is named after,
//! for every text and pattern: `find` is `str::find`, `contains` is `str::contains`,
//! `matches` gives the positions of `str::match_indices`, `split` is `str::split`, and
//! `replace` is `str::replace`.
//!
//! On arm64 the search takes the two bytes of the pattern that `RANK` ranks rarest,
//! compares them with 16 positions of the text at once with NEON instructions, and
//! compares the whole pattern only at the positions where both are equal. It takes 64
//! positions per step, then 16, and ends with the 16 positions that end at the last
//! one, some of them compared again. A text of fewer than 16 positions is compared one
//! position at a time. On other architectures the search is `str::find`.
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

#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) mod repeated;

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
#[allow(dead_code)]
const CHARGE_PER_BYTE: u64 = 8;

/// The patterns' worth of bytes charged before the search changes to `str::find`, so
/// that a few early comparisons of a long pattern do not end the scan.
#[allow(dead_code)]
const CHARGE_AT_START: u64 = 4;

/// Texts shorter than this many bytes are searched by `contains` with
/// `str::contains`. See `contains`.
const CONTAINS_CUTOFF: usize = 4096;

/// Whether `needle` is in `haystack`, as `str::contains`.
///
/// On arm64, `str::contains` has a NEON scan of its own for a pattern of up to 32
/// bytes, which compares the pattern's first byte and one of its last bytes. Measured
/// on an M3 against `find`, it was up to 1.8 times faster on texts under 4096 bytes for
/// patterns of 1, 2, 8, and 16 bytes, where the fixed cost of a search counts more than
/// the scan, and slower on longer texts and where those two bytes are common. So the
/// short case keeps `str::contains`; the results are the same either way.
pub fn contains(haystack: &str, needle: &str) -> bool {
    if haystack.len() < CONTAINS_CUTOFF && needle.len() <= 32 {
        return haystack.contains(needle);
    }
    find(haystack, needle).is_some()
}

/// The byte offset of the first match of `needle` in `haystack`, as `str::find`.
pub fn find(haystack: &str, needle: &str) -> Option<usize> {
    // Answered before the pattern's two bytes are chosen, which costs more.
    if let Some(found) = without_scan(haystack, needle, 0) {
        return found;
    }
    Finder::new(needle).find_from(haystack, 0, &mut Work::default())
}

/// Read eight bytes at once. A matching byte becomes zero after XOR.
/// Subtraction sets its high bit. A borrow can also mark later bytes,
/// but cannot change the first hit in little-endian order.
#[inline]
pub(crate) fn find_byte(hay: &[u8], byte: u8) -> Option<usize> {
    const ONES: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    let pattern = ONES * u64::from(byte);
    let (words, tail) = hay.as_chunks::<8>();
    for (i, &word) in words.iter().enumerate() {
        let diff = u64::from_le_bytes(word) ^ pattern;
        let hits = diff.wrapping_sub(ONES) & !diff & HIGH;
        if hits != 0 {
            return Some(i * 8 + hits.trailing_zeros() as usize / 8);
        }
    }
    tail.iter()
        .position(|&c| c == byte)
        .map(|i| words.len() * 8 + i)
}

/// Find the first match at or after `start`. An empty pattern matches
/// at `start`, which must be at most the length.
pub fn find_bytes(haystack: &[u8], needle: &[u8], start: usize) -> Option<usize> {
    let rest = &haystack[start..];
    find_bytes_work(rest, needle).0.map(|at| start + at)
}

/// Count the logical byte comparisons, including the initial scan.
/// A probe of eight bytes counts up to its first match.
pub fn find_bytes_work(haystack: &[u8], needle: &[u8]) -> (Option<usize>, Work) {
    let mut work = Work::default();
    let at = find_bytes_counting(haystack, needle, &mut Vec::new(), &mut work);
    (at, work)
}

/// Find disjoint matches. Keep one prefix table for the whole split.
pub(crate) fn byte_matches<'a>(
    hay: &'a [u8],
    needle: &'a [u8],
) -> impl Iterator<Item = usize> + 'a {
    assert!(!needle.is_empty());
    let mut back = Vec::new();
    let mut start = 0;
    std::iter::from_fn(move || {
        let i = find_bytes_counting(&hay[start..], needle, &mut back, &mut Work::default())?;
        let at = start + i;
        start = at + needle.len();
        Some(at)
    })
}

fn find_bytes_counting(
    hay: &[u8],
    needle: &[u8],
    back: &mut Vec<usize>,
    work: &mut Work,
) -> Option<usize> {
    let m = needle.len();
    if m == 0 {
        return Some(0);
    }
    // Find the first possible end. The offset in this suffix is
    // exactly the start of the candidate in the full input.
    let ends = hay.get(m - 1..)?;
    let Some(at) = find_byte(ends, needle[m - 1]) else {
        work.charged += ends.len() as u64;
        return None;
    };
    work.charged += (at + 1) as u64;
    if m == 1 {
        return Some(at);
    }
    // Check the candidate once. If it fails, continue at its longest
    // matching suffix. Each retreat consumes a previous advance.
    let mut q = 0;
    while q < m - 1 && hay[at + q] == needle[q] {
        q += 1;
    }
    work.charged += q as u64;
    if q == m - 1 {
        return Some(at);
    }
    if back.is_empty() {
        prefix_table(needle, back);
    }
    work.charged += 1;
    // A mismatch at the first byte rules it out. Otherwise the same
    // byte can continue a shorter prefix, so compare it again.
    let mismatch = at + q;
    let start = if q == 0 {
        mismatch + 1
    } else {
        q = back[q - 1];
        mismatch
    };
    for (i, &c) in hay.iter().enumerate().skip(start) {
        work.charged += 1;
        while q > 0 && c != needle[q] {
            q = back[q - 1];
            work.charged += 1;
        }
        if c == needle[q] {
            q += 1;
        }
        if q == m {
            return Some(i + 1 - m);
        }
    }
    None
}

/// Knuth-Morris-Pratt: back[i] is the length of the longest proper
/// prefix of needle[..=i] that is also a suffix.
fn prefix_table(needle: &[u8], back: &mut Vec<usize>) {
    back.resize(needle.len(), 0);
    let mut k = 0;
    for i in 1..needle.len() {
        while k > 0 && needle[i] != needle[k] {
            k = back[k - 1];
        }
        if needle[i] == needle[k] {
            k += 1;
        }
        back[i] = k;
    }
}

/// The result of `find_from` when it needs no scan: an empty pattern, a pattern as long
/// as the rest of the text or longer, or a pattern of one byte and a text of fewer than
/// 16 positions. `None` otherwise.
#[inline]
fn without_scan(haystack: &str, needle: &str, start: usize) -> Option<Option<usize>> {
    let rest = haystack.len() - start;
    let n = needle.as_bytes();
    if n.is_empty() {
        Some(Some(start))
    } else if rest <= n.len() {
        Some((&haystack[start..] == needle).then_some(start))
    } else if n.len() == 1 && rest < 16 {
        let h = &haystack.as_bytes()[start..];
        Some(h.iter().position(|&b| b == n[0]).map(|at| start + at))
    } else {
        None
    }
}

/// The work of one search, for tests of its bound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work {
    /// The bytes charged for full text comparisons or for byte searches.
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

/// The parts of `haystack` between the bytes `separator`, an ASCII character, as
/// `str::split`.
pub(crate) fn split_at_byte(haystack: &str, separator: u8) -> impl Iterator<Item = &str> {
    debug_assert!(separator.is_ascii());
    // What comes after the last separator found; `None` after the last part.
    let mut rest = Some(haystack);
    std::iter::from_fn(move || {
        let text = rest?;
        let Some(at) = find_byte(text.as_bytes(), separator) else {
            rest = None;
            return Some(text);
        };
        rest = Some(&text[at + 1..]);
        Some(&text[..at])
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
#[allow(dead_code)]
struct Finder<'n> {
    needle: &'n str,
    /// The position of the rarest byte, the first if several are as rare.
    first: usize,
    /// The position of the rarest byte that is not equal to the byte at `first`, the
    /// first if several are as rare. When every byte is the same, the last position.
    /// Equal to `first` only for a pattern of one byte.
    second: usize,
}

impl<'n> Finder<'n> {
    #[inline]
    fn new(needle: &'n str) -> Finder<'n> {
        let bytes = needle.as_bytes();
        let rank = |i: usize| RANK[bytes[i] as usize];
        // One pass: `first` is the rarest so far, and `second` the rarest so far whose
        // byte is not `first`'s, or `None`. A rarer byte is a different byte, so the old
        // `first` becomes `second`.
        let mut first = 0;
        let mut second: Option<usize> = None;
        for i in 1..bytes.len() {
            if rank(i) < rank(first) {
                second = Some(first);
                first = i;
            } else if bytes[i] != bytes[first] && second.is_none_or(|s| rank(i) < rank(s)) {
                second = Some(i);
            }
        }
        Finder {
            needle,
            first,
            second: second.unwrap_or(bytes.len().saturating_sub(1)),
        }
    }

    /// The first match at or after `start`, a character boundary of `haystack`. Adds
    /// its work to `work`.
    #[inline]
    fn find_from(&self, haystack: &str, start: usize, work: &mut Work) -> Option<usize> {
        if let Some(found) = without_scan(haystack, self.needle, start) {
            return found;
        }
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        {
            self.scan(haystack, start, work)
        }
        #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
        {
            let _ = work;
            haystack[start..].find(self.needle).map(|at| start + at)
        }
    }

    /// `find_from` for a pattern of one byte or more that is shorter than the text
    /// after `start`.
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    fn scan(&self, haystack: &str, start: usize, work: &mut Work) -> Option<usize> {
        let h = haystack.as_bytes();
        let n = self.needle.as_bytes();
        let (first, second) = (self.first, self.second);
        let (x, y) = (n[first], n[second]);
        // The last position where the pattern fits. A step covers the `16 B` positions
        // from `i` (`B` is 4 or 1; `i` is `j` for the last step), all at or before
        // `last`, and reads `h[i + k..i + k + 16 B]` for `k` below `n.len()`, which ends
        // at or before `last + n.len()`, the text's length. `blocks` slices with a
        // check, so a mistake here panics and reads nothing.
        let last = h.len() - n.len();
        let mut i = start;
        while i + 64 <= last + 1 {
            if equal_lanes::<4>(blocks(h, i + first), blocks(h, i + second), x, y) != 0
                && let Some(found) = self.hits_in_64(haystack, start, i, work)
            {
                return found;
            }
            i += 64;
        }
        while i + 16 <= last + 1 {
            let lanes = equal_lanes::<1>(blocks(h, i + first), blocks(h, i + second), x, y);
            if let Some(found) = self.lanes(haystack, start, i, lanes, work) {
                return found;
            }
            i += 16;
        }
        if i <= last && last + 1 - start >= 16 {
            // Fewer than 16 positions are left. Compare the 16 positions that end at
            // `last`, and clear the lanes of those before `i`, which are done.
            let j = last + 1 - 16;
            let lanes = equal_lanes::<1>(blocks(h, j + first), blocks(h, j + second), x, y);
            let left = lanes & (u64::MAX << (LANE_BITS * (i - j)));
            return self.lanes(haystack, start, j, left, work).flatten();
        }
        // The text has fewer than 16 positions from `start`.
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

    /// `lanes` for each of the four blocks of 16 positions from `i`, where a step of 64
    /// found a position whose two bytes are equal. Out of line, so that the loop of
    /// `scan` keeps its values in registers.
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    #[inline(never)]
    fn hits_in_64(
        &self,
        haystack: &str,
        start: usize,
        i: usize,
        work: &mut Work,
    ) -> Option<Option<usize>> {
        let h = haystack.as_bytes();
        let n = self.needle.as_bytes();
        let (first, second) = (self.first, self.second);
        for at in (i..i + 64).step_by(16) {
            let lanes = equal_lanes::<1>(
                blocks(h, at + first),
                blocks(h, at + second),
                n[first],
                n[second],
            );
            if let Some(found) = self.lanes(haystack, start, at, lanes, work) {
                return Some(found);
            }
        }
        None
    }

    /// `check` at each of the 16 positions from `i` whose bits in `lanes` (as
    /// `equal_lanes` gives them) are set, in order.
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    #[inline(always)]
    fn lanes(
        &self,
        haystack: &str,
        start: usize,
        i: usize,
        lanes: u64,
        work: &mut Work,
    ) -> Option<Option<usize>> {
        // One bit per position: bit 3 of each 4-bit lane on arm64, bit 0 of each 1-bit lane on x86_64.
        let mut lanes = lanes & LANE_MASK;
        while lanes != 0 {
            let at = i + (lanes.trailing_zeros() as usize / LANE_BITS);
            if let Some(found) = self.check(haystack, start, at, work) {
                return Some(found);
            }
            lanes &= lanes - 1;
        }
        None
    }

    /// Compares the whole pattern at `at`, a position where both bytes are equal, after
    /// every earlier position from `start` failed. `Some` is the result of the search:
    /// `at` when the pattern is there, or the result of `str::find` from `at` when the
    /// charge passes the limit. `None` when the pattern is not at `at`.
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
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
            return Some(self.finish(haystack, at, work));
        }
        let here = &haystack.as_bytes()[at..at + n.len()];
        // A loop for a short pattern, because a call of `memcmp` costs more than the
        // comparison.
        let equal = if n.len() < 16 {
            here.iter().zip(n).all(|(a, b)| a == b)
        } else {
            here == n
        };
        equal.then_some(Some(at))
    }

    /// The first match at or after `at` by `str::find`, after every earlier position
    /// failed.
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    #[cold]
    fn finish(&self, haystack: &str, at: usize, work: &mut Work) -> Option<usize> {
        work.changed = true;
        // A match starts at a character boundary, so none is skipped.
        let from = (at..=haystack.len())
            .find(|&b| haystack.is_char_boundary(b))
            .unwrap_or(haystack.len());
        haystack[from..].find(self.needle).map(|p| from + p)
    }
}

/// The `B` blocks of 16 bytes of `h` from `at`. Panics when they are not all in `h`.
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
#[inline(always)]
fn blocks<const B: usize>(h: &[u8], at: usize) -> &[[u8; 16]; B] {
    h[at..at + 16 * B].as_chunks::<16>().0.try_into().unwrap()
}

#[cfg(target_arch = "aarch64")]
const LANE_BITS: usize = 4;
#[cfg(target_arch = "aarch64")]
const LANE_MASK: u64 = 0x8888_8888_8888_8888;

#[cfg(target_arch = "x86_64")]
const LANE_BITS: usize = 1;
#[cfg(target_arch = "x86_64")]
const LANE_MASK: u64 = 0xFFFF;

/// A mask with the four bits of lane `k` (bits `4 k` to `4 k + 3`) set when
/// `a[j][k] == x` and `b[j][k] == y` for some block `j` of the `B`, and clear
/// otherwise. For one block it gives the positions; for more it tells only whether
/// there is one.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn equal_lanes<const B: usize>(a: &[[u8; 16]; B], b: &[[u8; 16]; B], x: u8, y: u8) -> u64 {
    use std::arch::aarch64::{
        vandq_u8, vceqq_u8, vdupq_n_u8, vget_lane_u64, vld1q_u8, vorrq_u8, vreinterpret_u64_u8,
        vreinterpretq_u16_u8, vshrn_n_u16,
    };
    // SAFETY: `vld1q_u8` reads the 16 bytes at its pointer, with no alignment
    // requirement. Each pointer here is the start of one `[u8; 16]` of `a` or `b`,
    // which are borrowed for the call, so each read is inside that array. The other
    // intrinsics read and write registers only. Each intrinsic needs the `neon`
    // feature, which is part of the arm64 baseline: every `aarch64` target enables it,
    // so the instructions exist on every machine this code runs on and need no check at
    // run time.
    unsafe {
        let (vx, vy) = (vdupq_n_u8(x), vdupq_n_u8(y));
        let mut any = vdupq_n_u8(0);
        for j in 0..B {
            let ea = vceqq_u8(vld1q_u8(a[j].as_ptr()), vx);
            let eb = vceqq_u8(vld1q_u8(b[j].as_ptr()), vy);
            any = vorrq_u8(any, vandq_u8(ea, eb));
        }
        // Each lane is 0xFF or 0. Shifting each 16-bit pair of lanes right by 4 and
        // keeping the low byte keeps four bits of each lane in 64 bits.
        vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(vreinterpretq_u16_u8(
            any,
        ))))
    }
}

/// A 16-bit mask with bit `k` (`0..16`) set when `a[j][k] == x` and `b[j][k] == y`
/// for some block `j` of the `B`, and clear otherwise. Uses baseline SSE2 (`sse2` is
/// mandatory on every `x86_64` target, so no runtime feature check is needed).
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn equal_lanes<const B: usize>(a: &[[u8; 16]; B], b: &[[u8; 16]; B], x: u8, y: u8) -> u64 {
    use std::arch::x86_64::{
        __m128i, _mm_and_si128, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_movemask_epi8, _mm_or_si128,
        _mm_set1_epi8, _mm_setzero_si128,
    };
    // SAFETY: `_mm_loadu_si128` performs an unaligned 16-byte load from each borrowed
    // `[u8; 16]` element of `a` and `b`, which is valid for 16 bytes. All other
    // intrinsics operate purely on SSE2 registers, which are part of the x86_64 baseline
    // on every x86_64 target (Linux, macOS, Windows, FreeBSD).
    unsafe {
        let vx = _mm_set1_epi8(x as i8);
        let vy = _mm_set1_epi8(y as i8);
        let mut any = _mm_setzero_si128();
        for j in 0..B {
            let ea = _mm_cmpeq_epi8(_mm_loadu_si128(a[j].as_ptr().cast::<__m128i>()), vx);
            let eb = _mm_cmpeq_epi8(_mm_loadu_si128(b[j].as_ptr().cast::<__m128i>()), vy);
            any = _mm_or_si128(any, _mm_and_si128(ea, eb));
        }
        (_mm_movemask_epi8(any) as u32) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_search_returns_the_first_matching_byte_even_after_a_borrow() {
        for byte in [0, 1, 127, 128, 254, 255] {
            for n in 0..=25 {
                let mut data = [byte ^ 1; 25];
                assert_eq!(find_byte(&data[..n], byte), None);
                for at in (0..n).rev() {
                    data[at] = byte;
                    assert_eq!(find_byte(&data[..n], byte), Some(at));
                    assert_eq!(find_byte(&data[..at], byte), None);
                }
            }
        }
    }

    #[test]
    fn a_split_keeps_one_prefix_table_for_repeated_partial_matches() {
        let input = b"abacxababxababxyabacxababx";
        let needle = b"ababx";
        let mut back = Vec::new();
        let mut work = Work::default();
        assert_eq!(
            find_bytes_counting(input, needle, &mut back, &mut work),
            Some(5)
        );
        assert_eq!(back, [0, 0, 1, 2, 0]);
        assert_eq!(byte_matches(input, needle).collect::<Vec<_>>(), [5, 10, 21]);
        assert_eq!(byte_matches(b"aaaaaaa", b"aaa").collect::<Vec<_>>(), [0, 3]);
    }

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
        assert_eq!(contains(h, n), h.contains(n));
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

//! The hash of map keys, keyed with a secret that each process takes from the operating
//! system once.
//!
//! Keys come from untrusted input (JSON, files, lines a program reads). With a hash
//! anyone can compute, an attacker can send keys that all land in one slot of a map's
//! index and make each lookup scan them all. With this hash, the slots depend on the
//! secret, which the program never shows: a map is iterated in insertion order, so the
//! secret changes no result, trace, or replay.
//!
//! How it is built. The secret is four 64-bit words `s0..s3`. `fold(a, b)` multiplies
//! `a` and `b` into a 128-bit product and returns its low half XOR its high half, so
//! every bit of each input reaches the middle bits of the output. The state starts as
//! `s0 ^ len`. A text of up to 16 bytes is read as two words that cover every byte
//! (8 to 16 bytes: the first 8 and the last 8; 4 to 7: the first 4 and the last 4;
//! 1 to 3: the first, middle, and last byte; the words overlap, and the length in the
//! state keeps them apart), and the state becomes `fold(w0 ^ s1, w1 ^ state)`. A longer
//! text folds each 16 bytes but the last in the same way, then the last 16 bytes, which
//! may overlap the ones before, with `s2` in place of `s1`. The result is
//! `fold(state ^ s3, s1 | 1)`. An integer hashes as its 8 bytes in little-endian order,
//! and a `Bool` as the integer 0 or 1, through the same steps.
//!
//! What it promises. It is not a cryptographic hash, and nothing here is proved. Its
//! job is that someone who cannot see the secret cannot cheaply make many keys share a
//! hash or a slot: each step multiplies by a word that depends on the secret, so which
//! keys collide depends on it. Equal keys always have equal hashes within a process;
//! two processes give different hashes for the same key. The map does not depend on the
//! hash being good to be correct: a lookup compares the stored hash and then the key,
//! and if many keys did share a slot, an operation would probe at most the size of the
//! index (`map.rs` states the bound and tests it).

use std::sync::OnceLock;

/// The process's secret, made the first time a key is hashed.
static SECRET: OnceLock<[u64; 4]> = OnceLock::new();

/// Reads 32 bytes from the operating system's random source.
fn from_os() -> [u64; 4] {
    let mut bytes = [0u8; 32];
    // SAFETY: `getentropy` writes at most `len` bytes to `buf`, and `bytes` has 32
    // bytes, the length passed; 32 is under the 256-byte limit of the call.
    let r = unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), bytes.len()) };
    assert_eq!(
        r,
        0,
        "getentropy failed: {}",
        std::io::Error::last_os_error()
    );
    let word = |i: usize| u64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap());
    [word(0), word(1), word(2), word(3)]
}

#[cfg(test)]
thread_local! {
    /// A secret a unit test sets for this thread, in place of the process's.
    static TEST_SECRET: std::cell::Cell<Option<[u64; 4]>> = const { std::cell::Cell::new(None) };
    /// Whether a unit test makes every key hash to the same value on this thread.
    static ONE_HASH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with `secret` as the hash's secret on this thread. Maps made inside `f` must
/// not be used outside it.
#[cfg(test)]
pub(crate) fn with_secret<R>(secret: [u64; 4], f: impl FnOnce() -> R) -> R {
    let old = TEST_SECRET.with(|s| s.replace(Some(secret)));
    let r = f();
    TEST_SECRET.with(|s| s.set(old));
    r
}

/// Runs `f` with every key hashing to the same value on this thread, as if an attacker
/// had found keys that all collide.
#[cfg(test)]
pub(crate) fn with_one_hash<R>(f: impl FnOnce() -> R) -> R {
    let old = ONE_HASH.with(|s| s.replace(true));
    let r = f();
    ONE_HASH.with(|s| s.set(old));
    r
}

#[inline(always)]
fn secret() -> [u64; 4] {
    #[cfg(test)]
    if let Some(s) = TEST_SECRET.with(|s| s.get()) {
        return s;
    }
    *SECRET.get_or_init(from_os)
}

#[inline(always)]
fn fold(a: u64, b: u64) -> u64 {
    let p = (a as u128) * (b as u128);
    (p as u64) ^ ((p >> 64) as u64)
}

#[inline(always)]
fn word(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

#[inline(always)]
fn half(b: &[u8], at: usize) -> u64 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as u64
}

/// The hash of a text's bytes.
#[inline]
pub fn bytes(b: &[u8]) -> u64 {
    #[cfg(test)]
    if ONE_HASH.with(|s| s.get()) {
        return 7;
    }
    let s = secret();
    let len = b.len();
    let mut state = s[0] ^ len as u64;
    if len <= 16 {
        let (w0, w1) = if len >= 8 {
            (word(b, 0), word(b, len - 8))
        } else if len >= 4 {
            (half(b, 0), half(b, len - 4))
        } else if len > 0 {
            let w = (b[0] as u64) << 16 | (b[len / 2] as u64) << 8 | b[len - 1] as u64;
            (w, 0)
        } else {
            (0, 0)
        };
        state = fold(w0 ^ s[1], w1 ^ state);
    } else {
        let mut at = 0;
        while len - at > 16 {
            state = fold(word(b, at) ^ s[1], word(b, at + 8) ^ state);
            at += 16;
        }
        state = fold(word(b, len - 16) ^ s[2], word(b, len - 8) ^ state);
    }
    fold(state ^ s[3], s[1] | 1)
}

/// The hash of an integer: `bytes` of its 8 bytes in little-endian order, without
/// reading them from memory.
#[inline]
pub fn int(i: u64) -> u64 {
    #[cfg(test)]
    if ONE_HASH.with(|s| s.get()) {
        return 7;
    }
    let s = secret();
    // `bytes` with a length of 8: both words are the whole integer.
    let state = fold(i ^ s[1], i ^ s[0] ^ 8);
    fold(state ^ s[3], s[1] | 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_integer_hashes_as_its_eight_bytes() {
        for i in [0u64, 1, 2, u64::MAX, 1 << 63, 0x0123_4567_89ab_cdef] {
            assert_eq!(int(i), bytes(&i.to_le_bytes()));
        }
    }

    #[test]
    fn every_byte_of_a_text_changes_its_hash() {
        // Texts of every length up to 70 bytes, each byte flipped in turn.
        for len in 0..70 {
            let text: Vec<u8> = (0..len as u8).map(|i| i.wrapping_mul(31)).collect();
            let h = bytes(&text);
            for at in 0..len {
                let mut other = text.clone();
                other[at] ^= 1;
                assert_ne!(bytes(&other), h, "length {len}, byte {at}");
            }
            // The length matters too: a text and the same text with a zero byte added.
            let mut longer = text.clone();
            longer.push(0);
            assert_ne!(bytes(&longer), h, "length {len}");
        }
    }

    #[test]
    fn the_secret_changes_every_hash() {
        let a = with_secret([1, 2, 3, 4], || (bytes(b"word"), int(42)));
        let b = with_secret([5, 6, 7, 8], || (bytes(b"word"), int(42)));
        assert_ne!(a.0, b.0);
        assert_ne!(a.1, b.1);
        assert_eq!(a, with_secret([1, 2, 3, 4], || (bytes(b"word"), int(42))));
    }

    #[test]
    fn small_integers_spread_over_the_low_bits() {
        // An index takes the low bits; 4,096 consecutive integers in 4,096 slots should
        // fill about 1 - 1/e of them, far from one slot.
        let mut used = vec![false; 4096];
        for i in 0..4096u64 {
            used[(int(i) & 4095) as usize] = true;
        }
        let n = used.iter().filter(|&&u| u).count();
        assert!(n > 2400, "{n} slots of 4096");
    }
}

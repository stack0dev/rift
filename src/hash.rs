//! The hash of map keys: SipHash-1-3, keyed with 128 bits that each process takes from
//! the operating system once.
//!
//! Keys come from untrusted input (JSON, files, lines a program reads). With a hash
//! anyone can compute, an attacker can send keys that all land in one slot of a map's
//! index and make each lookup scan them all. SipHash (Aumasson and Bernstein, 2012) is a
//! keyed hash made so that someone who does not know the key cannot find keys that
//! collide. The key is per process and the program never shows it: a map is iterated in
//! insertion order, so the key changes no result, trace, or replay.
//!
//! How it is built. The state is four 64-bit words, `v0..v3`, made from the key words
//! `k0` and `k1` and four constants. The input is read as 64-bit little-endian words;
//! the last word holds the bytes left over and, in its top byte, the input's length
//! modulo 256. Each word is XORed into `v3`, mixed by `C` rounds, and XORed into `v0`.
//! A round is additions, rotations, and XORs of the four words (`Sip::round`). Then `v2`
//! is XORed with `0xff`, `D` rounds run, and the hash is the XOR of the four words.
//! SipHash-C-D names the two round counts.
//!
//! Why 1-3 and not 2-4. Its designers recommend SipHash-2-4 as a general keyed hash and
//! SipHash-1-3 for hash tables, whose hashes are never shown. Rust's standard maps
//! (`DefaultHasher`), Ruby, and Python (since 3.11) hash their tables with SipHash-1-3.
//! The code takes the round counts as parameters; the tests check SipHash-2-4 from the
//! same code against the reference outputs.
//!
//! An integer hashes as the message of its 8 bytes in little-endian order (`int`), and a
//! `Bool` as the integer 0 or 1. Equal keys have equal hashes within a process; two
//! processes give different hashes for the same key. The map does not depend on the hash
//! to be correct: a lookup compares the stored hash and then the key, and if many keys
//! did share a slot, an operation would probe at most the size of the index (`map.rs`
//! states the bound and tests it).

use std::sync::OnceLock;

/// The process's key, made the first time a key is hashed.
static KEY: OnceLock<[u64; 2]> = OnceLock::new();

/// Reads 16 bytes from the operating system's random source.
fn from_os() -> [u64; 2] {
    let mut bytes = [0u8; 16];
    #[cfg(unix)]
    {
        // SAFETY: `getentropy` writes at most `len` bytes to `buf`, and `bytes` has 16
        // bytes, the length passed; 16 is under the 256-byte limit of the call.
        let r = unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), bytes.len()) };
        assert_eq!(
            r,
            0,
            "getentropy failed: {}",
            std::io::Error::last_os_error()
        );
    }
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        unsafe extern "system" {
            fn BCryptGenRandom(
                h_algorithm: *mut std::ffi::c_void,
                pb_buffer: *mut u8,
                cb_buffer: u32,
                dw_flags: u32,
            ) -> i32;
        }
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
        // SAFETY: `BCryptGenRandom` writes `bytes.len()` bytes into `bytes` using the
        // system-preferred CSPRNG when `h_algorithm` is null and `BCRYPT_USE_SYSTEM_PREFERRED_RNG` is set.
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                bytes.as_mut_ptr(),
                bytes.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        assert!(status >= 0, "BCryptGenRandom failed: NTSTATUS {status:#x}");
    }
    let word = |i: usize| u64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap());
    [word(0), word(1)]
}

#[cfg(test)]
thread_local! {
    /// A key a unit test sets for this thread, in place of the process's.
    static TEST_KEY: std::cell::Cell<Option<[u64; 2]>> = const { std::cell::Cell::new(None) };
    /// Whether a unit test makes every key hash to the same value on this thread.
    static ONE_HASH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with `key` (`k0`, `k1`) as the hash's key on this thread. Maps made inside
/// `f` must not be used outside it.
#[cfg(test)]
pub(crate) fn with_secret<R>(key: [u64; 2], f: impl FnOnce() -> R) -> R {
    let old = TEST_KEY.with(|s| s.replace(Some(key)));
    let r = f();
    TEST_KEY.with(|s| s.set(old));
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
fn key() -> [u64; 2] {
    #[cfg(test)]
    if let Some(k) = TEST_KEY.with(|s| s.get()) {
        return k;
    }
    *KEY.get_or_init(from_os)
}

/// The four words of SipHash's state.
struct Sip {
    v0: u64,
    v1: u64,
    v2: u64,
    v3: u64,
}

impl Sip {
    #[inline(always)]
    fn new(k0: u64, k1: u64) -> Sip {
        Sip {
            v0: k0 ^ 0x736f_6d65_7073_6575,
            v1: k1 ^ 0x646f_7261_6e64_6f6d,
            v2: k0 ^ 0x6c79_6765_6e65_7261,
            v3: k1 ^ 0x7465_6462_7974_6573,
        }
    }

    /// SipRound.
    #[inline(always)]
    fn round(&mut self) {
        self.v0 = self.v0.wrapping_add(self.v1);
        self.v1 = self.v1.rotate_left(13);
        self.v1 ^= self.v0;
        self.v0 = self.v0.rotate_left(32);
        self.v2 = self.v2.wrapping_add(self.v3);
        self.v3 = self.v3.rotate_left(16);
        self.v3 ^= self.v2;
        self.v0 = self.v0.wrapping_add(self.v3);
        self.v3 = self.v3.rotate_left(21);
        self.v3 ^= self.v0;
        self.v2 = self.v2.wrapping_add(self.v1);
        self.v1 = self.v1.rotate_left(17);
        self.v1 ^= self.v2;
        self.v2 = self.v2.rotate_left(32);
    }

    /// Takes in one word of the message with `C` rounds.
    #[inline(always)]
    fn compress<const C: usize>(&mut self, m: u64) {
        self.v3 ^= m;
        for _ in 0..C {
            self.round();
        }
        self.v0 ^= m;
    }

    /// The hash, after `D` rounds.
    #[inline(always)]
    fn finish<const D: usize>(mut self) -> u64 {
        self.v2 ^= 0xff;
        for _ in 0..D {
            self.round();
        }
        self.v0 ^ self.v1 ^ self.v2 ^ self.v3
    }
}

/// The 8 bytes of `b` from `at` as a little-endian word.
#[inline(always)]
fn word(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// The bytes of `b` past its last whole word, as a little-endian word, for `b` of 8
/// bytes or more: the top `len % 8` bytes of the last 8, in one load.
#[inline(always)]
fn tail_of_long(b: &[u8]) -> u64 {
    let len = b.len();
    debug_assert!(len >= 8);
    let r = (len & 7) as u32;
    word(b, len - 8).checked_shr(64 - 8 * r).unwrap_or(0)
}

/// The bytes of `b`, fewer than 8, as a little-endian word, read in at most three loads.
#[inline(always)]
fn tail(b: &[u8]) -> u64 {
    let r = b.len();
    debug_assert!(r < 8);
    if r >= 4 {
        // The first 4 bytes and the last 4, which overlap when `r` is under 8. The bytes
        // they share are equal, so the OR puts each byte at its place.
        let lo = u32::from_le_bytes(b[..4].try_into().unwrap()) as u64;
        let hi = u32::from_le_bytes(b[r - 4..].try_into().unwrap()) as u64;
        lo | hi << (8 * (r - 4))
    } else if r > 0 {
        // The first, middle, and last byte cover 1 to 3 bytes.
        b[0] as u64 | (b[r / 2] as u64) << (8 * (r / 2)) | (b[r - 1] as u64) << (8 * (r - 1))
    } else {
        0
    }
}

/// SipHash-C-D of `b` under the key `k0`, `k1`. Texts under 8 and under 16 bytes have
/// paths of their own, with one and two words, so the compiler sees their lengths.
#[inline(always)]
fn sip<const C: usize, const D: usize>(k0: u64, k1: u64, b: &[u8]) -> u64 {
    let len = b.len();
    let last = (len as u64) << 56;
    let mut s = Sip::new(k0, k1);
    if len < 8 {
        s.compress::<C>(last | tail(b));
    } else if len < 16 {
        s.compress::<C>(word(b, 0));
        s.compress::<C>(last | tail_of_long(b));
    } else {
        let whole = len & !7;
        let mut at = 0;
        while at < whole {
            s.compress::<C>(word(b, at));
            at += 8;
        }
        s.compress::<C>(last | tail_of_long(b));
    }
    s.finish::<D>()
}

/// SipHash-C-D of the 8 little-endian bytes of `i`: the word `i`, then the last word,
/// which holds only the length 8.
#[inline(always)]
fn sip_int<const C: usize, const D: usize>(k0: u64, k1: u64, i: u64) -> u64 {
    let mut s = Sip::new(k0, k1);
    s.compress::<C>(i);
    s.compress::<C>(8 << 56);
    s.finish::<D>()
}

/// The hash of a text's bytes.
#[inline]
pub fn bytes(b: &[u8]) -> u64 {
    #[cfg(test)]
    if ONE_HASH.with(|s| s.get()) {
        return 7;
    }
    let [k0, k1] = key();
    sip::<1, 3>(k0, k1, b)
}

/// The hash of an integer: `bytes` of its 8 bytes in little-endian order, without
/// reading them from memory.
#[inline]
pub fn int(i: u64) -> u64 {
    #[cfg(test)]
    if ONE_HASH.with(|s| s.get()) {
        return 7;
    }
    let [k0, k1] = key();
    sip_int::<1, 3>(k0, k1, i)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SipHash-2-4 of the inputs `[]`, `[0]`, `[0, 1]`, ... `[0, .., 62]` under the key
    /// `00 01 .. 0f`, each read as a little-endian word: the table of the reference code
    /// of the SipHash paper (`vectors.h`), as Rust's own tests of its `SipHasher` hold it
    /// (`library/coretests/tests/hash/sip.rs`).
    #[rustfmt::skip]
    const SIPHASH_2_4: [u64; 64] = [
        0x726f_db47_dd0e_0e31, 0x74f8_39c5_93dc_67fd, 0x0d6c_8009_d9a9_4f5a, 0x8567_6696_d7fb_7e2d,
        0xcf27_94e0_2771_87b7, 0x1876_5564_cd99_a68d, 0xcbc9_466e_58fe_e3ce, 0xab02_00f5_8b01_d137,
        0x93f5_f579_9a93_2462, 0x9e00_82df_0ba9_e4b0, 0x7a5d_bbc5_94dd_b9f3, 0xf4b3_2f46_226b_ada7,
        0x751e_8fbc_860e_e5fb, 0x14ea_5627_c084_3d90, 0xf723_ca90_8e7a_f2ee, 0xa129_ca61_49be_45e5,
        0x3f2a_cc7f_57c2_9bdb, 0x699a_e9f5_2cbe_4794, 0x4bc1_b3f0_968d_d39c, 0xbb6d_c91d_a779_61bd,
        0xbed6_5cf2_1aa2_ee98, 0xd0f2_cbb0_2e3b_67c7, 0x9353_6795_e3a3_3e88, 0xa80c_038c_cd5c_cec8,
        0xb8ad_50c6_f649_af94, 0xbce1_92de_8a85_b8ea, 0x17d8_35b8_5bbb_15f3, 0x2f2e_6163_076b_cfad,
        0xde4d_aaac_a71d_c9a5, 0xa6a2_5066_8795_6571, 0xad87_a353_5c49_ef28, 0x32d8_92fa_d841_c342,
        0x7127_512f_72f2_7cce, 0xa7f3_2346_f959_78e3, 0x12e0_b01a_bb05_1238, 0x15e0_34d4_0fa1_97ae,
        0x314d_ffbe_0815_a3b4, 0x0279_90f0_2962_3981, 0xcadc_d4e5_9ef4_0c4d, 0x9abf_d876_6a33_735c,
        0x0e3e_a96b_5304_a7d0, 0xad0c_42d6_fc58_5992, 0x1873_06c8_9bc2_15a9, 0xd4a6_0abc_f379_2b95,
        0xf935_451d_e4f2_1df2, 0xa953_8f04_1975_5787, 0xdb9a_cddf_f56c_a510, 0xd06c_98cd_5c09_75eb,
        0xe612_a3cb_9ecb_a951, 0xc766_e62c_fcad_af96, 0xee64_435a_9752_fe72, 0xa192_d576_b245_165a,
        0x0a87_87bf_8ecb_74b2, 0x81b3_e73d_20b4_9b6f, 0x7fa8_220b_a3b2_ecea, 0x2457_31c1_3ca4_2499,
        0xb78d_bfaf_3a8d_83bd, 0xea1a_d565_322a_1a0b, 0x60e6_1c23_a379_5013, 0x6606_d7e4_4628_2b93,
        0x6ca4_ecb1_5c5f_91e1, 0x9f62_6da1_5c96_25f3, 0xe51b_3860_8ef2_5f57, 0x958a_324c_eb06_4572,
    ];

    /// SipHash-1-3 of the same inputs under the same key, from Rust's own tests of its
    /// `SipHasher13` (the same file). The paper has no table for 1-3.
    #[rustfmt::skip]
    const SIPHASH_1_3: [u64; 64] = [
        0xabac_0158_050f_c4dc, 0xc9f4_9bf3_7d57_ca93, 0x82cb_9b02_4dc7_d44d, 0x8bf8_0ab8_e7dd_f7fb,
        0xcf75_5760_88d3_8328, 0xdef9_d52f_4953_3b67, 0xc50d_2b50_c59f_22a7, 0xd392_7d98_9bb1_1140,
        0x3690_9511_8d29_9a8e, 0x25a4_8eb3_6c06_3de4, 0x79de_85ee_92ff_097f, 0x70c1_18c1_f94d_c352,
        0x78a3_84b1_57b4_d9a2, 0x306f_760c_1229_ffa7, 0x605a_a111_c0f9_5d34, 0xd320_d86d_2a51_9956,
        0xcc4f_dd1a_7d90_8b66, 0x9cf2_6890_63db_d80c, 0x8ffc_389c_b473_e63e, 0xf21f_9de5_8d29_7d1c,
        0xc0dc_2f46_a6cc_e040, 0xb992_abfe_2b45_f844, 0x7ffe_7b9b_a320_872e, 0x525a_0e7f_dae6_c123,
        0xf464_aeb2_6734_9c8c, 0x45cd_5928_705b_0979, 0x3a3e_35e3_ca99_13a5, 0xa91d_c74e_4ade_3b35,
        0xfb0b_ed02_ef6c_d00d, 0x88d9_3cb4_4ab1_e1f4, 0x540f_11d6_43c5_e663, 0x2370_dd1f_8c21_d1bc,
        0x8115_7b6c_16a7_b60d, 0x4d54_b9e5_7a8f_f9bf, 0x759f_1278_1f2a_753e, 0xcea1_a3be_bf18_6b91,
        0x2cf5_08d3_ada2_6206, 0xb610_1c2d_a3c3_3057, 0xb3f4_7496_ae3a_36a1, 0x626b_5754_7b10_8392,
        0xc1d2_3632_99e4_1531, 0x667c_c192_3f1a_d944, 0x6570_4ffe_c813_8825, 0x24f2_80d1_c289_49a6,
        0xc2ca_1ced_faf8_876b, 0xc216_4bfc_9f04_2196, 0xa16e_9c93_68b1_d623, 0x49fb_169c_8b51_14fd,
        0x9f31_43f8_df07_4c46, 0xc6fd_af24_12cc_86b3, 0x7eaf_49d1_0a52_098f, 0x1cf3_1355_9d29_2f9a,
        0xc44a_30dd_a2f4_1f12, 0x36fa_e989_43a7_1ed0, 0x318f_b34c_73f0_bce6, 0xa27a_bf36_70a7_e980,
        0xb4bc_c0db_243c_6d75, 0x23f8_d852_fdb7_1513, 0x8f03_5f4d_a67d_8a08, 0xd89c_d0e5_b7e8_f148,
        0xf6f4_e6bc_f7a6_44ee, 0xaec5_9ad8_0f18_37f2, 0xc3b2_f615_4b66_94e0, 0x9d19_9062_b7bb_b3a8,
    ];

    const K0: u64 = 0x0706_0504_0302_0100;
    const K1: u64 = 0x0f0e_0d0c_0b0a_0908;

    /// The first `len` bytes of `0, 1, 2, ...`, the inputs of the tables.
    fn counting(len: usize) -> Vec<u8> {
        (0..len).map(|i| i as u8).collect()
    }

    /// The next number of a SplitMix64 sequence, for test keys and inputs.
    fn next(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    #[test]
    fn siphash_2_4_gives_the_outputs_of_the_reference_code() {
        for (len, &want) in SIPHASH_2_4.iter().enumerate() {
            assert_eq!(sip::<2, 4>(K0, K1, &counting(len)), want, "length {len}");
        }
    }

    #[test]
    #[allow(deprecated)]
    fn siphash_2_4_agrees_with_the_standard_library_for_every_length_to_300() {
        use std::hash::Hasher;
        let mut state = 78;
        for _ in 0..100 {
            let (k0, k1) = (next(&mut state), next(&mut state));
            let input: Vec<u8> = (0..300).map(|_| next(&mut state) as u8).collect();
            for len in 0..=300 {
                let mut std = std::hash::SipHasher::new_with_keys(k0, k1);
                std.write(&input[..len]);
                let want = std.finish();
                let got = sip::<2, 4>(k0, k1, &input[..len]);
                assert_eq!(got, want, "key {k0:#x} {k1:#x}, length {len}");
            }
        }
    }

    #[test]
    fn siphash_1_3_gives_the_outputs_of_rusts_own_tests() {
        for (len, &want) in SIPHASH_1_3.iter().enumerate() {
            assert_eq!(sip::<1, 3>(K0, K1, &counting(len)), want, "length {len}");
        }
    }

    #[test]
    fn every_bit_of_the_input_and_of_the_key_changes_siphash_1_3() {
        let mut state = 13;
        for len in 0..=64 {
            let input: Vec<u8> = (0..len).map(|_| next(&mut state) as u8).collect();
            let (k0, k1) = (next(&mut state), next(&mut state));
            let h = sip::<1, 3>(k0, k1, &input);
            for bit in 0..len * 8 {
                let mut other = input.clone();
                other[bit / 8] ^= 1 << (bit % 8);
                assert_ne!(sip::<1, 3>(k0, k1, &other), h, "length {len}, bit {bit}");
            }
            for bit in 0..64 {
                let a = sip::<1, 3>(k0 ^ 1 << bit, k1, &input);
                let b = sip::<1, 3>(k0, k1 ^ 1 << bit, &input);
                assert_ne!(a, h, "length {len}, bit {bit} of k0");
                assert_ne!(b, h, "length {len}, bit {bit} of k1");
            }
        }
    }

    #[test]
    fn zero_bytes_of_every_length_to_64_give_distinct_siphash_1_3() {
        let mut seen: Vec<u64> = (0..=64)
            .map(|len| sip::<1, 3>(K0, K1, &vec![0; len]))
            .collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), 65);
    }

    /// Nanoseconds per hash of an integer and of texts of 4 to 64 bytes:
    /// `cargo test --release --lib hash::tests::nanoseconds_per_hash -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn nanoseconds_per_hash() {
        use std::hint::black_box;
        use std::time::Instant;
        const N: u64 = 20_000_000;
        // The best of 5 runs of `f` over `N` calls, in nanoseconds per call.
        fn best(mut f: impl FnMut(u64) -> u64) -> f64 {
            let mut least = f64::MAX;
            for _ in 0..5 {
                let start = Instant::now();
                let mut sum = 0u64;
                for i in 0..N {
                    sum = sum.wrapping_add(f(black_box(i)));
                }
                black_box(sum);
                least = least.min(start.elapsed().as_nanos() as f64 / N as f64);
            }
            least
        }
        println!("int: {:.2} ns", best(int));
        for len in [4, 8, 16, 32, 64] {
            let mut text: Vec<u8> = (0..len as u8).map(|i| b'a' + i % 26).collect();
            let ns = best(|i| {
                text[0] = i as u8;
                bytes(black_box(&text))
            });
            println!("{len} bytes: {ns:.2} ns");
        }
    }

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
        let a = with_secret([1, 2], || (bytes(b"word"), int(42)));
        let b = with_secret([5, 6], || (bytes(b"word"), int(42)));
        assert_ne!(a.0, b.0);
        assert_ne!(a.1, b.1);
        assert_eq!(a, with_secret([1, 2], || (bytes(b"word"), int(42))));
    }

    #[test]
    fn bytes_and_int_are_siphash_1_3_under_the_key() {
        with_secret([K0, K1], || {
            for (len, &want) in SIPHASH_1_3.iter().enumerate() {
                assert_eq!(bytes(&counting(len)), want, "length {len}");
            }
            let eight = u64::from_le_bytes(counting(8).try_into().unwrap());
            assert_eq!(int(eight), SIPHASH_1_3[8]);
        });
        let mut state = 31;
        let input: Vec<u8> = (0..300).map(|_| next(&mut state) as u8).collect();
        let (k0, k1) = (next(&mut state), next(&mut state));
        with_secret([k0, k1], || {
            for len in 0..=300 {
                assert_eq!(bytes(&input[..len]), sip::<1, 3>(k0, k1, &input[..len]));
            }
            for _ in 0..1000 {
                let i = next(&mut state);
                assert_eq!(int(i), sip::<1, 3>(k0, k1, &i.to_le_bytes()));
            }
        });
    }

    #[test]
    #[allow(deprecated)]
    fn the_integer_path_under_siphash_2_4_gives_the_reference_outputs() {
        use std::hash::Hasher;
        let eight = u64::from_le_bytes(counting(8).try_into().unwrap());
        assert_eq!(sip_int::<2, 4>(K0, K1, eight), SIPHASH_2_4[8]);
        let mut state = 24;
        for _ in 0..1000 {
            let (k0, k1, i) = (next(&mut state), next(&mut state), next(&mut state));
            let mut std = std::hash::SipHasher::new_with_keys(k0, k1);
            std.write(&i.to_le_bytes());
            assert_eq!(sip_int::<2, 4>(k0, k1, i), std.finish());
        }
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

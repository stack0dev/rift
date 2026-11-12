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

/// SipHash with `C` compression rounds and `D` finalization rounds. The next commit
/// writes it; the tests that need it are ignored until then.
#[cfg(test)]
fn sip<const C: usize, const D: usize>(_k0: u64, _k1: u64, _b: &[u8]) -> u64 {
    unimplemented!("SipHash is not written yet")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SipHash-2-4 of the inputs `[]`, `[0]`, `[0, 1]`, ... `[0, .., 62]` under the key
    /// `00 01 .. 0f`, each read as a little-endian word: the table of the reference code
    /// of the SipHash paper (`vectors.h`), as Rust's own tests of its `SipHasher` hold it
    /// (`library/coretests/tests/hash/sip.rs`).
    const SIPHASH_2_4: [u64; 64] = [
        0x726f_db47_dd0e_0e31,
        0x74f8_39c5_93dc_67fd,
        0x0d6c_8009_d9a9_4f5a,
        0x8567_6696_d7fb_7e2d,
        0xcf27_94e0_2771_87b7,
        0x1876_5564_cd99_a68d,
        0xcbc9_466e_58fe_e3ce,
        0xab02_00f5_8b01_d137,
        0x93f5_f579_9a93_2462,
        0x9e00_82df_0ba9_e4b0,
        0x7a5d_bbc5_94dd_b9f3,
        0xf4b3_2f46_226b_ada7,
        0x751e_8fbc_860e_e5fb,
        0x14ea_5627_c084_3d90,
        0xf723_ca90_8e7a_f2ee,
        0xa129_ca61_49be_45e5,
        0x3f2a_cc7f_57c2_9bdb,
        0x699a_e9f5_2cbe_4794,
        0x4bc1_b3f0_968d_d39c,
        0xbb6d_c91d_a779_61bd,
        0xbed6_5cf2_1aa2_ee98,
        0xd0f2_cbb0_2e3b_67c7,
        0x9353_6795_e3a3_3e88,
        0xa80c_038c_cd5c_cec8,
        0xb8ad_50c6_f649_af94,
        0xbce1_92de_8a85_b8ea,
        0x17d8_35b8_5bbb_15f3,
        0x2f2e_6163_076b_cfad,
        0xde4d_aaac_a71d_c9a5,
        0xa6a2_5066_8795_6571,
        0xad87_a353_5c49_ef28,
        0x32d8_92fa_d841_c342,
        0x7127_512f_72f2_7cce,
        0xa7f3_2346_f959_78e3,
        0x12e0_b01a_bb05_1238,
        0x15e0_34d4_0fa1_97ae,
        0x314d_ffbe_0815_a3b4,
        0x0279_90f0_2962_3981,
        0xcadc_d4e5_9ef4_0c4d,
        0x9abf_d876_6a33_735c,
        0x0e3e_a96b_5304_a7d0,
        0xad0c_42d6_fc58_5992,
        0x1873_06c8_9bc2_15a9,
        0xd4a6_0abc_f379_2b95,
        0xf935_451d_e4f2_1df2,
        0xa953_8f04_1975_5787,
        0xdb9a_cddf_f56c_a510,
        0xd06c_98cd_5c09_75eb,
        0xe612_a3cb_9ecb_a951,
        0xc766_e62c_fcad_af96,
        0xee64_435a_9752_fe72,
        0xa192_d576_b245_165a,
        0x0a87_87bf_8ecb_74b2,
        0x81b3_e73d_20b4_9b6f,
        0x7fa8_220b_a3b2_ecea,
        0x2457_31c1_3ca4_2499,
        0xb78d_bfaf_3a8d_83bd,
        0xea1a_d565_322a_1a0b,
        0x60e6_1c23_a379_5013,
        0x6606_d7e4_4628_2b93,
        0x6ca4_ecb1_5c5f_91e1,
        0x9f62_6da1_5c96_25f3,
        0xe51b_3860_8ef2_5f57,
        0x958a_324c_eb06_4572,
    ];

    /// SipHash-1-3 of the same inputs under the same key, from Rust's own tests of its
    /// `SipHasher13` (the same file). The paper has no table for 1-3.
    const SIPHASH_1_3: [u64; 64] = [
        0xabac_0158_050f_c4dc,
        0xc9f4_9bf3_7d57_ca93,
        0x82cb_9b02_4dc7_d44d,
        0x8bf8_0ab8_e7dd_f7fb,
        0xcf75_5760_88d3_8328,
        0xdef9_d52f_4953_3b67,
        0xc50d_2b50_c59f_22a7,
        0xd392_7d98_9bb1_1140,
        0x3690_9511_8d29_9a8e,
        0x25a4_8eb3_6c06_3de4,
        0x79de_85ee_92ff_097f,
        0x70c1_18c1_f94d_c352,
        0x78a3_84b1_57b4_d9a2,
        0x306f_760c_1229_ffa7,
        0x605a_a111_c0f9_5d34,
        0xd320_d86d_2a51_9956,
        0xcc4f_dd1a_7d90_8b66,
        0x9cf2_6890_63db_d80c,
        0x8ffc_389c_b473_e63e,
        0xf21f_9de5_8d29_7d1c,
        0xc0dc_2f46_a6cc_e040,
        0xb992_abfe_2b45_f844,
        0x7ffe_7b9b_a320_872e,
        0x525a_0e7f_dae6_c123,
        0xf464_aeb2_6734_9c8c,
        0x45cd_5928_705b_0979,
        0x3a3e_35e3_ca99_13a5,
        0xa91d_c74e_4ade_3b35,
        0xfb0b_ed02_ef6c_d00d,
        0x88d9_3cb4_4ab1_e1f4,
        0x540f_11d6_43c5_e663,
        0x2370_dd1f_8c21_d1bc,
        0x8115_7b6c_16a7_b60d,
        0x4d54_b9e5_7a8f_f9bf,
        0x759f_1278_1f2a_753e,
        0xcea1_a3be_bf18_6b91,
        0x2cf5_08d3_ada2_6206,
        0xb610_1c2d_a3c3_3057,
        0xb3f4_7496_ae3a_36a1,
        0x626b_5754_7b10_8392,
        0xc1d2_3632_99e4_1531,
        0x667c_c192_3f1a_d944,
        0x6570_4ffe_c813_8825,
        0x24f2_80d1_c289_49a6,
        0xc2ca_1ced_faf8_876b,
        0xc216_4bfc_9f04_2196,
        0xa16e_9c93_68b1_d623,
        0x49fb_169c_8b51_14fd,
        0x9f31_43f8_df07_4c46,
        0xc6fd_af24_12cc_86b3,
        0x7eaf_49d1_0a52_098f,
        0x1cf3_1355_9d29_2f9a,
        0xc44a_30dd_a2f4_1f12,
        0x36fa_e989_43a7_1ed0,
        0x318f_b34c_73f0_bce6,
        0xa27a_bf36_70a7_e980,
        0xb4bc_c0db_243c_6d75,
        0x23f8_d852_fdb7_1513,
        0x8f03_5f4d_a67d_8a08,
        0xd89c_d0e5_b7e8_f148,
        0xf6f4_e6bc_f7a6_44ee,
        0xaec5_9ad8_0f18_37f2,
        0xc3b2_f615_4b66_94e0,
        0x9d19_9062_b7bb_b3a8,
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
    #[ignore = "SipHash is not written yet"]
    fn siphash_2_4_gives_the_outputs_of_the_reference_code() {
        for (len, &want) in SIPHASH_2_4.iter().enumerate() {
            assert_eq!(sip::<2, 4>(K0, K1, &counting(len)), want, "length {len}");
        }
    }

    #[test]
    #[ignore = "SipHash is not written yet"]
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
    #[ignore = "SipHash is not written yet"]
    fn siphash_1_3_gives_the_outputs_of_rusts_own_tests() {
        for (len, &want) in SIPHASH_1_3.iter().enumerate() {
            assert_eq!(sip::<1, 3>(K0, K1, &counting(len)), want, "length {len}");
        }
    }

    #[test]
    #[ignore = "SipHash is not written yet"]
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
    #[ignore = "SipHash is not written yet"]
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

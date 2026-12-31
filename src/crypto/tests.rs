//! The library of the system and the code of this repository must give the same bytes. The test
//! vectors of the standards are in `tests/std_builtins.rs`, `tests/common/sha256.rift`, and
//! `ed25519.rs`.

use super::*;

/// Bytes that differ from place to place and from seed to seed.
fn pattern(seed: usize, len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 7 + i / 251 + seed) as u8).collect()
}

/// Every length around the ends of the first blocks, and some larger ones.
fn lengths() -> impl Iterator<Item = usize> {
    (0..=200).chain([4095, 4096, 4097, 1_000_003])
}

/// Linux has the library in every image that runs these tests. macOS has it only with Homebrew.
fn libcrypto() -> Option<&'static openssl::Library> {
    let library = openssl::library();
    assert!(
        library.is_some() || !cfg!(target_os = "linux"),
        "install OpenSSL (libcrypto) to run this test"
    );
    library
}

fn assert_hashes(
    name: &str,
    sha256: impl Fn(&[u8]) -> Option<Digest>,
    hmac_sha256: impl Fn(&[u8], &[u8]) -> Option<Digest>,
) {
    for len in lengths() {
        let data = pattern(len, len);
        assert_eq!(sha256(&data), Some(own::sha256(&data)), "{name}: {len}");
        let key = pattern(3, len % 140);
        assert_eq!(
            hmac_sha256(&key, &data),
            Some(own::hmac_sha256(&key, &data)),
            "{name}: a key of {} and data of {len}",
            key.len()
        );
    }
    let long = pattern(1, 5000);
    assert_eq!(
        hmac_sha256(&long, b""),
        Some(own::hmac_sha256(&long, b"")),
        "{name}: a long key"
    );
}

#[test]
fn the_hashes_of_the_system_are_those_of_the_own_code() {
    #[cfg(target_vendor = "apple")]
    assert_hashes("CommonCrypto", apple::sha256, |k, d| {
        Some(apple::hmac_sha256(k, d))
    });
    #[cfg(windows)]
    assert_hashes("CNG", windows::sha256, windows::hmac_sha256);
    if let Some(library) = libcrypto() {
        assert_hashes(
            "libcrypto",
            |data| library.sha256(data),
            |key, data| library.hmac_sha256(key, data),
        );
    }
    assert_hashes(
        "the one that is chosen",
        |data| Some(sha256(data)),
        |key, data| Some(hmac_sha256(key, data)),
    );
}

#[test]
fn bytes_hashed_in_parts_have_the_digest_of_the_whole() {
    let data = pattern(5, 500);
    for size in 1..=130 {
        let mut hash = own::Sha256::new();
        data.chunks(size).for_each(|part| hash.update(part));
        assert_eq!(hash.finalize(), sha256(&data), "parts of {size}");
    }
}

#[test]
fn the_signatures_of_the_system_are_those_of_the_own_code() {
    let Some(library) = libcrypto() else { return };
    for i in 0..40 {
        let seed = own::sha256(&pattern(i, 9));
        let message = pattern(i, i * 13);
        let key = ed25519::public_key(&seed);
        assert_eq!(library.ed25519_public_key(&seed), Some(key));
        let signature = ed25519::sign(&seed, &message);
        assert_eq!(library.ed25519_sign(&seed, &message), Some(signature));
        assert!(ed25519_verify(&key, &message, &signature));
        assert_eq!(
            library.ed25519_verify(&key, &message, &signature),
            Some(true)
        );

        // One bit changed in the signature, in the message, and in the key.
        let mut wrong = signature;
        wrong[i] ^= 1 << (i % 8);
        assert_eq!(library.ed25519_verify(&key, &message, &wrong), Some(false));
        assert!(!ed25519::verify(&key, &message, &wrong));
        let mut longer = message.clone();
        longer.push(0);
        assert_eq!(
            library.ed25519_verify(&key, &longer, &signature),
            Some(false)
        );
        let mut other = key;
        other[i % 32] ^= 1;
        assert!(!ed25519_verify(&other, &message, &signature));
        assert!(!ed25519::verify(&other, &message, &signature));
    }
}

/// A signature whose second half is not below the order of the group could be made from a valid
/// one by anyone, so both refuse it (RFC 8032, 5.1.7).
#[test]
fn a_signature_with_the_order_added_is_not_valid() {
    const ORDER: [u8; 32] = [
        0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde,
        0x14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
    ];
    let seed = [7; 32];
    let key = ed25519_public_key(&seed);
    let mut signature = ed25519_sign(&seed, b"message");
    assert!(ed25519_verify(&key, b"message", &signature));
    let mut carry = 0;
    for (byte, add) in signature[32..].iter_mut().zip(ORDER) {
        let sum = u16::from(*byte) + u16::from(add) + carry;
        *byte = sum as u8;
        carry = sum >> 8;
    }
    assert_eq!(carry, 0);
    assert!(!ed25519_verify(&key, b"message", &signature));
    assert!(!ed25519::verify(&key, b"message", &signature));
}

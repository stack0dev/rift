//! SHA-256, HMAC-SHA256, and Ed25519 from the library of the system, for the programs that Rift
//! runs, packages and their signatures, and traces.
//!
//! - On macOS and iOS, CommonCrypto makes the hashes. It is a part of every program.
//! - On Windows, CNG (`bcrypt.dll`) makes the hashes.
//! - Elsewhere, and everywhere when `RIFT_LIBCRYPTO` names a library, libcrypto (OpenSSL 1.1, 3,
//!   or 4, or a library with the same functions, such as aws-lc) makes them. It is loaded at the
//!   first use.
//! - libcrypto makes and checks Ed25519 signatures on every system, because the C interfaces of
//!   macOS and Windows have no Ed25519.
//!
//! Without a library, and when a call of one fails, the code of `own` and `ed25519` gives the
//! same bytes. A failed call never makes a signature valid: only the answer "valid" of the
//! library or of `ed25519::verify` does.

use std::sync::OnceLock;

use crate::ed25519;

#[cfg(target_vendor = "apple")]
mod apple;
mod openssl;
pub mod own;
#[cfg(windows)]
mod windows;

pub type Digest = [u8; 32];

/// What makes the hashes.
#[derive(Clone, Copy)]
enum Hasher {
    #[cfg(target_vendor = "apple")]
    CommonCrypto,
    #[cfg(windows)]
    Cng,
    Openssl(&'static openssl::Library),
    Own,
}

fn hasher() -> Hasher {
    static CHOSEN: OnceLock<Hasher> = OnceLock::new();
    *CHOSEN.get_or_init(|| {
        let named = std::env::var_os("RIFT_LIBCRYPTO").is_some_and(|path| !path.is_empty());
        if !named {
            #[cfg(target_vendor = "apple")]
            return Hasher::CommonCrypto;
            #[cfg(windows)]
            return Hasher::Cng;
        }
        openssl::library().map_or(Hasher::Own, Hasher::Openssl)
    })
}

/// SHA-256 (FIPS 180-4).
pub fn sha256(data: &[u8]) -> Digest {
    let made = match hasher() {
        #[cfg(target_vendor = "apple")]
        Hasher::CommonCrypto => apple::sha256(data),
        #[cfg(windows)]
        Hasher::Cng => windows::sha256(data),
        Hasher::Openssl(library) => library.sha256(data),
        Hasher::Own => None,
    };
    made.unwrap_or_else(|| own::sha256(data))
}

/// HMAC-SHA256 (RFC 2104).
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> Digest {
    let made = match hasher() {
        #[cfg(target_vendor = "apple")]
        Hasher::CommonCrypto => Some(apple::hmac_sha256(key, data)),
        #[cfg(windows)]
        Hasher::Cng => windows::hmac_sha256(key, data),
        Hasher::Openssl(library) => library.hmac_sha256(key, data),
        Hasher::Own => None,
    };
    made.unwrap_or_else(|| own::hmac_sha256(key, data))
}

/// The public key of an Ed25519 seed (RFC 8032).
pub fn ed25519_public_key(seed: &[u8; 32]) -> [u8; 32] {
    openssl::library()
        .and_then(|library| library.ed25519_public_key(seed))
        .unwrap_or_else(|| ed25519::public_key(seed))
}

/// The Ed25519 signature of the message.
pub fn ed25519_sign(seed: &[u8; 32], message: &[u8]) -> [u8; 64] {
    openssl::library()
        .and_then(|library| library.ed25519_sign(seed, message))
        .unwrap_or_else(|| ed25519::sign(seed, message))
}

/// Whether the signature is the key's for the message.
pub fn ed25519_verify(public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    openssl::library()
        .and_then(|library| library.ed25519_verify(public_key, message, signature))
        .unwrap_or_else(|| ed25519::verify(public_key, message, signature))
}

/// `sha256` as 64 lower-case hex digits.
pub fn sha256_hex(data: &[u8]) -> String {
    hex_of_digest(&sha256(data))
}

/// `digest` as 64 lower-case hex digits.
pub fn hex_of_digest(digest: &[u8; 32]) -> String {
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

/// The digest that `hex_of_digest` wrote as `hex`, or `None` for any other text.
pub fn digest_of_hex(hex: &str) -> Option<[u8; 32]> {
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let digits: &[u8; 64] = hex.as_bytes().try_into().ok()?;
    let mut digest = [0; 32];
    for (byte, pair) in digest.iter_mut().zip(digits.as_chunks::<2>().0) {
        let [high, low] = *pair;
        *byte = nibble(high)? << 4 | nibble(low)?;
    }
    Some(digest)
}

#[cfg(test)]
mod tests;

//! CNG, the cryptography of Windows, in `bcrypt.dll`.

use std::ffi::c_void;
use std::ptr::null_mut;

use super::Digest;

/// The handles of algorithms that need no opening, `BCRYPT_SHA256_ALG_HANDLE` and
/// `BCRYPT_HMAC_SHA256_ALG_HANDLE` of `bcrypt.h` (Windows 10 and later).
const SHA256: usize = 0x41;
const HMAC_SHA256: usize = 0xb1;

#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptCreateHash(
        algorithm: usize,
        hash: *mut *mut c_void,
        object: *mut u8,
        object_len: u32,
        secret: *const u8,
        secret_len: u32,
        flags: u32,
    ) -> i32;
    fn BCryptHashData(hash: *mut c_void, data: *const u8, len: u32, flags: u32) -> i32;
    fn BCryptFinishHash(hash: *mut c_void, out: *mut u8, len: u32, flags: u32) -> i32;
    fn BCryptDestroyHash(hash: *mut c_void) -> i32;
}

/// A hash of CNG, freed with this value.
struct Hash(*mut c_void);

impl Drop for Hash {
    fn drop(&mut self) {
        // SAFETY: `BCryptCreateHash` made the hash, and this is its one owner.
        unsafe { BCryptDestroyHash(self.0) };
    }
}

pub fn sha256(data: &[u8]) -> Option<Digest> {
    hash(SHA256, &[], data)
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> Option<Digest> {
    hash(HMAC_SHA256, key, data)
}

fn hash(algorithm: usize, secret: &[u8], data: &[u8]) -> Option<Digest> {
    let secret_len = u32::try_from(secret.len()).ok()?;
    let mut made = null_mut();
    // SAFETY: CNG allocates the object of the hash when it is given none, and reads the secret,
    // which is readable for its length, before it returns.
    let status = unsafe {
        BCryptCreateHash(
            algorithm,
            &mut made,
            null_mut(),
            0,
            secret.as_ptr(),
            secret_len,
            0,
        )
    };
    if status < 0 {
        return None;
    }
    let hash = Hash(made);
    for part in data.chunks(1 << 30) {
        // SAFETY: the hash is live, and the part is readable for its length.
        if unsafe { BCryptHashData(hash.0, part.as_ptr(), part.len() as u32, 0) } < 0 {
            return None;
        }
    }
    let mut out = Digest::default();
    // SAFETY: the hash is live, and the digest has the 32 bytes of `out`.
    let status = unsafe { BCryptFinishHash(hash.0, out.as_mut_ptr(), out.len() as u32, 0) };
    (status >= 0).then_some(out)
}

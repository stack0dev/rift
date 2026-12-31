//! CommonCrypto, a part of libSystem, which every program of macOS and iOS links.

use std::ffi::{c_int, c_void};
use std::mem::MaybeUninit;

use super::Digest;

/// `CC_SHA256_CTX`: `CC_LONG count[2], hash[8], wbuf[16]`.
#[repr(C)]
struct Sha256Context([u32; 26]);

const HMAC_SHA256: u32 = 2;

unsafe extern "C" {
    fn CC_SHA256_Init(context: *mut Sha256Context) -> c_int;
    fn CC_SHA256_Update(context: *mut Sha256Context, data: *const c_void, len: u32) -> c_int;
    fn CC_SHA256_Final(out: *mut u8, context: *mut Sha256Context) -> c_int;
    fn CCHmac(
        algorithm: u32,
        key: *const c_void,
        key_len: usize,
        data: *const c_void,
        data_len: usize,
        out: *mut c_void,
    );
}

pub fn sha256(data: &[u8]) -> Option<Digest> {
    let mut context = MaybeUninit::<Sha256Context>::uninit();
    let mut out = Digest::default();
    // SAFETY: `CC_SHA256_Init` writes the whole context before the others read it. A part is
    // readable for its length, which fits the `CC_LONG` of 32 bits, and the digest has the 32
    // bytes of `out`.
    let made = unsafe {
        CC_SHA256_Init(context.as_mut_ptr()) == 1
            && data.chunks(1 << 30).all(|part| {
                CC_SHA256_Update(
                    context.as_mut_ptr(),
                    part.as_ptr().cast(),
                    part.len() as u32,
                ) == 1
            })
            && CC_SHA256_Final(out.as_mut_ptr(), context.as_mut_ptr()) == 1
    };
    made.then_some(out)
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> Digest {
    let mut out = Digest::default();
    // SAFETY: `key` and `data` are readable for their lengths, and the code of the algorithm has
    // the 32 bytes of `out`.
    unsafe {
        CCHmac(
            HMAC_SHA256,
            key.as_ptr().cast(),
            key.len(),
            data.as_ptr().cast(),
            data.len(),
            out.as_mut_ptr().cast(),
        );
    }
    out
}

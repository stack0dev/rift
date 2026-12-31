//! The functions of libcrypto that `crypto` calls. Their types are those of OpenSSL 1.1, 3, and 4.
//! BoringSSL and aws-lc give the length of a key of `HMAC` the type `size_t` where OpenSSL has
//! `int`, so it is declared as `usize` here and never above `i32::MAX`, which both read alike.

use std::ffi::{c_char, c_int, c_uint, c_void};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use super::Digest;
use crate::dl;

/// `OPENSSL_INIT_NO_ATEXIT`: the library stays usable for a thread that runs while the process
/// ends.
const NO_ATEXIT: u64 = 0x0008_0000;

type Pkey = *mut c_void;
type Context = *mut c_void;

#[derive(Clone, Copy)]
pub struct Library {
    /// The algorithm SHA-256 of the library, which lives as long as the process.
    sha256: *const c_void,
    digest: unsafe extern "C" fn(
        *const c_void,
        usize,
        *mut u8,
        *mut c_uint,
        *const c_void,
        *mut c_void,
    ) -> c_int,
    hmac: unsafe extern "C" fn(
        *const c_void,
        *const c_void,
        usize,
        *const u8,
        usize,
        *mut u8,
        *mut c_uint,
    ) -> *mut u8,
    /// Not in every version of LibreSSL.
    ed25519: Option<Ed25519>,
}

// SAFETY: the functions may be called from any thread, and the algorithm is never written.
unsafe impl Send for Library {}
// SAFETY: as for `Send`.
unsafe impl Sync for Library {}

#[derive(Clone, Copy)]
struct Ed25519 {
    /// The number of the kind of key, which is not the same in OpenSSL and in BoringSSL.
    kind: c_int,
    private_key: unsafe extern "C" fn(c_int, *mut c_void, *const u8, usize) -> Pkey,
    public_key: unsafe extern "C" fn(c_int, *mut c_void, *const u8, usize) -> Pkey,
    raw_public_key: unsafe extern "C" fn(*const c_void, *mut u8, *mut usize) -> c_int,
    free_key: unsafe extern "C" fn(Pkey),
    new_context: unsafe extern "C" fn() -> Context,
    free_context: unsafe extern "C" fn(Context),
    sign_init: StartWithKey,
    sign: unsafe extern "C" fn(Context, *mut u8, *mut usize, *const u8, usize) -> c_int,
    verify_init: StartWithKey,
    verify: unsafe extern "C" fn(Context, *const u8, usize, *const u8, usize) -> c_int,
}

type StartWithKey =
    unsafe extern "C" fn(Context, *mut *mut c_void, *const c_void, *mut c_void, Pkey) -> c_int;

/// The library, loaded at the first call. None where the system has none.
pub fn library() -> Option<&'static Library> {
    static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
    LIBRARY.get_or_init(load).as_ref()
}

fn load() -> Option<Library> {
    let lib = dl::libcrypto()?;
    // SAFETY: each type is that of the C function, in every version that has it. The pointers
    // passed are null where the function allows it, or end in a NUL.
    unsafe {
        let init: Option<unsafe extern "C" fn(u64, *const c_void) -> c_int> =
            lib.function("OPENSSL_init_crypto");
        if let Some(init) = init {
            init(NO_ATEXIT, null());
        }
        // `EVP_sha256` finds its algorithm again for each digest in OpenSSL 3 and later.
        let fetch: Option<
            unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> *const c_void,
        > = lib.function("EVP_MD_fetch");
        let mut sha256 = fetch.map_or(null(), |fetch| {
            fetch(null_mut(), c"SHA256".as_ptr(), null())
        });
        if sha256.is_null() {
            let built_in: unsafe extern "C" fn() -> *const c_void = lib.function("EVP_sha256")?;
            sha256 = built_in();
        }
        if sha256.is_null() {
            return None;
        }
        Some(Library {
            sha256,
            digest: lib.function("EVP_Digest")?,
            hmac: lib.function("HMAC")?,
            ed25519: Ed25519::load(lib),
        })
    }
}

impl Library {
    pub fn sha256(&self, data: &[u8]) -> Option<Digest> {
        let mut out = Digest::default();
        let mut len = 0;
        // SAFETY: `data` is readable for its length, and a SHA-256 digest has the 32 bytes of
        // `out`.
        let made = unsafe {
            (self.digest)(
                data.as_ptr().cast(),
                data.len(),
                out.as_mut_ptr(),
                &mut len,
                self.sha256,
                null_mut(),
            )
        };
        (made == 1 && len == 32).then_some(out)
    }

    pub fn hmac_sha256(&self, key: &[u8], data: &[u8]) -> Option<Digest> {
        i32::try_from(key.len()).ok()?;
        let mut out = Digest::default();
        let mut len = 0;
        // SAFETY: `key` and `data` are readable for their lengths, the length of the key fits
        // an `int`, and the code has the 32 bytes of `out`.
        let made = unsafe {
            (self.hmac)(
                self.sha256,
                key.as_ptr().cast(),
                key.len(),
                data.as_ptr(),
                data.len(),
                out.as_mut_ptr(),
                &mut len,
            )
        };
        (!made.is_null() && len == 32).then_some(out)
    }

    pub fn ed25519_public_key(&self, seed: &[u8; 32]) -> Option<[u8; 32]> {
        let ed = self.ed25519?;
        let key = Key::private(ed, seed)?;
        let mut out = [0; 32];
        let mut len = out.len();
        // SAFETY: the key is live and `out` has `len` bytes.
        let made = unsafe { (ed.raw_public_key)(key.key, out.as_mut_ptr(), &mut len) };
        (made == 1 && len == out.len()).then_some(out)
    }

    pub fn ed25519_sign(&self, seed: &[u8; 32], message: &[u8]) -> Option<[u8; 64]> {
        let ed = self.ed25519?;
        let key = Key::private(ed, seed)?;
        let work = key.start(ed.sign_init)?;
        let mut out = [0; 64];
        let mut len = out.len();
        // SAFETY: the context was started with a live key, `out` has `len` bytes, and `message`
        // is readable for its length.
        let made = unsafe {
            (ed.sign)(
                work.context,
                out.as_mut_ptr(),
                &mut len,
                message.as_ptr(),
                message.len(),
            )
        };
        (made == 1 && len == out.len()).then_some(out)
    }

    /// Whether the signature is valid, or None when the library cannot say.
    pub fn ed25519_verify(
        &self,
        public_key: &[u8; 32],
        message: &[u8],
        signature: &[u8; 64],
    ) -> Option<bool> {
        let ed = self.ed25519?;
        let key = Key::public(ed, public_key)?;
        let work = key.start(ed.verify_init)?;
        // SAFETY: the context was started with a live key, and `signature` and `message` are
        // readable for their lengths.
        let answer = unsafe {
            (ed.verify)(
                work.context,
                signature.as_ptr(),
                signature.len(),
                message.as_ptr(),
                message.len(),
            )
        };
        match answer {
            1 => Some(true),
            0 => Some(false),
            _ => None,
        }
    }
}

impl Ed25519 {
    /// # Safety
    /// `lib` is libcrypto.
    unsafe fn load(lib: dl::Library) -> Option<Self> {
        // SAFETY: each type is that of the C function, and the name ends in a NUL.
        unsafe {
            let kind_of: unsafe extern "C" fn(*const c_char) -> c_int =
                lib.function("OBJ_sn2nid")?;
            let kind = kind_of(c"ED25519".as_ptr());
            if kind == 0 {
                return None;
            }
            Some(Self {
                kind,
                private_key: lib.function("EVP_PKEY_new_raw_private_key")?,
                public_key: lib.function("EVP_PKEY_new_raw_public_key")?,
                raw_public_key: lib.function("EVP_PKEY_get_raw_public_key")?,
                free_key: lib.function("EVP_PKEY_free")?,
                new_context: lib.function("EVP_MD_CTX_new")?,
                free_context: lib.function("EVP_MD_CTX_free")?,
                sign_init: lib.function("EVP_DigestSignInit")?,
                sign: lib.function("EVP_DigestSign")?,
                verify_init: lib.function("EVP_DigestVerifyInit")?,
                verify: lib.function("EVP_DigestVerify")?,
            })
        }
    }
}

/// A key of the library, freed with this value.
struct Key {
    ed: Ed25519,
    key: Pkey,
}

impl Key {
    fn private(ed: Ed25519, seed: &[u8; 32]) -> Option<Self> {
        // SAFETY: the function reads the 32 bytes of the seed and keeps a copy.
        let key = unsafe { (ed.private_key)(ed.kind, null_mut(), seed.as_ptr(), seed.len()) };
        (!key.is_null()).then_some(Self { ed, key })
    }

    fn public(ed: Ed25519, bytes: &[u8; 32]) -> Option<Self> {
        // SAFETY: the function reads the 32 bytes of the key and keeps a copy.
        let key = unsafe { (ed.public_key)(ed.kind, null_mut(), bytes.as_ptr(), bytes.len()) };
        (!key.is_null()).then_some(Self { ed, key })
    }

    /// A context in which `start` has set the key.
    fn start(&self, start: StartWithKey) -> Option<Work<'_>> {
        // SAFETY: the function has no arguments.
        let context = unsafe { (self.ed.new_context)() };
        if context.is_null() {
            return None;
        }
        let work = Work { key: self, context };
        // SAFETY: the context is new and the key is live. Ed25519 takes no digest and no
        // engine, and the place for the key's own context may be null.
        let started = unsafe { start(context, null_mut(), null(), null_mut(), self.key) };
        (started == 1).then_some(work)
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: `private` or `public` made the key, and this is its one owner.
        unsafe { (self.ed.free_key)(self.key) }
    }
}

/// A context of the library that signs or checks with the key, freed with this value.
struct Work<'a> {
    key: &'a Key,
    context: Context,
}

impl Drop for Work<'_> {
    fn drop(&mut self) {
        // SAFETY: `Key::start` made the context, and this is its one owner.
        unsafe { (self.key.ed.free_context)(self.context) }
    }
}

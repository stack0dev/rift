//! Libraries that are opened while the program runs, for `tls` and `crypto`. A library stays open
//! for the life of the process.

use std::ffi::{CString, c_void};
use std::sync::OnceLock;

/// An open library.
#[derive(Clone, Copy)]
pub struct Library(*mut c_void);

// SAFETY: a handle is only read by the loader, which any thread may call, and is never closed.
unsafe impl Send for Library {}
// SAFETY: as for `Send`.
unsafe impl Sync for Library {}

// The names of the libraries, the best first. Not `libssl.dylib` and `libcrypto.dylib` alone: they
// find libraries of macOS that end a program that loads them.

#[cfg(target_os = "macos")]
pub const LIBSSL: &[&str] = &[
    "/opt/homebrew/opt/openssl@4/lib/libssl.4.dylib",
    "/opt/homebrew/lib/libssl.4.dylib",
    "/opt/homebrew/opt/openssl@3/lib/libssl.3.dylib",
    "/opt/homebrew/opt/openssl/lib/libssl.dylib",
    "/opt/homebrew/lib/libssl.3.dylib",
    "/opt/homebrew/lib/libssl.dylib",
    "/usr/local/opt/openssl@4/lib/libssl.4.dylib",
    "/usr/local/lib/libssl.4.dylib",
    "/usr/local/opt/openssl@3/lib/libssl.3.dylib",
    "/usr/local/opt/openssl/lib/libssl.dylib",
    "/usr/local/lib/libssl.dylib",
    "libssl.4.dylib",
    "libssl.3.dylib",
];

#[cfg(all(unix, not(target_os = "macos")))]
pub const LIBSSL: &[&str] = &["libssl.so.4", "libssl.so.3", "libssl.so.1.1", "libssl.so"];

#[cfg(windows)]
pub const LIBSSL: &[&str] = &[
    "libssl-4-x64.dll",
    "libssl-3-x64.dll",
    "libssl-3.dll",
    "libssl-1_1-x64.dll",
    "libssl.dll",
];

#[cfg(target_os = "macos")]
const LIBCRYPTO_NAMES: &[&str] = &[
    "/opt/homebrew/opt/openssl@4/lib/libcrypto.4.dylib",
    "/opt/homebrew/lib/libcrypto.4.dylib",
    "/opt/homebrew/opt/openssl@3/lib/libcrypto.3.dylib",
    "/opt/homebrew/opt/openssl/lib/libcrypto.dylib",
    "/opt/homebrew/lib/libcrypto.3.dylib",
    "/opt/homebrew/lib/libcrypto.dylib",
    "/usr/local/opt/openssl@4/lib/libcrypto.4.dylib",
    "/usr/local/lib/libcrypto.4.dylib",
    "/usr/local/opt/openssl@3/lib/libcrypto.3.dylib",
    "/usr/local/opt/openssl/lib/libcrypto.dylib",
    "/usr/local/lib/libcrypto.dylib",
    "libcrypto.4.dylib",
    "libcrypto.3.dylib",
];

#[cfg(all(unix, not(target_os = "macos")))]
const LIBCRYPTO_NAMES: &[&str] = &[
    "libcrypto.so.4",
    "libcrypto.so.3",
    "libcrypto.so.1.1",
    "libcrypto.so",
];

#[cfg(windows)]
const LIBCRYPTO_NAMES: &[&str] = &[
    "libcrypto-4-x64.dll",
    "libcrypto-3-x64.dll",
    "libcrypto-3.dll",
    "libcrypto-1_1-x64.dll",
    "libcrypto.dll",
];

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn LoadLibraryA(lp_lib_file_name: *const i8) -> *mut c_void;
        pub fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const i8) -> *mut c_void;
    }
}

/// Opens the library that the variable names, or else the first of `names` that opens.
pub fn open(variable: &str, names: &[&str]) -> Option<Library> {
    let named = std::env::var(variable).ok().filter(|path| !path.is_empty());
    (named.as_deref().into_iter())
        .chain(names.iter().copied())
        .find_map(open_one)
}

/// The library libcrypto of the system, opened once.
pub fn libcrypto() -> Option<Library> {
    static LIBCRYPTO: OnceLock<Option<Library>> = OnceLock::new();
    *LIBCRYPTO.get_or_init(|| open("RIFT_LIBCRYPTO", LIBCRYPTO_NAMES))
}

fn open_one(path: &str) -> Option<Library> {
    let path = CString::new(path).ok()?;
    #[cfg(unix)]
    // SAFETY: `path` ends in a NUL. RTLD_LOCAL keeps the names of the library to itself.
    let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
    #[cfg(windows)]
    // SAFETY: `path` ends in a NUL.
    let handle = unsafe { win::LoadLibraryA(path.as_ptr()) };
    (!handle.is_null()).then_some(Library(handle))
}

impl Library {
    /// The function `name`.
    ///
    /// # Safety
    /// `T` is a function pointer of the type that the C function `name` has.
    pub unsafe fn function<T: Copy>(self, name: &str) -> Option<T> {
        const { assert!(size_of::<T>() == size_of::<*mut c_void>()) };
        let name = CString::new(name).ok()?;
        #[cfg(unix)]
        // SAFETY: the library is open and `name` ends in a NUL.
        let address = unsafe { libc::dlsym(self.0, name.as_ptr()) };
        #[cfg(windows)]
        // SAFETY: the library is open and `name` ends in a NUL.
        let address = unsafe { win::GetProcAddress(self.0, name.as_ptr()) };
        // SAFETY: the address is not null, `T` has the size of an address, and the caller
        // promises that it is the type of the function.
        (!address.is_null()).then(|| unsafe { std::mem::transmute_copy(&address) })
    }
}

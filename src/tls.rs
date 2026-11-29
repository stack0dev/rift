//! Dynamic OpenSSL TLS 1.2/1.3 support loaded lazily via `libc::dlopen`.
//!
//! Keeps Rift's single-dependency (`libc`) rule and avoids any build-time link dependency
//! on OpenSSL. A program that never calls `tls_*` never loads `libssl`.
//!
//! Each `TlsSession` owns one `SSL*` and one `SSL_CTX*` bound to a non-blocking socket fd
//! via `SSL_set_fd` (which sets `BIO_NOCLOSE`, so `SocketData` retains sole ownership of
//! closing the file descriptor). Every operation returns `TlsIo` without blocking; the
//! caller suspends on `Dir::Read` or `Dir::Write` in `crate::poller` and retries.

use std::ffi::{CStr, CString, c_char, c_int, c_long, c_ulong, c_void};
use std::net::IpAddr;
use std::sync::OnceLock;

use crate::value::Bytes;

const SSL_VERIFY_PEER: c_int = 1;
const SSL_FILETYPE_PEM: c_int = 1;
const SSL_CTRL_MODE: c_int = 33;
const SSL_CTRL_SET_TLSEXT_HOSTNAME: c_int = 55;
const TLSEXT_NAMETYPE_HOST_NAME: c_long = 0;
const SSL_MODE_ENABLE_PARTIAL_WRITE: c_long = 0x1;
const SSL_MODE_ACCEPT_MOVING_WRITE_BUFFER: c_long = 0x2;

const SSL_ERROR_WANT_READ: c_int = 2;
const SSL_ERROR_WANT_WRITE: c_int = 3;
const SSL_ERROR_SYSCALL: c_int = 5;
const SSL_ERROR_ZERO_RETURN: c_int = 6;

const X509_V_OK: c_long = 0;

/// Result of a non-blocking TLS operation.
pub enum TlsIo<T> {
    Done(T),
    /// Retry once the underlying descriptor is readable.
    WantRead,
    /// Retry once the underlying descriptor is writable.
    WantWrite,
    Failed(String),
}

struct OpenSsl {
    tls_client_method: unsafe extern "C" fn() -> *const c_void,
    tls_server_method: unsafe extern "C" fn() -> *const c_void,
    ssl_ctx_new: unsafe extern "C" fn(*const c_void) -> *mut c_void,
    ssl_ctx_free: unsafe extern "C" fn(*mut c_void),
    ssl_ctx_ctrl: unsafe extern "C" fn(*mut c_void, c_int, c_long, *mut c_void) -> c_long,
    ssl_ctx_set_verify: unsafe extern "C" fn(*mut c_void, c_int, *const c_void),
    ssl_ctx_set_default_verify_paths: unsafe extern "C" fn(*mut c_void) -> c_int,
    ssl_ctx_load_verify_locations:
        unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    ssl_ctx_use_certificate_chain_file: unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int,
    ssl_ctx_use_private_key_file: unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> c_int,
    ssl_ctx_check_private_key: unsafe extern "C" fn(*const c_void) -> c_int,
    ssl_new: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    ssl_free: unsafe extern "C" fn(*mut c_void),
    ssl_set_fd: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    ssl_ctrl: unsafe extern "C" fn(*mut c_void, c_int, c_long, *mut c_void) -> c_long,
    ssl_get0_param: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    x509_verify_param_set1_host:
        unsafe extern "C" fn(*mut c_void, *const c_char, libc::size_t) -> c_int,
    x509_verify_param_set1_ip_asc: unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int,
    ssl_get_verify_result: unsafe extern "C" fn(*const c_void) -> c_long,
    x509_verify_cert_error_string: unsafe extern "C" fn(c_long) -> *const c_char,
    ssl_connect: unsafe extern "C" fn(*mut c_void) -> c_int,
    ssl_accept: unsafe extern "C" fn(*mut c_void) -> c_int,
    ssl_read: unsafe extern "C" fn(*mut c_void, *mut c_void, c_int) -> c_int,
    ssl_write: unsafe extern "C" fn(*mut c_void, *const c_void, c_int) -> c_int,
    ssl_shutdown: unsafe extern "C" fn(*mut c_void) -> c_int,
    ssl_get_error: unsafe extern "C" fn(*const c_void, c_int) -> c_int,
    ssl_pending: unsafe extern "C" fn(*const c_void) -> c_int,
    err_get_error: unsafe extern "C" fn() -> c_ulong,
    err_clear_error: unsafe extern "C" fn(),
    err_error_string_n: unsafe extern "C" fn(c_ulong, *mut c_char, libc::size_t),
}

// SAFETY: Every field is a plain function pointer resolved from a process-lifetime
// shared library (`libssl`/`libcrypto`), safe to call from any thread.
unsafe impl Send for OpenSsl {}
// SAFETY: as for `Send`.
unsafe impl Sync for OpenSsl {}

static OPENSSL: OnceLock<Result<OpenSsl, String>> = OnceLock::new();

fn api() -> Result<&'static OpenSsl, String> {
    OPENSSL
        .get_or_init(load_openssl)
        .as_ref()
        .map_err(Clone::clone)
}

#[cfg(windows)]
mod win_dl {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn LoadLibraryA(lp_lib_file_name: *const i8) -> *mut c_void;
        pub fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const i8) -> *mut c_void;
    }
}

fn dlopen_first(candidates: &[String]) -> Option<*mut c_void> {
    for path in candidates {
        let Ok(c_path) = CString::new(path.as_str()) else {
            continue;
        };
        #[cfg(unix)]
        let handle = {
            // SAFETY: `c_path` is a valid NUL-terminated path; RTLD_LAZY | RTLD_LOCAL keeps
            // symbols isolated and the handle stays open for the lifetime of the process.
            unsafe { libc::dlopen(c_path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) }
        };
        #[cfg(windows)]
        let handle = {
            // SAFETY: `c_path` is a valid NUL-terminated path and the handle stays open for
            // the lifetime of the process.
            unsafe { win_dl::LoadLibraryA(c_path.as_ptr()) }
        };
        if !handle.is_null() {
            return Some(handle);
        }
    }
    None
}

/// Resolves a symbol from `primary`, falling back to `secondary` if given.
///
/// # Safety
/// `T` must be a function pointer type matching the actual C signature of `name` in OpenSSL.
unsafe fn sym<T: Copy>(
    primary: *mut c_void,
    secondary: Option<*mut c_void>,
    name: &str,
) -> Result<T, String> {
    let c_name = CString::new(name).map_err(|_| format!("invalid OpenSSL symbol `{name}`"))?;
    #[cfg(unix)]
    let mut ptr = {
        // SAFETY: `primary` is a valid open `dlopen` handle and `c_name` is NUL-terminated.
        unsafe { libc::dlsym(primary, c_name.as_ptr()) }
    };
    #[cfg(windows)]
    let mut ptr = {
        // SAFETY: `primary` is a valid open `HMODULE` and `c_name` is NUL-terminated.
        unsafe { win_dl::GetProcAddress(primary, c_name.as_ptr()) }
    };
    if ptr.is_null()
        && let Some(sec) = secondary
    {
        #[cfg(unix)]
        {
            // SAFETY: `sec` is a valid open `dlopen` handle and `c_name` is NUL-terminated.
            ptr = unsafe { libc::dlsym(sec, c_name.as_ptr()) };
        }
        #[cfg(windows)]
        {
            // SAFETY: `sec` is a valid open `HMODULE` and `c_name` is NUL-terminated.
            ptr = unsafe { win_dl::GetProcAddress(sec, c_name.as_ptr()) };
        }
    }
    if ptr.is_null() {
        return Err(format!("OpenSSL library is missing symbol `{name}`"));
    }
    // SAFETY: Caller guarantees `T` matches the function signature of `name`, and
    // `ptr` is non-null from the dynamic loader.
    Ok(unsafe { std::mem::transmute_copy(&ptr) })
}

fn load_openssl() -> Result<OpenSsl, String> {
    let mut ssl_candidates: Vec<String> = Vec::new();
    let mut crypto_candidates: Vec<String> = Vec::new();

    if let Ok(env_ssl) = std::env::var("RIFT_LIBSSL")
        && !env_ssl.is_empty()
    {
        ssl_candidates.push(env_ssl);
    }
    if let Ok(env_crypto) = std::env::var("RIFT_LIBCRYPTO")
        && !env_crypto.is_empty()
    {
        crypto_candidates.push(env_crypto);
    }

    #[cfg(target_os = "macos")]
    {
        ssl_candidates.extend(
            [
                "/opt/homebrew/opt/openssl@3/lib/libssl.3.dylib",
                "/opt/homebrew/opt/openssl/lib/libssl.dylib",
                "/opt/homebrew/lib/libssl.3.dylib",
                "/opt/homebrew/lib/libssl.4.dylib",
                "/opt/homebrew/lib/libssl.dylib",
                "/usr/local/opt/openssl@3/lib/libssl.3.dylib",
                "/usr/local/opt/openssl/lib/libssl.dylib",
                "/usr/local/lib/libssl.dylib",
                "libssl.3.dylib",
                "libssl.4.dylib",
                "libssl.dylib",
            ]
            .into_iter()
            .map(String::from),
        );
        crypto_candidates.extend(
            [
                "/opt/homebrew/opt/openssl@3/lib/libcrypto.3.dylib",
                "/opt/homebrew/opt/openssl/lib/libcrypto.dylib",
                "/opt/homebrew/lib/libcrypto.3.dylib",
                "/opt/homebrew/lib/libcrypto.4.dylib",
                "/opt/homebrew/lib/libcrypto.dylib",
                "/usr/local/opt/openssl@3/lib/libcrypto.3.dylib",
                "/usr/local/opt/openssl/lib/libcrypto.dylib",
                "/usr/local/lib/libcrypto.dylib",
                "libcrypto.3.dylib",
                "libcrypto.4.dylib",
                "libcrypto.dylib",
            ]
            .into_iter()
            .map(String::from),
        );
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        ssl_candidates.extend(
            ["libssl.so.3", "libssl.so.1.1", "libssl.so"]
                .into_iter()
                .map(String::from),
        );
        crypto_candidates.extend(
            ["libcrypto.so.3", "libcrypto.so.1.1", "libcrypto.so"]
                .into_iter()
                .map(String::from),
        );
    }

    #[cfg(windows)]
    {
        ssl_candidates.extend(
            [
                "libssl-3-x64.dll",
                "libssl-3.dll",
                "libssl-1_1-x64.dll",
                "libssl.dll",
            ]
            .into_iter()
            .map(String::from),
        );
        crypto_candidates.extend(
            [
                "libcrypto-3-x64.dll",
                "libcrypto-3.dll",
                "libcrypto-1_1-x64.dll",
                "libcrypto.dll",
            ]
            .into_iter()
            .map(String::from),
        );
    }

    let ssl_h = dlopen_first(&ssl_candidates).ok_or_else(|| {
        "TLS requires OpenSSL (libssl); install OpenSSL or set RIFT_LIBSSL".to_string()
    })?;
    let crypto_h = dlopen_first(&crypto_candidates);

    // SAFETY: Every signature below matches the stable OpenSSL 1.1.1 / 3.x / 4.x C ABI.
    unsafe {
        Ok(OpenSsl {
            tls_client_method: sym(ssl_h, None, "TLS_client_method")?,
            tls_server_method: sym(ssl_h, None, "TLS_server_method")?,
            ssl_ctx_new: sym(ssl_h, None, "SSL_CTX_new")?,
            ssl_ctx_free: sym(ssl_h, None, "SSL_CTX_free")?,
            ssl_ctx_ctrl: sym(ssl_h, None, "SSL_CTX_ctrl")?,
            ssl_ctx_set_verify: sym(ssl_h, None, "SSL_CTX_set_verify")?,
            ssl_ctx_set_default_verify_paths: sym(ssl_h, None, "SSL_CTX_set_default_verify_paths")?,
            ssl_ctx_load_verify_locations: sym(ssl_h, None, "SSL_CTX_load_verify_locations")?,
            ssl_ctx_use_certificate_chain_file: sym(
                ssl_h,
                None,
                "SSL_CTX_use_certificate_chain_file",
            )?,
            ssl_ctx_use_private_key_file: sym(ssl_h, None, "SSL_CTX_use_PrivateKey_file")?,
            ssl_ctx_check_private_key: sym(ssl_h, None, "SSL_CTX_check_private_key")?,
            ssl_new: sym(ssl_h, None, "SSL_new")?,
            ssl_free: sym(ssl_h, None, "SSL_free")?,
            ssl_set_fd: sym(ssl_h, None, "SSL_set_fd")?,
            ssl_ctrl: sym(ssl_h, None, "SSL_ctrl")?,
            ssl_get0_param: sym(ssl_h, None, "SSL_get0_param")?,
            x509_verify_param_set1_host: sym(ssl_h, crypto_h, "X509_VERIFY_PARAM_set1_host")?,
            x509_verify_param_set1_ip_asc: sym(ssl_h, crypto_h, "X509_VERIFY_PARAM_set1_ip_asc")?,
            ssl_get_verify_result: sym(ssl_h, None, "SSL_get_verify_result")?,
            x509_verify_cert_error_string: sym(ssl_h, crypto_h, "X509_verify_cert_error_string")?,
            ssl_connect: sym(ssl_h, None, "SSL_connect")?,
            ssl_accept: sym(ssl_h, None, "SSL_accept")?,
            ssl_read: sym(ssl_h, None, "SSL_read")?,
            ssl_write: sym(ssl_h, None, "SSL_write")?,
            ssl_shutdown: sym(ssl_h, None, "SSL_shutdown")?,
            ssl_get_error: sym(ssl_h, None, "SSL_get_error")?,
            ssl_pending: sym(ssl_h, None, "SSL_pending")?,
            err_get_error: sym(ssl_h, crypto_h, "ERR_get_error")?,
            err_clear_error: sym(ssl_h, crypto_h, "ERR_clear_error")?,
            err_error_string_n: sym(ssl_h, crypto_h, "ERR_error_string_n")?,
        })
    }
}

fn openssl_error(api: &OpenSsl, fallback: &str) -> String {
    let mut last = 0;
    loop {
        // SAFETY: `ERR_get_error` reads the thread-local OpenSSL error queue.
        let code = unsafe { (api.err_get_error)() };
        if code == 0 {
            break;
        }
        last = code;
    }
    if last == 0 {
        return fallback.to_string();
    }
    let mut buf = [0u8; 256];
    // SAFETY: `buf` is valid for 256 bytes and `ERR_error_string_n` always NUL-terminates.
    unsafe {
        (api.err_error_string_n)(last, buf.as_mut_ptr().cast(), buf.len());
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn clear_errors(api: &OpenSsl) {
    // SAFETY: Clears the thread-local OpenSSL error queue.
    unsafe { (api.err_clear_error)() };
}

/// An active OpenSSL session attached to a non-blocking socket descriptor.
pub struct TlsSession {
    api: &'static OpenSsl,
    ctx: *mut c_void,
    ssl: *mut c_void,
}

// SAFETY: `TlsSession` is exclusively accessed while holding the enclosing `Mutex`,
// and OpenSSL `SSL`/`SSL_CTX` objects may migrate across threads when not used concurrently.
unsafe impl Send for TlsSession {}

impl Drop for TlsSession {
    fn drop(&mut self) {
        // SAFETY: `ssl` and `ctx` were allocated by `SSL_new` and `SSL_CTX_new`,
        // are uniquely owned by this `TlsSession`, and `SSL_free` must precede `SSL_CTX_free`.
        // `SSL_set_fd` uses `BIO_NOCLOSE`, so the underlying fd is not closed here.
        unsafe {
            if !self.ssl.is_null() {
                (self.api.ssl_free)(self.ssl);
            }
            if !self.ctx.is_null() {
                (self.api.ssl_ctx_free)(self.ctx);
            }
        }
    }
}

impl TlsSession {
    /// Creates a client TLS session bound to non-blocking `fd`, verifying the peer
    /// certificate against system roots (or `ca_file` when provided) and `server_name`.
    pub fn client(
        fd: crate::poller::RawSock,
        server_name: &str,
        ca_file: Option<&str>,
    ) -> Result<TlsSession, String> {
        let api = api()?;
        clear_errors(api);
        // SAFETY: `TLS_client_method` returns a static method descriptor for `SSL_CTX_new`.
        let ctx = unsafe { (api.ssl_ctx_new)((api.tls_client_method)()) };
        if ctx.is_null() {
            return Err(openssl_error(api, "failed to create TLS client context"));
        }
        let mut session = TlsSession {
            api,
            ctx,
            ssl: std::ptr::null_mut(),
        };
        // SAFETY: `ctx` is a valid non-null `SSL_CTX*`.
        unsafe {
            (api.ssl_ctx_ctrl)(
                ctx,
                SSL_CTRL_MODE,
                SSL_MODE_ENABLE_PARTIAL_WRITE | SSL_MODE_ACCEPT_MOVING_WRITE_BUFFER,
                std::ptr::null_mut(),
            );
            (api.ssl_ctx_set_verify)(ctx, SSL_VERIFY_PEER, std::ptr::null());
        }
        match ca_file {
            Some(path) => {
                let c_path = CString::new(path)
                    .map_err(|_| format!("CA path `{path}` contains a NUL byte"))?;
                // SAFETY: `ctx` is valid and `c_path` is NUL-terminated.
                let ok = unsafe {
                    (api.ssl_ctx_load_verify_locations)(ctx, c_path.as_ptr(), std::ptr::null())
                };
                if ok != 1 {
                    return Err(format!(
                        "cannot load CA file `{path}`: {}",
                        openssl_error(api, "invalid CA bundle")
                    ));
                }
            }
            None => {
                // SAFETY: `ctx` is valid.
                let ok = unsafe { (api.ssl_ctx_set_default_verify_paths)(ctx) };
                if ok != 1 {
                    return Err(format!(
                        "cannot load system CA certificates: {}",
                        openssl_error(api, "missing default verify paths")
                    ));
                }
            }
        }
        // SAFETY: `ctx` is valid and configured.
        let ssl = unsafe { (api.ssl_new)(ctx) };
        if ssl.is_null() {
            return Err(openssl_error(api, "failed to create TLS client session"));
        }
        session.ssl = ssl;

        if server_name.is_empty() {
            return Err("TLS server name cannot be empty".into());
        }
        let c_host = CString::new(server_name)
            .map_err(|_| format!("TLS server name `{server_name}` contains a NUL byte"))?;
        // SAFETY: `ssl` is valid and `SSL_get0_param` returns its owned `X509_VERIFY_PARAM*`.
        let param = unsafe { (api.ssl_get0_param)(ssl) };
        if param.is_null() {
            return Err("failed to obtain TLS verification parameters".into());
        }
        if server_name.parse::<IpAddr>().is_ok() {
            // SAFETY: `param` is valid and `c_host` is a NUL-terminated IP literal.
            let ok = unsafe { (api.x509_verify_param_set1_ip_asc)(param, c_host.as_ptr()) };
            if ok != 1 {
                return Err(format!(
                    "invalid TLS IP `{server_name}`: {}",
                    openssl_error(api, "failed to set IP verification")
                ));
            }
        } else {
            // RFC 6066: send SNI only for DNS hostnames, not IP literals.
            // SAFETY: `ssl` is valid and `c_host` is NUL-terminated; OpenSSL copies the name.
            let sni_ok = unsafe {
                (api.ssl_ctrl)(
                    ssl,
                    SSL_CTRL_SET_TLSEXT_HOSTNAME,
                    TLSEXT_NAMETYPE_HOST_NAME,
                    c_host.as_ptr().cast_mut().cast(),
                )
            };
            if sni_ok != 1 {
                return Err(format!(
                    "failed to set TLS SNI `{server_name}`: {}",
                    openssl_error(api, "SNI error")
                ));
            }
            // SAFETY: `param` is valid and `c_host` is valid for `server_name.len()` bytes.
            let host_ok = unsafe {
                (api.x509_verify_param_set1_host)(param, c_host.as_ptr(), server_name.len())
            };
            if host_ok != 1 {
                return Err(format!(
                    "invalid TLS server name `{server_name}`: {}",
                    openssl_error(api, "failed to set hostname verification")
                ));
            }
        }

        // SAFETY: `ssl` is valid and `fd` is an open non-blocking TCP socket descriptor.
        if unsafe { (api.ssl_set_fd)(ssl, fd as c_int) } != 1 {
            return Err(openssl_error(api, "failed to attach socket to TLS session"));
        }
        Ok(session)
    }

    /// Creates a server TLS session bound to non-blocking `fd`, loading PEM certificate
    /// chain `cert_file` and PEM private key `key_file`.
    pub fn server(
        fd: crate::poller::RawSock,
        cert_file: &str,
        key_file: &str,
    ) -> Result<TlsSession, String> {
        let api = api()?;
        clear_errors(api);
        // SAFETY: `TLS_server_method` returns a static method descriptor for `SSL_CTX_new`.
        let ctx = unsafe { (api.ssl_ctx_new)((api.tls_server_method)()) };
        if ctx.is_null() {
            return Err(openssl_error(api, "failed to create TLS server context"));
        }
        let mut session = TlsSession {
            api,
            ctx,
            ssl: std::ptr::null_mut(),
        };
        // SAFETY: `ctx` is valid.
        unsafe {
            (api.ssl_ctx_ctrl)(
                ctx,
                SSL_CTRL_MODE,
                SSL_MODE_ENABLE_PARTIAL_WRITE | SSL_MODE_ACCEPT_MOVING_WRITE_BUFFER,
                std::ptr::null_mut(),
            );
        }
        let c_cert = CString::new(cert_file)
            .map_err(|_| format!("certificate path `{cert_file}` contains a NUL byte"))?;
        // SAFETY: `ctx` is valid and `c_cert` is NUL-terminated.
        if unsafe { (api.ssl_ctx_use_certificate_chain_file)(ctx, c_cert.as_ptr()) } != 1 {
            return Err(format!(
                "cannot load TLS certificate `{cert_file}`: {}",
                openssl_error(api, "invalid certificate")
            ));
        }
        let c_key = CString::new(key_file)
            .map_err(|_| format!("private key path `{key_file}` contains a NUL byte"))?;
        // SAFETY: `ctx` is valid and `c_key` is NUL-terminated.
        if unsafe { (api.ssl_ctx_use_private_key_file)(ctx, c_key.as_ptr(), SSL_FILETYPE_PEM) } != 1
        {
            return Err(format!(
                "cannot load TLS private key `{key_file}`: {}",
                openssl_error(api, "invalid private key")
            ));
        }
        // SAFETY: `ctx` is valid and has both cert and key loaded.
        if unsafe { (api.ssl_ctx_check_private_key)(ctx) } != 1 {
            return Err(format!(
                "TLS private key `{key_file}` does not match certificate `{cert_file}`: {}",
                openssl_error(api, "key mismatch")
            ));
        }
        // SAFETY: `ctx` is valid.
        let ssl = unsafe { (api.ssl_new)(ctx) };
        if ssl.is_null() {
            return Err(openssl_error(api, "failed to create TLS server session"));
        }
        session.ssl = ssl;
        // SAFETY: `ssl` is valid and `fd` is an open non-blocking TCP socket descriptor.
        if unsafe { (api.ssl_set_fd)(ssl, fd as c_int) } != 1 {
            return Err(openssl_error(api, "failed to attach socket to TLS session"));
        }
        Ok(session)
    }

    /// Drives one non-blocking step of the client handshake (`SSL_connect`).
    pub fn handshake_client(&mut self) -> TlsIo<()> {
        clear_errors(self.api);
        // SAFETY: `self.ssl` is a valid client `SSL*` with an attached non-blocking fd.
        let ret = unsafe { (self.api.ssl_connect)(self.ssl) };
        if ret == 1 {
            return TlsIo::Done(());
        }
        self.classify_error(ret, "TLS client handshake failed")
    }

    /// Drives one non-blocking step of the server handshake (`SSL_accept`).
    pub fn handshake_server(&mut self) -> TlsIo<()> {
        clear_errors(self.api);
        // SAFETY: `self.ssl` is a valid server `SSL*` with an attached non-blocking fd.
        let ret = unsafe { (self.api.ssl_accept)(self.ssl) };
        if ret == 1 {
            return TlsIo::Done(());
        }
        self.classify_error(ret, "TLS server handshake failed")
    }

    /// Whether decrypted application bytes are already buffered inside OpenSSL.
    pub fn has_pending(&self) -> bool {
        // SAFETY: `self.ssl` is valid.
        unsafe { (self.api.ssl_pending)(self.ssl) > 0 }
    }

    /// Reads up to `want` decrypted bytes (at most `i32::MAX`) without blocking.
    /// Returns empty `Bytes` on clean TLS close (`SSL_ERROR_ZERO_RETURN` or EOF).
    #[inline(never)]
    pub fn read(&mut self, max: usize) -> TlsIo<Bytes> {
        thread_local! {
            static BUFFER: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        let want = max.min(crate::net::MOST_READ);
        BUFFER.with_borrow_mut(|buf| {
            if buf.len() < want {
                buf.resize(crate::net::MOST_READ, 0);
            }
            clear_errors(self.api);
            // SAFETY: `self.ssl` is valid and `buf` has room for `want` bytes.
            let ret =
                unsafe { (self.api.ssl_read)(self.ssl, buf.as_mut_ptr().cast(), want as c_int) };
            if ret > 0 {
                return TlsIo::Done(Bytes::from_slice(&buf[..ret as usize]));
            }
            // SAFETY: `self.ssl` is valid and `ret <= 0` came directly from `SSL_read`.
            let err = unsafe { (self.api.ssl_get_error)(self.ssl, ret) };
            match err {
                SSL_ERROR_ZERO_RETURN => TlsIo::Done(Bytes::new()),
                SSL_ERROR_WANT_READ => TlsIo::WantRead,
                SSL_ERROR_WANT_WRITE => TlsIo::WantWrite,
                SSL_ERROR_SYSCALL if ret == 0 => TlsIo::Done(Bytes::new()),
                _ => self.format_err(err, "TLS read failed"),
            }
        })
    }

    /// Writes a chunk of `data` without blocking, returning the number of bytes written.
    pub fn write(&mut self, data: &[u8]) -> TlsIo<usize> {
        if data.is_empty() {
            return TlsIo::Done(0);
        }
        let chunk = data.len().min(i32::MAX as usize);
        clear_errors(self.api);
        // SAFETY: `self.ssl` is valid and `data` has at least `chunk` readable bytes.
        let ret = unsafe { (self.api.ssl_write)(self.ssl, data.as_ptr().cast(), chunk as c_int) };
        if ret > 0 {
            return TlsIo::Done(ret as usize);
        }
        self.classify_error(ret, "TLS write failed")
    }

    /// Best-effort non-blocking TLS close_notify alert before half-closing or closing.
    pub fn shutdown_best_effort(&mut self) {
        clear_errors(self.api);
        // SAFETY: `self.ssl` is valid.
        unsafe {
            (self.api.ssl_shutdown)(self.ssl);
        }
    }

    fn classify_error<T>(&self, ret: c_int, fallback: &str) -> TlsIo<T> {
        // SAFETY: `self.ssl` is valid and `ret <= 0` came from the immediately preceding SSL call.
        let err = unsafe { (self.api.ssl_get_error)(self.ssl, ret) };
        match err {
            SSL_ERROR_WANT_READ => TlsIo::WantRead,
            SSL_ERROR_WANT_WRITE => TlsIo::WantWrite,
            _ => self.format_err(err, fallback),
        }
    }

    fn format_err<T>(&self, err: c_int, fallback: &str) -> TlsIo<T> {
        // Include specific certificate verification failure when present.
        // SAFETY: `self.ssl` is valid.
        let verify = unsafe { (self.api.ssl_get_verify_result)(self.ssl) };
        if verify != X509_V_OK {
            // SAFETY: `X509_verify_cert_error_string` returns a static NUL-terminated string.
            let ptr = unsafe { (self.api.x509_verify_cert_error_string)(verify) };
            if !ptr.is_null() {
                // SAFETY: `ptr` is a static C string owned by OpenSSL.
                let reason = unsafe { CStr::from_ptr(ptr) }.to_string_lossy();
                return TlsIo::Failed(format!("TLS certificate verification failed: {reason}"));
            }
        }
        if err == SSL_ERROR_SYSCALL {
            let os = std::io::Error::last_os_error();
            if os.raw_os_error().unwrap_or(0) != 0 {
                let full = os.to_string();
                let clean = match full.rfind(" (os error ") {
                    Some(i) => full[..i].to_string(),
                    None => full,
                };
                return TlsIo::Failed(clean);
            }
        }
        TlsIo::Failed(openssl_error(self.api, fallback))
    }
}

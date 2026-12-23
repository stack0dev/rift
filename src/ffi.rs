//! C Foreign Function Interface (`extern "C"`).
//!
//! Resolves native C symbols via `libc::dlopen` / `libc::dlsym` and invokes them using
//! the platform C calling convention (AAPCS64 on arm64, System V AMD64 on x86_64).
//!
//! Supported boundary types (v1):
//! - Parameters: `I64`, `I32`, `U8`, `U32`, `U64`, `F64`, `Bool`, `Text` (NUL-terminated
//!   UTF-8 `const char*`), `Bytes` (`const uint8_t*` data pointer).
//! - Return types: `Unit`, `I64`, `I32`, `U8`, `U32`, `U64`, `F64`, `Bool`, `Text`
//!   (non-NULL `const char*` copied to owned `Text`), `Option<Text>` (NULL -> `None`,
//!   non-NULL -> `Some(Text)`).
//!
//! Limits: up to 6 integer/pointer arguments and 8 `F64` arguments (non-variadic),
//! matching the register-only calling convention on both arm64 and x86_64 so no stack
//! arguments are required. Every call goes through `Host::begin_ffi`, so `--record` and
//! `--replay` record and replay C FFI results deterministically without re-executing C.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::sync::{Mutex, OnceLock};

use crate::check::{IntKind, Ty};
use crate::value::Value;

/// Maximum integer/pointer parameters passed in registers on both arm64 and x86_64 SysV.
pub const MAX_INT_ARGS: usize = 6;
/// Maximum `F64` parameters passed in FP registers on both arm64 and x86_64 SysV.
pub const MAX_FLOAT_ARGS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CType {
    I64,
    I32,
    U8,
    U32,
    U64,
    F64,
    Bool,
    Text,
    Bytes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CRet {
    Unit,
    I64,
    I32,
    U8,
    U32,
    U64,
    F64,
    Bool,
    Text,
    OptionText,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallSpec {
    pub lib: Box<str>,
    pub symbol: Box<str>,
    pub params: Vec<CType>,
    pub ret: CRet,
}

impl CType {
    pub fn is_float(self) -> bool {
        matches!(self, CType::F64)
    }
}

/// Maps a Rift parameter type to a supported C FFI parameter type.
pub fn c_param_type(ty: &Ty) -> Option<CType> {
    match ty {
        Ty::Int(IntKind::I64) => Some(CType::I64),
        Ty::Int(IntKind::I32) => Some(CType::I32),
        Ty::Int(IntKind::U8) => Some(CType::U8),
        Ty::Int(IntKind::U32) => Some(CType::U32),
        Ty::Int(IntKind::U64) => Some(CType::U64),
        Ty::F64 => Some(CType::F64),
        Ty::Bool => Some(CType::Bool),
        Ty::Text => Some(CType::Text),
        Ty::Bytes => Some(CType::Bytes),
        _ => None,
    }
}

/// Maps a Rift return type to a supported C FFI return type.
pub fn c_ret_type(ty: &Ty) -> Option<CRet> {
    match ty {
        Ty::Unit => Some(CRet::Unit),
        Ty::Int(IntKind::I64) => Some(CRet::I64),
        Ty::Int(IntKind::I32) => Some(CRet::I32),
        Ty::Int(IntKind::U8) => Some(CRet::U8),
        Ty::Int(IntKind::U32) => Some(CRet::U32),
        Ty::Int(IntKind::U64) => Some(CRet::U64),
        Ty::F64 => Some(CRet::F64),
        Ty::Bool => Some(CRet::Bool),
        Ty::Text => Some(CRet::Text),
        Ty::Option(inner) if matches!(inner.as_ref(), Ty::Text) => Some(CRet::OptionText),
        _ => None,
    }
}

/// Trace effect name for a C FFI call, e.g. `ffi:libm:sin`.
pub fn effect_name(lib: &str, symbol: &str) -> String {
    format!("ffi:{lib}:{symbol}")
}

#[derive(Default)]
struct Cache {
    /// Library name -> `dlopen` handle (`0` stands for `RTLD_DEFAULT`).
    libs: HashMap<String, usize>,
    /// `(lib, symbol)` -> resolved function pointer address.
    syms: HashMap<(String, String), usize>,
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Cache::default()))
}

#[cfg(unix)]
fn last_dlerror() -> String {
    // SAFETY: `dlerror` returns either NULL or a valid NUL-terminated error string owned
    // by the dynamic linker until the next dl* call on this thread; we copy it immediately.
    let ptr = unsafe { libc::dlerror() };
    if ptr.is_null() {
        "unknown dynamic linker error".into()
    } else {
        // SAFETY: `ptr` is non-null and NUL-terminated per POSIX `dlerror`.
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

#[cfg(unix)]
fn open_lib(lib: &str) -> Result<*mut libc::c_void, String> {
    if lib.is_empty() || lib == "libc" || lib == "libm" {
        return Ok(libc::RTLD_DEFAULT);
    }
    let mut candidates = vec![lib.to_string()];
    if !lib.contains('/') && !lib.contains('.') {
        #[cfg(target_os = "macos")]
        candidates.push(format!("{lib}.dylib"));
        #[cfg(not(target_os = "macos"))]
        candidates.push(format!("{lib}.so"));
    }
    let mut last_err = String::new();
    for cand in &candidates {
        let c_path = CString::new(cand.as_str())
            .map_err(|_| format!("library name `{lib}` contains an interior NUL byte"))?;
        // SAFETY: `c_path` is a valid NUL-terminated C string; `RTLD_LAZY | RTLD_LOCAL`
        // opens the shared library without polluting the global symbol namespace.
        let handle = unsafe { libc::dlopen(c_path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
        if !handle.is_null() {
            return Ok(handle);
        }
        last_err = last_dlerror();
    }
    Err(format!("cannot load C library `{lib}`: {last_err}"))
}

#[cfg(windows)]
mod win_dl {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn LoadLibraryA(lp_lib_file_name: *const i8) -> *mut c_void;
        pub fn GetModuleHandleA(lp_module_name: *const i8) -> *mut c_void;
        pub fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const i8) -> *mut c_void;
    }
}

#[cfg(windows)]
fn open_lib(lib: &str) -> Result<*mut libc::c_void, String> {
    if lib.is_empty() {
        // SAFETY: Passing NULL to `GetModuleHandleA` returns the current process module handle.
        let h = unsafe { win_dl::GetModuleHandleA(std::ptr::null()) };
        if h.is_null() {
            return Err(format!(
                "cannot open current module handle: {}",
                std::io::Error::last_os_error()
            ));
        }
        return Ok(h);
    }
    let mut candidates = Vec::new();
    if lib == "libc" || lib == "libm" {
        candidates.push("ucrtbase.dll".to_string());
        candidates.push("msvcrt.dll".to_string());
    } else {
        candidates.push(lib.to_string());
        if !lib.contains('/') && !lib.contains('\\') && !lib.contains('.') {
            candidates.push(format!("{lib}.dll"));
        }
    }
    let mut last_err = String::new();
    for cand in &candidates {
        let c_path = CString::new(cand.as_str())
            .map_err(|_| format!("library name `{lib}` contains an interior NUL byte"))?;
        // SAFETY: `c_path` is a valid NUL-terminated C string; handle stays open for process lifetime.
        let handle = unsafe { win_dl::LoadLibraryA(c_path.as_ptr()) };
        if !handle.is_null() {
            return Ok(handle);
        }
        last_err = std::io::Error::last_os_error().to_string();
    }
    Err(format!("cannot load C library `{lib}`: {last_err}"))
}

fn resolve_symbol(lib: &str, symbol: &str) -> Result<usize, String> {
    let mut guard = cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let key = (lib.to_string(), symbol.to_string());
    if let Some(&addr) = guard.syms.get(&key) {
        return Ok(addr);
    }
    #[cfg(unix)]
    let handle = if let Some(&h) = guard.libs.get(lib) {
        if h == 0 {
            libc::RTLD_DEFAULT
        } else {
            h as *mut libc::c_void
        }
    } else {
        let h = open_lib(lib)?;
        let stored = if h == libc::RTLD_DEFAULT {
            0
        } else {
            h as usize
        };
        guard.libs.insert(lib.to_string(), stored);
        h
    };
    #[cfg(windows)]
    let handle = if let Some(&h) = guard.libs.get(lib) {
        h as *mut libc::c_void
    } else {
        let h = open_lib(lib)?;
        guard.libs.insert(lib.to_string(), h as usize);
        h
    };
    let c_sym = CString::new(symbol)
        .map_err(|_| format!("C symbol `{symbol}` contains an interior NUL byte"))?;
    #[cfg(unix)]
    let ptr = {
        // SAFETY: `handle` is either `RTLD_DEFAULT` or a live `dlopen` handle kept open for
        // the lifetime of the process, and `c_sym` is a valid NUL-terminated C string.
        unsafe { libc::dlsym(handle, c_sym.as_ptr()) }
    };
    #[cfg(windows)]
    let ptr = {
        // SAFETY: `handle` is a live `HMODULE` kept open for the lifetime of the process,
        // and `c_sym` is a valid NUL-terminated C string.
        unsafe { win_dl::GetProcAddress(handle, c_sym.as_ptr()) }
    };
    if ptr.is_null() {
        #[cfg(unix)]
        let err = last_dlerror();
        #[cfg(windows)]
        let err = std::io::Error::last_os_error().to_string();
        return Err(format!("cannot find C symbol `{symbol}` in `{lib}`: {err}"));
    }
    let addr = ptr as usize;
    guard.syms.insert(key, addr);
    Ok(addr)
}

/// Calls the C function described by `spec` with Rift `args`.
pub fn call(spec: &CallSpec, args: &[Value]) -> Result<Value, String> {
    if args.len() != spec.params.len() {
        return Err(format!(
            "C function `{}` expects {} argument(s), got {}",
            spec.symbol,
            spec.params.len(),
            args.len()
        ));
    }
    let addr = resolve_symbol(&spec.lib, &spec.symbol)?;

    let mut i_args = [0u64; MAX_INT_ARGS];
    let mut f_args = [0.0f64; MAX_FLOAT_ARGS];
    let mut i_len = 0usize;
    let mut f_len = 0usize;
    // Keeps NUL-terminated C string buffers alive across the foreign call.
    let mut owned_cstrings: Vec<CString> = Vec::new();

    for (ty, val) in spec.params.iter().zip(args.iter()) {
        if ty.is_float() {
            if f_len >= MAX_FLOAT_ARGS {
                return Err(format!(
                    "C function `{}` exceeds the {MAX_FLOAT_ARGS} floating-point argument limit",
                    spec.symbol
                ));
            }
            f_args[f_len] = val.as_f64();
            f_len += 1;
        } else {
            if i_len >= MAX_INT_ARGS {
                return Err(format!(
                    "C function `{}` exceeds the {MAX_INT_ARGS} integer/pointer argument limit",
                    spec.symbol
                ));
            }
            let word = match ty {
                CType::I64 | CType::U64 => val.as_int() as u64,
                CType::I32 => (val.as_int() as i32 as i64) as u64,
                CType::U32 => (val.as_int() as u32) as u64,
                CType::U8 => (val.as_int() as u8) as u64,
                CType::Bool => u64::from(val.as_bool()),
                CType::Text => {
                    let s = val.as_text();
                    let cs = CString::new(s).map_err(|_| {
                        format!(
                            "cannot pass Text containing a NUL byte to C function `{}`",
                            spec.symbol
                        )
                    })?;
                    let ptr = cs.as_ptr() as usize as u64;
                    owned_cstrings.push(cs);
                    ptr
                }
                CType::Bytes => val.as_bytes().as_slice().as_ptr() as usize as u64,
                CType::F64 => unreachable!("handled in float branch"),
            };
            i_args[i_len] = word;
            i_len += 1;
        }
    }

    type FnInt = unsafe extern "C" fn(
        u64,
        u64,
        u64,
        u64,
        u64,
        u64,
        f64,
        f64,
        f64,
        f64,
        f64,
        f64,
        f64,
        f64,
    ) -> u64;
    type FnF64 = unsafe extern "C" fn(
        u64,
        u64,
        u64,
        u64,
        u64,
        u64,
        f64,
        f64,
        f64,
        f64,
        f64,
        f64,
        f64,
        f64,
    ) -> f64;

    if matches!(spec.ret, CRet::F64) {
        // SAFETY: `addr` was resolved via `dlsym` for a non-variadic C function whose
        // Rift `extern "C"` declaration specifies up to 6 integer/pointer args and 8 F64
        // args returning `double`. On both arm64 AAPCS64 and x86_64 SysV ABI, integer and
        // floating-point register banks are allocated independently, so unused trailing
        // argument registers are ignored by the callee and the return value is in `d0`/`xmm0`.
        // `owned_cstrings` and `args` remain alive until after the call returns.
        let f: FnF64 = unsafe { std::mem::transmute(addr) };
        let r = unsafe {
            f(
                i_args[0], i_args[1], i_args[2], i_args[3], i_args[4], i_args[5], f_args[0],
                f_args[1], f_args[2], f_args[3], f_args[4], f_args[5], f_args[6], f_args[7],
            )
        };
        drop(owned_cstrings);
        return Ok(Value::F64(r));
    }

    // SAFETY: Same ABI invariant as `FnF64` above, with integer/pointer/void return in
    // `x0`/`rax`. `owned_cstrings` and `args` remain alive until after the call returns.
    let f: FnInt = unsafe { std::mem::transmute(addr) };
    let raw = unsafe {
        f(
            i_args[0], i_args[1], i_args[2], i_args[3], i_args[4], i_args[5], f_args[0], f_args[1],
            f_args[2], f_args[3], f_args[4], f_args[5], f_args[6], f_args[7],
        )
    };
    drop(owned_cstrings);

    match spec.ret {
        CRet::Unit => Ok(Value::Unit),
        CRet::I64 | CRet::U64 => Ok(Value::Int(raw as i64)),
        CRet::I32 => Ok(Value::Int((raw as u32 as i32) as i64)),
        CRet::U8 => Ok(Value::Int((raw as u8) as i64)),
        CRet::U32 => Ok(Value::Int((raw as u32) as i64)),
        CRet::Bool => Ok(Value::Bool((raw & 0xff) != 0)),
        CRet::Text => {
            let ptr = raw as usize as *const libc::c_char;
            if ptr.is_null() {
                return Err(format!(
                    "C function `{}` returned NULL for return type `Text` (use `Option<Text>` if NULL is valid)",
                    spec.symbol
                ));
            }
            // SAFETY: The `extern "C"` declaration asserts the callee returns a valid
            // NUL-terminated C string pointer; we copy it into an owned Rift `Text`.
            let s = unsafe { CStr::from_ptr(ptr) }.to_str().map_err(|_| {
                format!(
                    "C function `{}` returned non-UTF-8 bytes for `Text`",
                    spec.symbol
                )
            })?;
            Ok(Value::text(s))
        }
        CRet::OptionText => {
            let ptr = raw as usize as *const libc::c_char;
            if ptr.is_null() {
                Ok(Value::variant(1, Vec::new()))
            } else {
                // SAFETY: Non-null C string pointer per the `extern "C"` declaration;
                // copied immediately into an owned Rift `Text`.
                let s = unsafe { CStr::from_ptr(ptr) }.to_str().map_err(|_| {
                    format!(
                        "C function `{}` returned non-UTF-8 bytes for `Option<Text>`",
                        spec.symbol
                    )
                })?;
                Ok(Value::variant(0, vec![Value::text(s)]))
            }
        }
        CRet::F64 => unreachable!("handled above"),
    }
}

/// Allocates `size` zero-initialized bytes in C heap memory and returns the address as `U64`.
pub fn c_alloc(size: i64) -> Result<Value, String> {
    if size <= 0 {
        return Err(format!("c_alloc size must be positive, got {size}"));
    }
    // SAFETY: `size > 0`; `calloc` returns either NULL or a valid zeroed allocation of `size` bytes.
    let ptr = unsafe { libc::calloc(1, size as usize) };
    if ptr.is_null() {
        return Err(format!("c_alloc({size}) ran out of memory"));
    }
    Ok(Value::Int(ptr as usize as u64 as i64))
}

/// Frees a C heap pointer (`0` is a no-op).
pub fn c_free(ptr: u64) -> Value {
    if ptr != 0 {
        // SAFETY: Caller passes a pointer obtained from `c_alloc` or C `malloc`/`calloc`.
        unsafe { libc::free(ptr as usize as *mut libc::c_void) };
    }
    Value::Unit
}

/// Reads an unaligned 64-bit word at `ptr + offset`.
pub fn c_read_u64(ptr: u64, offset: i64) -> Result<Value, String> {
    if ptr == 0 {
        return Err("c_read_u64 called with NULL pointer".into());
    }
    if offset < 0 {
        return Err(format!(
            "c_read_u64 offset must be non-negative, got {offset}"
        ));
    }
    let addr = (ptr as usize)
        .checked_add(offset as usize)
        .ok_or_else(|| "c_read_u64 address overflow".to_string())?;
    // SAFETY: Caller guarantees `ptr + offset` points to 8 readable bytes in C memory;
    // `read_unaligned` places no alignment requirement on `addr`.
    let val = unsafe { std::ptr::read_unaligned(addr as *const u64) };
    Ok(Value::Int(val as i64))
}

/// Writes an unaligned 64-bit word at `ptr + offset`.
pub fn c_write_u64(ptr: u64, offset: i64, value: u64) -> Result<Value, String> {
    if ptr == 0 {
        return Err("c_write_u64 called with NULL pointer".into());
    }
    if offset < 0 {
        return Err(format!(
            "c_write_u64 offset must be non-negative, got {offset}"
        ));
    }
    let addr = (ptr as usize)
        .checked_add(offset as usize)
        .ok_or_else(|| "c_write_u64 address overflow".to_string())?;
    // SAFETY: Caller guarantees `ptr + offset` points to 8 writable bytes in C memory;
    // `write_unaligned` places no alignment requirement on `addr`.
    unsafe { std::ptr::write_unaligned(addr as *mut u64, value) };
    Ok(Value::Unit)
}

/// Copies `length` bytes from `ptr` into an owned Rift `Bytes` value.
pub fn c_read_bytes(ptr: u64, length: i64) -> Result<Value, String> {
    if length < 0 {
        return Err(format!(
            "c_read_bytes length must be non-negative, got {length}"
        ));
    }
    if length == 0 {
        return Ok(Value::Bytes(crate::value::Bytes::new()));
    }
    if ptr == 0 {
        return Err("c_read_bytes called with NULL pointer".into());
    }
    // SAFETY: Caller guarantees `ptr` points to `length` readable bytes in C memory.
    let slice = unsafe { std::slice::from_raw_parts(ptr as usize as *const u8, length as usize) };
    Ok(Value::Bytes(crate::value::Bytes::from_slice(slice)))
}

/// Copies `data` into C memory starting at `ptr + offset`.
pub fn c_write_bytes(ptr: u64, offset: i64, data: &[u8]) -> Result<Value, String> {
    if offset < 0 {
        return Err(format!(
            "c_write_bytes offset must be non-negative, got {offset}"
        ));
    }
    if data.is_empty() {
        return Ok(Value::Unit);
    }
    if ptr == 0 {
        return Err("c_write_bytes called with NULL pointer".into());
    }
    let addr = (ptr as usize)
        .checked_add(offset as usize)
        .ok_or_else(|| "c_write_bytes address overflow".to_string())?;
    // SAFETY: Caller guarantees `ptr + offset` points to `data.len()` writable bytes in C memory
    // that do not overlap `data`.
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), addr as *mut u8, data.len()) };
    Ok(Value::Unit)
}

/// Reads a NUL-terminated UTF-8 C string at `ptr`, returning `None` for NULL.
pub fn c_read_text(ptr: u64) -> Result<Value, String> {
    if ptr == 0 {
        return Ok(Value::variant(1, Vec::new()));
    }
    // SAFETY: Caller guarantees non-null `ptr` points to a valid NUL-terminated C string.
    let s = unsafe { CStr::from_ptr(ptr as usize as *const libc::c_char) }
        .to_str()
        .map_err(|_| "c_read_text encountered non-UTF-8 bytes".to_string())?;
    Ok(Value::variant(0, vec![Value::text(s)]))
}

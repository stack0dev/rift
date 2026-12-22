//! TLS clients by Apple's Network framework, for macOS without OpenSSL.
//! `src/aot_c/tls_apple.c` is the same design for built programs, on macOS and iOS; change
//! both together.
//!
//! Rift keeps the TCP socket. The framework is given a transport of our own (a framer), so
//! it only encrypts, decrypts, and runs the handshake:
//!
//! ```text
//! peer <-- tcp --> framer <--> TLS <--> connection --> far | near --> Rift reads
//!                                                  <-- AppleSession::write, on Rift's thread
//! ```
//!
//! A reader waits for `near`, one end of a socket pair, to be readable, and a writer for the
//! TCP socket to be writable. What was decrypted goes into the pair on the dispatch queue
//! `q`, and the TCP socket is not read while the pair is full. A write returns when its
//! encrypted bytes are in the TCP socket. The first byte in the pair tells how the handshake
//! ended.
//!
//! Every object of the framework that can call back holds a count of the `Engine` through
//! its block (`Block`), and so does each dispatch source until it is cancelled. The
//! descriptors are closed with the last count.

use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_ulong, c_void};
use std::io::{Error, ErrorKind};
use std::net::IpAddr;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use super::TlsIo;

type Object = *mut c_void;
type Function = extern "C" fn(*mut c_void);

const UTF8: u32 = 0x0800_0100;
const TLS1_2: u16 = 0x0303;
const TLS1_3: u16 = 0x0304;
/// The most bytes that one read of a socket or one write takes.
const CHUNK: usize = 65536;
/// How much of the start of the stream is kept to find the key exchange group.
const HELLO: usize = 65536;
/// More than the largest record, so it also completes one that was cut.
const INVALID_RECORD: usize = 18432;
const MS: i64 = 1_000_000;
/// How long nothing may arrive after the TCP stream ended before it counts as cut.
const SETTLE: i64 = 100 * MS;
/// How long a close waits for its last message to be sent.
const CLOSE: i64 = 1000 * MS;
/// How long bytes that the TCP socket did not take are kept after a close.
const LINGER: i64 = 30_000 * MS;
/// How long the framework may take to encrypt one chunk.
const STALL: i64 = 30_000 * MS;

const STATE_WAITING: c_int = 1;
const STATE_READY: c_int = 3;
const STATE_FAILED: c_int = 4;
const STATE_CANCELLED: c_int = 5;
const DOMAIN_POSIX: c_int = 1;
const DOMAIN_TLS: c_int = 3;
const START_READY: c_int = 1;
const START_LATER: c_int = 2;

#[repr(C)]
struct SourceType {
    _private: [u8; 0],
}

// SAFETY: the signatures are those of `<dispatch/dispatch.h>` and of the blocks runtime, in
// libSystem, which every program on these systems links.
unsafe extern "C" {
    static _dispatch_source_type_read: SourceType;
    static _dispatch_source_type_write: SourceType;
    static _NSConcreteStackBlock: [*mut c_void; 32];
    static _NSConcreteGlobalBlock: [*mut c_void; 32];
    fn dispatch_queue_create(label: *const c_char, attr: Object) -> Object;
    fn dispatch_get_global_queue(class: isize, flags: usize) -> Object;
    fn dispatch_release(object: Object);
    fn dispatch_resume(object: Object);
    fn dispatch_suspend(object: Object);
    fn dispatch_set_context(object: Object, context: *mut c_void);
    fn dispatch_get_context(object: Object) -> *mut c_void;
    fn dispatch_set_finalizer_f(object: Object, f: Function);
    fn dispatch_source_create(
        kind: *const SourceType,
        handle: usize,
        mask: usize,
        queue: Object,
    ) -> Object;
    fn dispatch_source_set_event_handler_f(source: Object, f: Function);
    fn dispatch_source_set_cancel_handler_f(source: Object, f: Function);
    fn dispatch_source_cancel(source: Object);
    fn dispatch_time(from: u64, delta: i64) -> u64;
    fn dispatch_after_f(at: u64, queue: Object, context: *mut c_void, f: Function);
    fn dispatch_semaphore_create(value: isize) -> Object;
    fn dispatch_semaphore_wait(semaphore: Object, until: u64) -> isize;
    fn dispatch_semaphore_signal(semaphore: Object) -> isize;
    fn dispatch_data_create(
        bytes: *const c_void,
        size: usize,
        queue: Object,
        destructor: *const c_void,
    ) -> Object;
    fn dispatch_data_create_map(
        data: Object,
        bytes: *mut *const c_void,
        size: *mut usize,
    ) -> Object;
}

/// The functions of the frameworks, found at the first TLS client: a program that never
/// makes one loads none of them.
macro_rules! functions {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        #[allow(non_snake_case)]
        struct Api {
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            no_dtls: Object,
            default_udp: Object,
            default_message: Object,
            array_callbacks: *const c_void,
            /// The definition of the framer. The framework never frees one, so there is one
            /// for every connection, and it holds none of them.
            framer: Object,
        }

        impl Api {
            fn load() -> Result<Api, String> {
                let find = Libraries::open();
                // SAFETY: each type is the C signature of the function in the headers of the
                // frameworks, and each constant is a pointer that the framework set when it
                // was loaded.
                unsafe {
                    Ok(Api {
                        $($name: std::mem::transmute::<
                            *mut c_void,
                            unsafe extern "C" fn($($arg),*) $(-> $ret)?,
                        >(find.symbol(stringify!($name))?),)*
                        no_dtls: *find
                            .symbol("_nw_parameters_configure_protocol_disable")?
                            .cast::<Object>(),
                        default_udp: *find
                            .symbol("_nw_parameters_configure_protocol_default_configuration")?
                            .cast::<Object>(),
                        default_message: *find
                            .symbol("_nw_content_context_default_message")?
                            .cast::<Object>(),
                        array_callbacks: find.symbol("kCFTypeArrayCallBacks")?,
                        framer: std::ptr::null_mut(),
                    })
                }
            }
        }
    };
}

functions! {
    nw_release: fn(Object);
    nw_retain: fn(Object) -> Object;
    nw_framer_create_definition: fn(*const c_char, u32, *const c_void) -> Object;
    nw_framer_create_options: fn(Object) -> Object;
    nw_framer_options_set_object_value: fn(Object, *const c_char, Object);
    nw_framer_options_copy_object_value: fn(Object, *const c_char) -> Object;
    nw_framer_copy_options: fn(Object) -> Object;
    nw_framer_set_input_handler: fn(Object, *const Block);
    nw_framer_set_output_handler: fn(Object, *const Block);
    nw_framer_set_stop_handler: fn(Object, *const Block);
    nw_framer_parse_output: fn(Object, usize, usize, *mut u8, *const Block) -> bool;
    nw_framer_async: fn(Object, *const Block);
    nw_framer_message_create: fn(Object) -> Object;
    nw_framer_deliver_input: fn(Object, *const u8, usize, Object, bool);
    nw_parameters_create_secure_udp: fn(Object, Object) -> Object;
    nw_parameters_copy_default_protocol_stack: fn(Object) -> Object;
    nw_protocol_stack_prepend_application_protocol: fn(Object, Object);
    nw_tls_create_options: fn() -> Object;
    nw_tls_copy_sec_protocol_options: fn(Object) -> Object;
    nw_tls_copy_sec_protocol_metadata: fn(Object) -> Object;
    nw_protocol_copy_tls_definition: fn() -> Object;
    nw_endpoint_create_host: fn(*const c_char, *const c_char) -> Object;
    nw_connection_create: fn(Object, Object) -> Object;
    nw_connection_set_queue: fn(Object, Object);
    nw_connection_set_state_changed_handler: fn(Object, *const Block);
    nw_connection_start: fn(Object);
    nw_connection_cancel: fn(Object);
    nw_connection_send: fn(Object, Object, Object, bool, *const Block);
    nw_connection_receive: fn(Object, u32, u32, *const Block);
    nw_connection_copy_protocol_metadata: fn(Object, Object) -> Object;
    nw_error_get_error_domain: fn(Object) -> c_int;
    nw_error_get_error_code: fn(Object) -> c_int;
    sec_protocol_options_set_tls_server_name: fn(Object, *const c_char);
    sec_protocol_options_set_min_tls_protocol_version: fn(Object, u16);
    sec_protocol_options_set_tls_resumption_enabled: fn(Object, bool);
    sec_protocol_options_set_tls_tickets_enabled: fn(Object, bool);
    sec_protocol_options_set_verify_block: fn(Object, *const Block, Object);
    sec_protocol_metadata_get_negotiated_tls_protocol_version: fn(Object) -> u16;
    sec_trust_copy_ref: fn(Object) -> Object;
    SecPolicyCreateSSL: fn(u8, Object) -> Object;
    SecTrustSetPolicies: fn(Object, Object) -> i32;
    SecTrustSetAnchorCertificates: fn(Object, Object) -> i32;
    SecTrustSetAnchorCertificatesOnly: fn(Object, u8) -> i32;
    SecTrustEvaluateWithError: fn(Object, *mut Object) -> bool;
    SecCertificateCreateWithData: fn(*const c_void, Object) -> Object;
    SecCopyErrorMessageString: fn(i32, *mut c_void) -> Object;
    CFStringCreateWithCString: fn(*const c_void, *const c_char, u32) -> Object;
    CFStringGetCString: fn(Object, *mut c_char, c_long, u32) -> u8;
    CFErrorCopyDescription: fn(Object) -> Object;
    CFDataCreate: fn(*const c_void, *const u8, c_long) -> Object;
    CFArrayCreateMutable: fn(*const c_void, c_long, *const c_void) -> Object;
    CFArrayAppendValue: fn(Object, Object);
    CFRelease: fn(Object);
}

// SAFETY: the functions may be called from any thread, and the constants never change.
unsafe impl Send for Api {}
// SAFETY: as for `Send`.
unsafe impl Sync for Api {}

struct Libraries([Object; 3]);

impl Libraries {
    fn open() -> Libraries {
        Libraries(
            [
                c"/System/Library/Frameworks/Network.framework/Network",
                c"/System/Library/Frameworks/Security.framework/Security",
                c"/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation",
            ]
            // SAFETY: the paths end in a zero, and the handles stay open for the process.
            .map(|path| unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) }),
        )
    }

    fn symbol(&self, name: &str) -> Result<*mut c_void, String> {
        let c_name = CString::new(name).expect("a name of a function has no zero");
        (self.0.iter())
            .filter(|library| !library.is_null())
            // SAFETY: the handle is open and the name ends in a zero.
            .map(|&library| unsafe { libc::dlsym(library, c_name.as_ptr()) })
            .find(|found| !found.is_null())
            .ok_or_else(|| format!("TLS needs `{name}`, which this system does not have"))
    }
}

static API: OnceLock<Result<Api, String>> = OnceLock::new();

/// The functions, once `load` returned `Ok`: every `Engine` is made after it.
fn api() -> &'static Api {
    match API.get() {
        Some(Ok(api)) => api,
        _ => unreachable!("a session is made after the frameworks are loaded"),
    }
}

/// The block that starts a framer for the process: it captures nothing, so it is a global
/// block (`BLOCK_IS_GLOBAL`), which the blocks runtime neither copies nor frees.
#[repr(C)]
struct StartBlock {
    isa: *const c_void,
    flags: c_int,
    reserved: c_int,
    invoke: extern "C" fn(*mut c_void, Object) -> c_int,
    descriptor: *const [c_ulong; 2],
}

fn load() -> Result<&'static Api, String> {
    static SIZE: [c_ulong; 2] = [0, size_of::<StartBlock>() as c_ulong];
    API.get_or_init(|| {
        let mut api = Api::load()?;
        let block = Box::leak(Box::new(StartBlock {
            isa: (&raw const _NSConcreteGlobalBlock).cast(),
            flags: 1 << 28,
            reserved: 0,
            invoke: on_framer,
            descriptor: &SIZE,
        }));
        // SAFETY: the name ends in a zero, and the block lives for the process.
        api.framer = unsafe {
            (api.nw_framer_create_definition)(c"rift".as_ptr(), 0, (&raw const *block).cast())
        };
        Ok(api)
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// A block by the ABI of clang's blocks, whose heap copy holds a count of `engine`. It is
/// made on the stack and passed to a function that copies it if it keeps it.
#[repr(C)]
struct Block {
    isa: *const c_void,
    flags: c_int,
    reserved: c_int,
    invoke: *const c_void,
    descriptor: *const Descriptor,
    engine: *const Engine,
    /// For a block that is called before the function it is passed to returns.
    extra: *mut c_void,
}

#[repr(C)]
struct Descriptor {
    reserved: c_ulong,
    size: c_ulong,
    copy: extern "C" fn(*mut Block, *const Block),
    dispose: extern "C" fn(*const Block),
}

extern "C" fn copy_block(to: *mut Block, _: *const Block) {
    // SAFETY: the runtime copied the words of the block to `to` before this call, and the
    // engine lives while its caller, which has a count, is in the function that copies.
    unsafe { Arc::increment_strong_count((*to).engine) };
}

extern "C" fn dispose_block(block: *const Block) {
    // SAFETY: the count that `copy_block` took for this copy.
    unsafe { Arc::decrement_strong_count((*block).engine) };
}

static DESCRIPTOR: Descriptor = Descriptor {
    reserved: 0,
    size: size_of::<Block>() as c_ulong,
    copy: copy_block,
    dispose: dispose_block,
};

impl Block {
    /// The engine of the block that calls `f`, counted for the call: the framework may free
    /// the block in it.
    ///
    /// # Safety
    ///
    /// `block` is a `Block` that is being invoked.
    unsafe fn engine(block: *const Block) -> Arc<Engine> {
        // SAFETY: a block that is invoked is alive, and holds a count (or, on the stack, its
        // maker does).
        unsafe {
            Arc::increment_strong_count((*block).engine);
            Arc::from_raw((*block).engine)
        }
    }
}

struct Engine {
    tcp: OwnedFd,
    /// Rift's end of the pair.
    near: OwnedFd,
    far: OwnedFd,
    name: CString,
    /// The certificates of the CA file, a `CFArray`, or null for the system's.
    anchors: Object,
    q: Object,
    tcp_read: OnceLock<Pointer>,
    tcp_write: OnceLock<Pointer>,
    far_write: OnceLock<Pointer>,
    /// Signalled when a write was encrypted, and when the connection is over.
    sent: Object,
    gone: Object,
    /// Used on `q` only, so never waited for. Taken before `shared`.
    reader: Mutex<Reader>,
    shared: Mutex<Shared>,
}

/// An object of dispatch, kept in a `OnceLock`.
struct Pointer(Object);
// SAFETY: objects of dispatch may be used from any thread.
unsafe impl Send for Pointer {}
// SAFETY: as for `Send`.
unsafe impl Sync for Pointer {}

// SAFETY: the pointers are objects of dispatch and of the frameworks, which are counted
// atomically and may be used from any thread; the rest is `Send` and `Sync`.
unsafe impl Send for Engine {}
// SAFETY: as for `Send`.
unsafe impl Sync for Engine {}

struct Reader {
    /// What was decrypted and is not yet in the pair, from `held_at`.
    held: Vec<u8>,
    held_at: usize,
    /// The start of the stream, until the handshake ended.
    hello: Vec<u8>,
    /// Rift was told how the handshake ended.
    told: bool,
    /// Nothing more is received, once `held` is in the pair.
    last: bool,
    ended: bool,
    /// A receive waits in the framework, and how many were made.
    pulling: bool,
    pulls: u64,
    /// The sources `tcp_read` and `far_write` are resumed.
    reading: bool,
    pushing: bool,
    /// The TCP stream ended, with the error if it was one.
    eof: Option<Option<c_int>>,
    pulls_at_check: u64,
    /// The invalid record of `on_settled` was given to TLS.
    checked: bool,
}

struct Shared {
    /// Null once the connection is over.
    connection: Object,
    framer: Object,
    stopped: bool,
    /// The framework said that the connection failed.
    broken: bool,
    lingering: bool,
    /// The source `tcp_write` is resumed.
    writing: bool,
    /// What was encrypted and is not yet in the TCP socket, from `out_at`.
    out: Vec<u8>,
    out_at: usize,
    write_error: Option<c_int>,
    input: VecDeque<Vec<u8>>,
    version: u16,
    group: u16,
    error: Option<String>,
    distrust: Option<String>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn would_wait(e: &Error) -> bool {
    e.kind() == ErrorKind::WouldBlock || e.raw_os_error() == Some(libc::ENOBUFS)
}

fn os_text(code: c_int) -> String {
    let full = Error::from_raw_os_error(code).to_string();
    match full.rfind(" (os error ") {
        Some(i) => full[..i].to_string(),
        None => full,
    }
}

fn send(fd: RawFd, bytes: &[u8]) -> Result<usize, Error> {
    loop {
        // SAFETY: the bytes are readable for the call; a closed peer raises no signal
        // (`SO_NOSIGPIPE`).
        let n = unsafe { libc::send(fd, bytes.as_ptr().cast(), bytes.len(), 0) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let e = Error::last_os_error();
        if e.kind() != ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

fn receive(fd: RawFd, to: &mut [u8]) -> Result<usize, Error> {
    loop {
        // SAFETY: `to` is writable for the call.
        let n = unsafe { libc::recv(fd, to.as_mut_ptr().cast(), to.len(), 0) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let e = Error::last_os_error();
        if e.kind() != ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// The text of a `CFString`, which it gives up. `None` for null.
fn text_of(string: Object) -> Option<String> {
    if string.is_null() {
        return None;
    }
    let mut buf = [0 as c_char; 512];
    // SAFETY: a `CFString` with a count of this function; the buffer has the length told,
    // and a text that was written ends in a zero.
    unsafe {
        let ok = (api().CFStringGetCString)(string, buf.as_mut_ptr(), buf.len() as c_long, UTF8);
        (api().CFRelease)(string);
        (ok != 0).then(|| CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned())
    }
}

/// What an `nw_error_t` says.
fn reason(error: Object) -> String {
    if error.is_null() {
        return "the connection failed".into();
    }
    // SAFETY: an error that the framework passed to the callback that asks.
    let (domain, code) = unsafe {
        (
            (api().nw_error_get_error_domain)(error),
            (api().nw_error_get_error_code)(error),
        )
    };
    match domain {
        DOMAIN_POSIX => os_text(code),
        // SAFETY: takes any code, and gives a string with a count or null.
        DOMAIN_TLS => {
            text_of(unsafe { (api().SecCopyErrorMessageString)(code, std::ptr::null_mut()) })
                .unwrap_or_else(|| format!("error {code}"))
        }
        _ => format!("error {code}"),
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // SAFETY: the counts that `AppleSession::client` took. The sources were cancelled:
        // each held a count of the engine until then.
        unsafe {
            for source in [&self.tcp_read, &self.tcp_write, &self.far_write] {
                if let Some(s) = source.get() {
                    dispatch_release(s.0);
                }
            }
            for object in [self.sent, self.gone, self.q] {
                dispatch_release(object);
            }
            if !self.anchors.is_null() {
                (api().CFRelease)(self.anchors);
            }
        }
    }
}

impl Engine {
    /// A block that calls `f`, for an argument of a call: it may be used until the call
    /// returns, and a copy of it for as long as it lives.
    fn block(self: &Arc<Self>, f: *const c_void) -> Block {
        self.block_with(f, std::ptr::null_mut())
    }

    fn block_with(self: &Arc<Self>, f: *const c_void, extra: *mut c_void) -> Block {
        Block {
            isa: (&raw const _NSConcreteStackBlock).cast(),
            flags: 1 << 25,
            reserved: 0,
            invoke: f,
            descriptor: &DESCRIPTOR,
            engine: Arc::as_ptr(self),
            extra,
        }
    }

    /// The source of `kind` on `fd`, suspended. It holds a count until it is cancelled.
    fn source(self: &Arc<Self>, kind: *const SourceType, fd: &OwnedFd, f: Function) -> Pointer {
        // SAFETY: the descriptor stays open for the source, which holds a count of the
        // engine, given back by the handler that runs after the last event.
        unsafe {
            let s = dispatch_source_create(kind, fd.as_raw_fd() as usize, 0, self.q);
            dispatch_set_context(s, Arc::into_raw(self.clone()) as *mut c_void);
            dispatch_source_set_event_handler_f(s, f);
            dispatch_source_set_cancel_handler_f(s, give_back);
            Pointer(s)
        }
    }

    fn turn(source: &OnceLock<Pointer>, was: &mut bool, on: bool) {
        if *was != on {
            *was = on;
            let s = source.get().expect("the sources are made with the engine");
            // SAFETY: a source that lives with the engine; `was` keeps the two in turn.
            unsafe {
                match on {
                    true => dispatch_resume(s.0),
                    false => dispatch_suspend(s.0),
                }
            }
        }
    }

    /// Cancels a source. It must run to call its cancel handler.
    fn cancel(source: &OnceLock<Pointer>, was: &mut bool) {
        let s = source.get().expect("the sources are made with the engine");
        // SAFETY: a source that lives with the engine; a second cancel does nothing.
        unsafe { dispatch_source_cancel(s.0) };
        Engine::turn(source, was, true);
    }

    /// Calls `f` with a count of the engine on `q`, after `delay`.
    fn after(self: &Arc<Self>, delay: i64, f: Function) {
        // SAFETY: `f` gives back the count (`counted`).
        unsafe {
            let context = Arc::into_raw(self.clone()) as *mut c_void;
            dispatch_after_f(dispatch_time(0, delay), self.q, context, f);
        }
    }

    /// Sends what is encrypted to the TCP socket. The source goes on with what the socket
    /// does not take.
    fn flush(&self, s: &mut Shared) {
        while s.out_at < s.out.len() {
            match send(self.tcp.as_raw_fd(), &s.out[s.out_at..]) {
                Ok(n) => s.out_at += n,
                Err(e) if would_wait(&e) => {
                    Engine::turn(&self.tcp_write, &mut s.writing, true);
                    return;
                }
                Err(e) => {
                    s.write_error = e.raw_os_error();
                    break;
                }
            }
        }
        s.out.clear();
        s.out_at = 0;
    }

    /// Gives TLS what came from the TCP socket, in the framer's own context. What comes
    /// before the framer started, `on_framer` delivers.
    fn deliver(self: &Arc<Self>, bytes: Vec<u8>) {
        let mut s = lock(&self.shared);
        if s.stopped {
            return;
        }
        s.input.push_back(bytes);
        if s.framer.is_null() {
            return;
        }
        // SAFETY: the framer is counted while it is in `shared`, and then by this function,
        // which lets the lock go because `on_deliver` takes it.
        unsafe {
            let framer = (api().nw_retain)(s.framer);
            drop(s);
            (api().nw_framer_async)(framer, &self.block(on_deliver as *const c_void));
            (api().nw_release)(framer);
        }
    }

    fn fail(&self, message: String) {
        let mut s = lock(&self.shared);
        s.error.get_or_insert(message);
        s.broken = true;
    }

    fn end(&self, r: &mut Reader) {
        r.ended = true;
        // SAFETY: a descriptor of the engine.
        unsafe { libc::shutdown(self.far.as_raw_fd(), libc::SHUT_WR) };
    }

    /// Tells Rift how the handshake ended, with the first byte in the pair.
    fn tell(&self, r: &mut Reader, ready: bool) {
        if r.told {
            return;
        }
        r.told = true;
        // The pair is empty, so it takes the byte.
        let _ = send(self.far.as_raw_fd(), &[u8::from(ready)]);
        if !ready {
            self.end(r);
        }
    }

    fn read_tcp(&self, r: &mut Reader, on: bool) {
        if r.eof.is_none() {
            Engine::turn(&self.tcp_read, &mut r.reading, on);
        }
    }

    /// Asks the framework for what it decrypts next.
    fn pull(self: &Arc<Self>, r: &mut Reader) {
        let connection = lock(&self.shared).connection;
        if r.pulling || r.ended || connection.is_null() {
            return;
        }
        r.pulling = true;
        r.pulls += 1;
        let block = self.block(on_received as *const c_void);
        // SAFETY: the connection is given up on `q`, where this runs.
        unsafe { (api().nw_connection_receive)(connection, 1, CHUNK as u32, &block) };
    }

    /// Puts what was decrypted in the pair, then asks for more. While the pair is full, the
    /// TCP socket is not read.
    fn push(self: &Arc<Self>, r: &mut Reader) {
        while r.held_at < r.held.len() {
            match send(self.far.as_raw_fd(), &r.held[r.held_at..]) {
                Ok(n) => r.held_at += n,
                Err(e) if would_wait(&e) => {
                    self.read_tcp(r, false);
                    Engine::turn(&self.far_write, &mut r.pushing, true);
                    return;
                }
                // Rift closed its end.
                Err(_) => break,
            }
        }
        r.held = Vec::new();
        r.held_at = 0;
        Engine::turn(&self.far_write, &mut r.pushing, false);
        if r.last {
            self.end(r);
            return;
        }
        self.read_tcp(r, true);
        self.pull(r);
    }

    /// The connection is over: nothing calls back after this but the sources.
    fn cancelled(self: &Arc<Self>) {
        let mut r = lock(&self.reader);
        let mut s = lock(&self.shared);
        let connection = std::mem::replace(&mut s.connection, std::ptr::null_mut());
        if connection.is_null() {
            return;
        }
        r.ended = true;
        Engine::cancel(&self.tcp_read, &mut r.reading);
        Engine::cancel(&self.far_write, &mut r.pushing);
        s.stopped = true;
        let framer = std::mem::replace(&mut s.framer, std::ptr::null_mut());
        self.flush(&mut s);
        s.lingering = true;
        match s.out.is_empty() {
            true => Engine::cancel(&self.tcp_write, &mut s.writing),
            false => self.after(LINGER, on_lingered),
        }
        drop(s);
        drop(r);
        // SAFETY: the counts that `shared` held; the caller has a count of the engine, so
        // it outlives the block that the connection gives up.
        unsafe {
            if !framer.is_null() {
                (api().nw_release)(framer);
            }
            (api().nw_connection_set_state_changed_handler)(connection, std::ptr::null());
            (api().nw_release)(connection);
            dispatch_semaphore_signal(self.gone);
        }
    }
}

/// Takes the count that `context` holds.
fn counted(context: *mut c_void) -> Arc<Engine> {
    // SAFETY: the contexts of the calls that are made once are counts from `Arc::into_raw`.
    unsafe { Arc::from_raw(context.cast()) }
}

/// The engine of a source, which holds its count until it is cancelled.
fn borrowed(context: *mut c_void) -> Arc<Engine> {
    // SAFETY: no event comes after the source's cancel handler, which gives the count back.
    unsafe {
        Arc::increment_strong_count(context.cast::<Engine>());
    }
    counted(context)
}

extern "C" fn give_back(context: *mut c_void) {
    drop(counted(context));
}

extern "C" fn on_lingered(context: *mut c_void) {
    let engine = counted(context);
    let mut s = lock(&engine.shared);
    Engine::cancel(&engine.tcp_write, &mut s.writing);
}

extern "C" fn on_writable(context: *mut c_void) {
    let engine = borrowed(context);
    let mut s = lock(&engine.shared);
    engine.flush(&mut s);
    if s.out.is_empty() {
        match s.lingering {
            true => Engine::cancel(&engine.tcp_write, &mut s.writing),
            false => Engine::turn(&engine.tcp_write, &mut s.writing, false),
        }
    }
}

extern "C" fn on_pushable(context: *mut c_void) {
    let engine = borrowed(context);
    engine.push(&mut lock(&engine.reader));
}

extern "C" fn on_readable(context: *mut c_void) {
    let engine = borrowed(context);
    let mut r = lock(&engine.reader);
    if r.eof.is_some() || !r.reading {
        return;
    }
    let mut bytes = vec![0; CHUNK];
    let error = match receive(engine.tcp.as_raw_fd(), &mut bytes) {
        Ok(0) => None,
        Ok(n) => {
            bytes.truncate(n);
            if !r.told {
                let room = HELLO - r.hello.len();
                r.hello.extend_from_slice(&bytes[..n.min(room)]);
            }
            engine.deliver(bytes);
            return;
        }
        Err(e) if e.kind() == ErrorKind::WouldBlock => return,
        Err(e) => e.raw_os_error(),
    };
    r.eof = Some(error);
    Engine::cancel(&engine.tcp_read, &mut r.reading);
    engine.after(SETTLE, on_settled);
}

/// The TCP stream ended. The framework does not say whether TLS ended first, so once nothing
/// more arrives, a record that cannot be valid asks: TLS reads it only when no end came
/// before it, and then the receive ends with an error.
extern "C" fn on_settled(context: *mut c_void) {
    let engine = counted(context);
    let mut r = lock(&engine.reader);
    if r.ended || r.last || r.checked {
        return;
    }
    if !r.told {
        let why = match r.eof.flatten() {
            Some(code) => os_text(code),
            None => "the other side closed the connection".into(),
        };
        engine.fail(format!("TLS handshake failed: {why}"));
        engine.tell(&mut r, false);
    } else if r.pulling && r.pulls == r.pulls_at_check {
        r.checked = true;
        let mut record = vec![0; INVALID_RECORD];
        record[..5].copy_from_slice(&[23, 3, 3, 0, 32]);
        engine.deliver(record);
    } else {
        r.pulls_at_check = if r.pulling { r.pulls } else { 0 };
        engine.after(SETTLE, on_settled);
    }
}

extern "C" fn on_framer(_: *mut c_void, framer: Object) -> c_int {
    let api = api();
    // SAFETY: the options of the framer hold, under this key, an object whose context is a
    // count of the engine (`AppleSession::client`), so the engine lives until it is released.
    let engine = unsafe {
        let options = (api.nw_framer_copy_options)(framer);
        if options.is_null() {
            return START_LATER;
        }
        let holder = (api.nw_framer_options_copy_object_value)(options, c"rift".as_ptr());
        (api.nw_release)(options);
        if holder.is_null() {
            return START_LATER;
        }
        let engine = borrowed(dispatch_get_context(holder));
        dispatch_release(holder);
        engine
    };
    // SAFETY: the framer is alive in its start handler, and copies the blocks.
    unsafe {
        (api.nw_framer_set_output_handler)(framer, &engine.block(on_output as *const c_void));
        (api.nw_framer_set_input_handler)(framer, &engine.block(on_input as *const c_void));
        (api.nw_framer_set_stop_handler)(framer, &engine.block(on_stop as *const c_void));
    }
    let early = {
        let mut s = lock(&engine.shared);
        if !s.stopped && s.framer.is_null() {
            // SAFETY: as above; `Engine::cancelled` gives the count up.
            s.framer = unsafe { (api.nw_retain)(framer) };
        }
        !s.input.is_empty()
    };
    if early {
        // SAFETY: as above.
        unsafe { (api.nw_framer_async)(framer, &engine.block(on_deliver as *const c_void)) };
    }
    START_READY
}

/// What TLS encrypted.
extern "C" fn on_output(block: *const Block, framer: Object, _: Object, len: usize, _: bool) {
    // SAFETY: the framework invokes the block.
    let engine = unsafe { Block::engine(block) };
    let mut s = lock(&engine.shared);
    let mut left = len;
    while left > 0 {
        let before = s.out.len();
        let parse = engine.block_with(on_parsed as *const c_void, (&raw mut s.out).cast());
        // SAFETY: in a callback of the framer; the block is called before this returns, and
        // `out` is not used by others meanwhile.
        let parsed = unsafe {
            (api().nw_framer_parse_output)(framer, 1, left, std::ptr::null_mut(), &parse)
        };
        let taken = s.out.len() - before;
        if !parsed || taken == 0 {
            break;
        }
        left -= taken.min(left);
    }
    if s.write_error.is_some() {
        s.out.clear();
        s.out_at = 0;
    }
    engine.flush(&mut s);
}

extern "C" fn on_parsed(block: *const Block, bytes: *const u8, len: usize, _: bool) -> usize {
    if bytes.is_null() || len == 0 {
        return 0;
    }
    // SAFETY: `extra` is the `Vec` that `on_output` lends for this call, and the framework
    // passes `len` readable bytes.
    unsafe {
        let out = &mut *(*block).extra.cast::<Vec<u8>>();
        out.extend_from_slice(std::slice::from_raw_parts(bytes, len));
    }
    len
}

/// Nothing comes from the protocol below the framer.
extern "C" fn on_input(_: *const Block, _: Object) -> usize {
    0
}

extern "C" fn on_stop(block: *const Block, _: Object) -> bool {
    // SAFETY: the framework invokes the block.
    let engine = unsafe { Block::engine(block) };
    lock(&engine.shared).stopped = true;
    true
}

extern "C" fn on_deliver(block: *const Block) {
    let api = api();
    // SAFETY: the framework invokes the block.
    let engine = unsafe { Block::engine(block) };
    loop {
        let mut s = lock(&engine.shared);
        let Some(bytes) = s.input.pop_front() else {
            return;
        };
        if s.stopped || s.framer.is_null() {
            continue;
        }
        // SAFETY: in the framer's context, with a count of it while the lock is let go,
        // since the call may write (`on_output`). The framework copies the bytes.
        unsafe {
            let framer = (api.nw_retain)(s.framer);
            drop(s);
            let message = (api.nw_framer_message_create)(framer);
            (api.nw_framer_deliver_input)(framer, bytes.as_ptr(), bytes.len(), message, false);
            (api.nw_release)(message);
            (api.nw_release)(framer);
        }
    }
}

extern "C" fn on_received(
    block: *const Block,
    data: Object,
    _: Object,
    complete: bool,
    error: Object,
) {
    // SAFETY: the framework invokes the block.
    let engine = unsafe { Block::engine(block) };
    let mut r = lock(&engine.reader);
    r.pulling = false;
    if r.ended {
        return;
    }
    if !data.is_null() {
        let mut bytes = std::ptr::null();
        let mut size = 0;
        // SAFETY: `data` lives for the callback, and the map until it is released.
        unsafe {
            let map = dispatch_data_create_map(data, &mut bytes, &mut size);
            if size > 0 {
                r.held = std::slice::from_raw_parts(bytes.cast::<u8>(), size).to_vec();
                r.held_at = 0;
            }
            dispatch_release(map);
        }
    }
    if !error.is_null() {
        // After the TCP stream ended, the error is that of the record `on_settled` made up.
        let why = match (r.checked, r.eof.flatten()) {
            (false, _) => reason(error),
            (true, Some(code)) => os_text(code),
            (true, None) => "the connection was cut before the other side ended it".into(),
        };
        engine.fail(format!("TLS read failed: {why}"));
    }
    r.last |= complete || !error.is_null();
    engine.push(&mut r);
}

extern "C" fn on_state(block: *const Block, state: c_int, error: Object) {
    // SAFETY: the framework invokes the block.
    let engine = unsafe { Block::engine(block) };
    match state {
        STATE_READY => {
            let mut r = lock(&engine.reader);
            if r.told {
                return;
            }
            let group = key_exchange_group(&std::mem::take(&mut r.hello)).unwrap_or(0);
            let version = negotiated_version(lock(&engine.shared).connection);
            let mut s = lock(&engine.shared);
            s.version = version;
            s.group = group;
            drop(s);
            engine.tell(&mut r, true);
            engine.pull(&mut r);
        }
        STATE_WAITING | STATE_FAILED => {
            let mut r = lock(&engine.reader);
            let distrust = {
                let mut s = lock(&engine.shared);
                s.broken = true;
                s.distrust.take()
            };
            if !r.told {
                engine.fail(match distrust {
                    Some(why) => format!("TLS certificate verification failed: {why}"),
                    None => format!("TLS handshake failed: {}", reason(error)),
                });
                engine.tell(&mut r, false);
            }
        }
        STATE_CANCELLED => engine.cancelled(),
        _ => {}
    }
}

fn negotiated_version(connection: Object) -> u16 {
    let api = api();
    // SAFETY: a connection that is ready; each object made here is released here.
    unsafe {
        let definition = (api.nw_protocol_copy_tls_definition)();
        let metadata = (api.nw_connection_copy_protocol_metadata)(connection, definition);
        (api.nw_release)(definition);
        if metadata.is_null() {
            return 0;
        }
        let tls = (api.nw_tls_copy_sec_protocol_metadata)(metadata);
        let version = (api.sec_protocol_metadata_get_negotiated_tls_protocol_version)(tls);
        (api.nw_release)(tls);
        (api.nw_release)(metadata);
        version
    }
}

/// Checks the peer's certificate for the name by the system's rules for a TLS server, with
/// the system's roots, or only those of the CA file.
extern "C" fn on_verify(block: *const Block, _: Object, sec_trust: Object, complete: *const Block) {
    let api = api();
    // SAFETY: the framework invokes the block. Each object made here is released here, and
    // `complete` is a block `void (^)(bool)` that is called once.
    unsafe {
        let engine = Block::engine(block);
        let trust = (api.sec_trust_copy_ref)(sec_trust);
        let name = (api.CFStringCreateWithCString)(std::ptr::null(), engine.name.as_ptr(), UTF8);
        let policy = match name.is_null() {
            true => std::ptr::null_mut(),
            false => (api.SecPolicyCreateSSL)(1, name),
        };
        let mut error: Object = std::ptr::null_mut();
        let trusted = !trust.is_null()
            && !policy.is_null()
            && (api.SecTrustSetPolicies)(trust, policy) == 0
            && (engine.anchors.is_null()
                || (api.SecTrustSetAnchorCertificates)(trust, engine.anchors) == 0
                    && (api.SecTrustSetAnchorCertificatesOnly)(trust, 1) == 0)
            && (api.SecTrustEvaluateWithError)(trust, &mut error);
        if !trusted {
            let why = match error.is_null() {
                true => None,
                false => text_of((api.CFErrorCopyDescription)(error)),
            };
            lock(&engine.shared).distrust =
                Some(why.unwrap_or_else(|| "the certificate is not trusted".into()));
        }
        for object in [error, policy, name, trust] {
            if !object.is_null() {
                (api.CFRelease)(object);
            }
        }
        let call: extern "C" fn(*const Block, bool) = std::mem::transmute((*complete).invoke);
        call(complete, trusted);
    }
}

extern "C" fn on_sent(block: *const Block, error: Object) {
    // SAFETY: the framework invokes the block.
    let engine = unsafe { Block::engine(block) };
    if !error.is_null() {
        // SAFETY: an error lives for its callback.
        let (domain, code) = unsafe {
            (
                (api().nw_error_get_error_domain)(error),
                (api().nw_error_get_error_code)(error),
            )
        };
        let code = match domain {
            DOMAIN_POSIX => code,
            _ => libc::EPIPE,
        };
        lock(&engine.shared).write_error.get_or_insert(code);
    }
    // SAFETY: a semaphore that lives with the engine.
    unsafe { dispatch_semaphore_signal(engine.sent) };
}

/// The key exchange group, which the framework does not tell: the last ServerHello names it
/// for TLS 1.3 (RFC 8446, 4.2.8) and ServerKeyExchange for TLS 1.2 (RFC 8422, 5.4). Both are
/// sent before encryption starts.
fn key_exchange_group(stream: &[u8]) -> Option<u16> {
    let u16_at = |b: &[u8], at: usize| Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]));
    let mut messages = Vec::new();
    let mut rest = stream;
    while let [kind, _, _, high, low, tail @ ..] = rest {
        let size = usize::from(*high) << 8 | usize::from(*low);
        if *kind == 23 || size > tail.len() {
            break;
        }
        if *kind == 22 {
            messages.extend_from_slice(&tail[..size]);
        }
        rest = &tail[size..];
    }
    let mut group = None;
    let mut rest = &messages[..];
    while let [kind, a, b, c, tail @ ..] = rest {
        let size = usize::from(*a) << 16 | usize::from(*b) << 8 | usize::from(*c);
        if size > tail.len() {
            break;
        }
        let body = &tail[..size];
        match kind {
            12 if body.first() == Some(&3) => return u16_at(body, 1),
            2 => {
                // The version, the random bytes, the session, the cipher, the compression,
                // and the length of the extensions.
                let mut at = 35 + usize::from(*body.get(34)?) + 3 + 2;
                while let (Some(id), Some(len)) = (u16_at(body, at), u16_at(body, at + 2)) {
                    if id == 51 {
                        group = u16_at(body, at + 4);
                    }
                    at += 4 + usize::from(len);
                }
            }
            _ => {}
        }
        rest = &tail[size..];
    }
    group
}

/// The certificates of PEM text as DER, or `None` when it has none or one is malformed.
fn certificates(text: &str) -> Option<Vec<Vec<u8>>> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    let mut all = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(BEGIN) {
        let (body, tail) = rest[at + BEGIN.len()..].split_once("-----END CERTIFICATE-----")?;
        all.push(base64(body)?);
        rest = tail;
    }
    (!all.is_empty()).then_some(all)
}

/// Decodes base64 with whitespace in it. `=` only ends it.
fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut have, mut digits, mut pads) = (0u32, 0, 0, 0);
    for c in text
        .bytes()
        .filter(|c| !matches!(c, b'\n' | b'\r' | b' ' | b'\t'))
    {
        digits += 1;
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' if pads < 2 => {
                pads += 1;
                continue;
            }
            _ => return None,
        };
        if pads > 0 {
            return None;
        }
        bits = bits << 6 | u32::from(value);
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
        }
    }
    (digits % 4 == 0).then_some(out)
}

/// The certificates of the file, as a `CFArray` with a count.
fn anchors_of(path: &str) -> Result<Object, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot load CA file `{path}`: {e}"))?;
    let none = || format!("cannot load CA file `{path}`: it has no certificate that can be read");
    let all = std::str::from_utf8(&bytes)
        .ok()
        .and_then(certificates)
        .ok_or_else(none)?;
    let api = api();
    // SAFETY: the bytes are copied; the array counts each certificate, and the counts made
    // here are given up here.
    unsafe {
        let array = (api.CFArrayCreateMutable)(std::ptr::null(), 0, api.array_callbacks);
        for der in all {
            let data = (api.CFDataCreate)(std::ptr::null(), der.as_ptr(), der.len() as c_long);
            let certificate = (api.SecCertificateCreateWithData)(std::ptr::null(), data);
            (api.CFRelease)(data);
            if certificate.is_null() {
                (api.CFRelease)(array);
                return Err(none());
            }
            (api.CFArrayAppendValue)(array, certificate);
            (api.CFRelease)(certificate);
        }
        Ok(array)
    }
}

/// A connected pair of non-blocking sockets, the second of which sends to the first.
fn pair() -> Result<(OwnedFd, OwnedFd), Error> {
    let mut fds = [-1; 2];
    // SAFETY: `fds` has room for the two descriptors, which this function then owns.
    let (near, far) = unsafe {
        if libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, fds.as_mut_ptr()) < 0 {
            return Err(Error::last_os_error());
        }
        (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))
    };
    let option = |fd: &OwnedFd, name: c_int, value: c_int| {
        // SAFETY: an open socket, and an option of the size of an integer.
        let r = unsafe {
            libc::setsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                name,
                (&raw const value).cast(),
                size_of::<c_int>() as c_uint,
            )
        };
        match r {
            0 => Ok(()),
            _ => Err(Error::last_os_error()),
        }
    };
    for fd in [&near, &far] {
        // SAFETY: an open descriptor.
        let r = unsafe {
            libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK)
                | libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC)
        };
        if r < 0 {
            return Err(Error::last_os_error());
        }
        option(fd, libc::SO_NOSIGPIPE, 1)?;
    }
    option(&near, libc::SO_RCVBUF, 262_144)?;
    option(&far, libc::SO_SNDBUF, 262_144)?;
    Ok((near, far))
}

/// A TLS client on a TCP socket.
pub struct AppleSession {
    engine: Arc<Engine>,
    connection: Object,
    /// The handshake ended well and nothing failed since, so a close tells the other side.
    notify: bool,
}

// SAFETY: a session is used under the lock of its socket; the connection may be used from
// any thread.
unsafe impl Send for AppleSession {}

impl AppleSession {
    /// Starts a client on the TCP socket `fd`, which stays the caller's.
    pub fn client(
        fd: RawFd,
        server_name: &str,
        ca_file: Option<&str>,
    ) -> Result<AppleSession, String> {
        let api = load()?;
        let c_name = CString::new(server_name)
            .map_err(|_| format!("TLS server name `{server_name}` contains a NUL byte"))?;
        // As OpenSSL does, which reads this variable for its default file.
        let from_env = std::env::var("SSL_CERT_FILE")
            .ok()
            .filter(|f| !f.is_empty());
        let start = |e: Error| format!("cannot start TLS: {e}");
        // SAFETY: the caller's descriptor is open during the call.
        let tcp = unsafe { BorrowedFd::borrow_raw(fd) }
            .try_clone_to_owned()
            .map_err(start)?;
        let (near, far) = pair().map_err(start)?;
        let anchors = match ca_file.or(from_env.as_deref()) {
            Some(path) => anchors_of(path)?,
            None => std::ptr::null_mut(),
        };
        // SAFETY: a queue without attributes runs one block at a time; the counts are given
        // up in `Engine::drop`.
        let (q, sent, gone) = unsafe {
            (
                dispatch_queue_create(c"rift.tls".as_ptr(), std::ptr::null_mut()),
                dispatch_semaphore_create(0),
                dispatch_semaphore_create(0),
            )
        };
        let engine = Arc::new(Engine {
            tcp,
            near,
            far,
            name: c_name,
            anchors,
            q,
            tcp_read: OnceLock::new(),
            tcp_write: OnceLock::new(),
            far_write: OnceLock::new(),
            sent,
            gone,
            reader: Mutex::new(Reader {
                held: Vec::new(),
                held_at: 0,
                hello: Vec::new(),
                told: false,
                last: false,
                ended: false,
                pulling: false,
                pulls: 0,
                reading: false,
                pushing: false,
                eof: None,
                pulls_at_check: 0,
                checked: false,
            }),
            shared: Mutex::new(Shared {
                connection: std::ptr::null_mut(),
                framer: std::ptr::null_mut(),
                stopped: false,
                broken: false,
                lingering: false,
                writing: false,
                out: Vec::new(),
                out_at: 0,
                write_error: None,
                input: VecDeque::new(),
                version: 0,
                group: 0,
                error: None,
                distrust: None,
            }),
        });
        let read = &raw const _dispatch_source_type_read;
        let write = &raw const _dispatch_source_type_write;
        let _ = (engine.tcp_read).set(engine.source(read, &engine.tcp, on_readable));
        let _ = (engine.tcp_write).set(engine.source(write, &engine.tcp, on_writable));
        let _ = (engine.far_write).set(engine.source(write, &engine.far, on_pushable));
        // SAFETY: each object is made here and given up here, but for the connection, whose
        // count `Engine::cancelled` gives up. The names end in a zero.
        let connection = unsafe {
            let framer = (api.nw_framer_create_options)(api.framer);
            let holder = dispatch_semaphore_create(0);
            dispatch_set_context(holder, Arc::into_raw(engine.clone()) as *mut c_void);
            dispatch_set_finalizer_f(holder, give_back);
            (api.nw_framer_options_set_object_value)(framer, c"rift".as_ptr(), holder);
            dispatch_release(holder);
            let tls = (api.nw_tls_create_options)();
            let options = (api.nw_tls_copy_sec_protocol_options)(tls);
            // RFC 6066: only a host name is sent, never an address.
            if server_name.parse::<IpAddr>().is_err() {
                (api.sec_protocol_options_set_tls_server_name)(options, engine.name.as_ptr());
            }
            (api.sec_protocol_options_set_min_tls_protocol_version)(options, TLS1_2);
            // Every connection has the endpoint below, so none may resume the session of
            // another: that would skip the check of the certificate.
            (api.sec_protocol_options_set_tls_resumption_enabled)(options, false);
            (api.sec_protocol_options_set_tls_tickets_enabled)(options, false);
            (api.sec_protocol_options_set_verify_block)(
                options,
                &engine.block(on_verify as *const c_void),
                dispatch_get_global_queue(0, 0),
            );
            // The endpoint is never used: the framer sends nothing to the protocol below it.
            let parameters = (api.nw_parameters_create_secure_udp)(api.no_dtls, api.default_udp);
            let stack = (api.nw_parameters_copy_default_protocol_stack)(parameters);
            (api.nw_protocol_stack_prepend_application_protocol)(stack, framer);
            (api.nw_protocol_stack_prepend_application_protocol)(stack, tls);
            let endpoint = (api.nw_endpoint_create_host)(c"127.0.0.1".as_ptr(), c"9".as_ptr());
            let connection = (api.nw_connection_create)(endpoint, parameters);
            for object in [framer, tls, options, parameters, stack, endpoint] {
                (api.nw_release)(object);
            }
            (api.nw_connection_set_queue)(connection, q);
            let block = engine.block(on_state as *const c_void);
            (api.nw_connection_set_state_changed_handler)(connection, &block);
            connection
        };
        lock(&engine.shared).connection = connection;
        engine.read_tcp(&mut lock(&engine.reader), true);
        // SAFETY: a connection with a queue and a handler, started once.
        unsafe { (api.nw_connection_start)(connection) };
        Ok(AppleSession {
            engine,
            connection,
            notify: false,
        })
    }

    /// The descriptor that tells when there is something to read.
    pub fn read_fd(&self) -> RawFd {
        self.engine.near.as_raw_fd()
    }

    fn failed<T>(&mut self, fallback: &str) -> TlsIo<T> {
        self.notify = false;
        let s = lock(&self.engine.shared);
        TlsIo::Failed(match (&s.error, s.write_error) {
            (Some(e), _) => e.clone(),
            (None, code) => format!("{fallback}: {}", os_text(code.unwrap_or(libc::EPIPE))),
        })
    }

    pub fn handshake(&mut self) -> TlsIo<()> {
        let mut status = [0];
        match receive(self.read_fd(), &mut status) {
            Err(e) if would_wait(&e) => TlsIo::WantRead,
            Ok(1) if status == [1] => {
                self.notify = true;
                TlsIo::Done(())
            }
            _ => self.failed("TLS handshake failed"),
        }
    }

    /// Reads into `to` what was decrypted: 0 bytes when the other side ended the stream.
    pub fn read(&mut self, to: &mut [u8]) -> TlsIo<usize> {
        match receive(self.read_fd(), to) {
            Err(e) if would_wait(&e) => TlsIo::WantRead,
            Ok(0) if lock(&self.engine.shared).error.is_some() => self.failed("TLS read failed"),
            Ok(n) => TlsIo::Done(n),
            Err(e) => TlsIo::Failed(format!("TLS read failed: {e}")),
        }
    }

    /// Whether what was written is in the TCP socket.
    pub fn flush(&mut self) -> TlsIo<()> {
        let mut s = lock(&self.engine.shared);
        self.engine.flush(&mut s);
        match s.out.is_empty() {
            true => TlsIo::Done(()),
            false => TlsIo::WantWrite,
        }
    }

    /// Encrypts and sends the start of `data`. Its last bytes may still be on their way to
    /// the TCP socket: `flush` tells.
    pub fn write(&mut self, data: &[u8]) -> TlsIo<usize> {
        match self.flush() {
            TlsIo::Done(()) => {}
            _ => return TlsIo::WantWrite,
        }
        let refused = {
            let s = lock(&self.engine.shared);
            s.broken || s.write_error.is_some()
        };
        if refused {
            return self.failed("TLS write failed");
        }
        let len = data.len().min(CHUNK);
        if len == 0 {
            return TlsIo::Done(0);
        }
        let api = api();
        // SAFETY: the connection lives until it is cancelled, which only `drop` does; the
        // bytes are copied (a null destructor).
        let stalled = unsafe {
            let none = std::ptr::null_mut();
            let bytes = dispatch_data_create(data.as_ptr().cast(), len, none, std::ptr::null());
            let block = self.engine.block(on_sent as *const c_void);
            (api.nw_connection_send)(self.connection, bytes, api.default_message, false, &block);
            dispatch_release(bytes);
            // The framework only encrypts here, so this is short.
            dispatch_semaphore_wait(self.engine.sent, dispatch_time(0, STALL)) != 0
        };
        let failed = {
            let mut s = lock(&self.engine.shared);
            if stalled {
                s.write_error.get_or_insert(libc::ETIMEDOUT);
            }
            s.write_error.is_some()
        };
        match failed {
            true => self.failed("TLS write failed"),
            false => TlsIo::Done(len),
        }
    }

    pub fn protocol(&self) -> String {
        match lock(&self.engine.shared).version {
            TLS1_3 => "TLSv1.3",
            TLS1_2 => "TLSv1.2",
            _ => "",
        }
        .into()
    }

    /// The key exchange group by the name that OpenSSL gives it.
    pub fn group(&self) -> String {
        match lock(&self.engine.shared).group {
            0x11ec => "X25519MLKEM768",
            0x001d => "x25519",
            0x001e => "x448",
            0x0017 => "secp256r1",
            0x0018 => "secp384r1",
            0x0019 => "secp521r1",
            _ => "",
        }
        .into()
    }
}

impl Drop for AppleSession {
    /// Ends the connection, and tells the other side when it was whole.
    fn drop(&mut self) {
        // SAFETY: the connection is cancelled once, here, and lives until then; the
        // semaphore lives with the engine.
        unsafe {
            (api().nw_connection_cancel)(self.connection);
            if self.notify {
                dispatch_semaphore_wait(self.engine.gone, dispatch_time(0, CLOSE));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record of `kind` with `body`.
    fn record(kind: u8, body: &[u8]) -> Vec<u8> {
        let mut r = vec![kind, 3, 3];
        r.extend((body.len() as u16).to_be_bytes());
        r.extend(body);
        r
    }

    fn message(kind: u8, body: &[u8]) -> Vec<u8> {
        let mut m = vec![kind];
        m.extend(&(body.len() as u32).to_be_bytes()[1..]);
        m.extend(body);
        m
    }

    /// A ServerHello with a session of 32 bytes and a key share of `group`.
    fn server_hello(group: Option<u16>) -> Vec<u8> {
        let mut b = vec![3, 3];
        b.extend([7; 32]);
        b.push(32);
        b.extend([8; 32]);
        b.extend([0x13, 0x02, 0]);
        let mut extensions = vec![0, 43, 0, 2, 3, 4];
        if let Some(g) = group {
            extensions.extend([0, 51, 0, 6]);
            extensions.extend(g.to_be_bytes());
            extensions.extend([0, 2, 1, 1]);
        }
        b.extend((extensions.len() as u16).to_be_bytes());
        b.extend(extensions);
        message(2, &b)
    }

    #[test]
    fn the_group_is_that_of_the_last_server_hello_or_of_the_server_key_exchange() {
        let one = record(22, &server_hello(Some(0x11ec)));
        assert_eq!(key_exchange_group(&one), Some(0x11ec));
        // A HelloRetryRequest names one group, and the ServerHello after it decides.
        let mut retried = record(22, &server_hello(Some(0x17)));
        retried.extend(record(20, &[1]));
        retried.extend(record(22, &server_hello(Some(0x1d))));
        retried.extend(record(23, &[9; 50]));
        assert_eq!(key_exchange_group(&retried), Some(0x1d));
        // TLS 1.2, with its messages cut over two records.
        let mut messages = server_hello(None);
        messages.extend(message(11, &[0; 300]));
        messages.extend(message(12, &[3, 0, 0x18, 4, 1, 2, 3, 4]));
        let mut old = record(22, &messages[..200]);
        old.extend(record(22, &messages[200..]));
        assert_eq!(key_exchange_group(&old), Some(0x18));
    }

    #[test]
    fn a_stream_that_is_cut_or_made_up_has_no_group_and_reads_nothing_outside_it() {
        let whole = record(22, &server_hello(Some(0x1d)));
        for end in 0..whole.len() {
            assert_eq!(key_exchange_group(&whole[..end]), None);
        }
        let mut seed = 1u32;
        for _ in 0..2_000 {
            let mut bytes = whole.clone();
            for _ in 0..4 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let at = (seed >> 8) as usize % bytes.len();
                bytes[at] = (seed >> 24) as u8;
            }
            let _ = key_exchange_group(&bytes);
        }
    }

    #[test]
    fn pem_text_gives_each_certificate_and_refuses_what_is_not_whole() {
        let pem = |body: &str| {
            format!("text\n-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n")
        };
        assert_eq!(
            certificates(&pem("AAEC\r\nAw==")),
            Some(vec![vec![0, 1, 2, 3]])
        );
        let two = pem("/+8=") + &pem("Zm9v");
        assert_eq!(
            certificates(&two),
            Some(vec![vec![255, 239], b"foo".to_vec()])
        );
        for bad in ["AAE", "AA=A", "A===", "AA*A"] {
            assert_eq!(certificates(&pem(bad)), None, "{bad}");
        }
        assert_eq!(certificates("-----BEGIN CERTIFICATE-----\nAAEC"), None);
        assert_eq!(certificates("no certificate"), None);
    }
}

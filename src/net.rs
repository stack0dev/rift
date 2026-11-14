//! The network effect (plan 087): TCP listeners and connections.
//!
//! A `Listener` or a `Conn` is a `Value::Socket`, a counted handle (`Socket`) of one
//! allocation (`SocketData`): its id, its kind, its descriptor, and behind one lock
//! whether it is closed and, for each direction, who uses it. A socket that a replay
//! made from its trace has an id and no descriptor: a replay opens nothing.
//!
//! The id is made as a channel's id is (`channel::ChannelId`): the task that made the
//! socket and its number among the sockets that task made (`net_listen`, `net_accept`,
//! and `net_connect` each take the next number of their task when they make one). It
//! depends only on the program, so a trace names each socket the same way on every
//! thread count.
//!
//! A socket has two directions: reading (`net_read`, and `net_accept` on a listener)
//! and writing (`net_write`, and the wait of `net_connect`). One task at a time uses a
//! direction, from the start of its operation to its end (`Socket::acquire`,
//! `Socket::release`); another task that wants it waits its turn. So one `net_write`
//! is never mixed with another, and each `net_read` gets the bytes of one read.
//!
//! Close (`net_close`, `net_close_listener`, the drop of the last value that refers to
//! the socket, or a stop of the run): the socket is marked closed, a task that waits in
//! it is woken and gets `Err`, and the descriptor is closed when no task uses it, never
//! while a task may still pass it to the system: a descriptor number that the system
//! gives to a new file is never read or written in the name of the old one.

use std::fmt;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use crate::tasks::TaskId;
use crate::value::Bytes;

/// The prelude's functions of the `net` effect, which the run performs itself when its
/// host takes live sockets (`host::Sockets::Live`).
pub const FUNCTIONS: [&str; 9] = [
    "net_listen",
    "net_listener_address",
    "net_accept",
    "net_connect",
    "net_read",
    "net_write",
    "net_peer_address",
    "net_close",
    "net_close_listener",
];

/// Whether `name` is a function of the `net` effect.
pub fn is_net(name: &str) -> bool {
    name.starts_with("net_") && FUNCTIONS.contains(&name)
}

/// What a task that waits in call `name` waits for, as an error that lists waiting tasks
/// names it.
pub fn waits(name: &str) -> crate::vm::Waits {
    let call = FUNCTIONS
        .iter()
        .find(|&&f| f == name)
        .expect("a call of the network");
    crate::vm::Waits::Net(call)
}

/// The most bytes one `net_read` reads, whatever its `max`.
pub const MOST_READ: usize = 64 << 10;

/// The error of a `net_read` whose `max` is below 1, which stops the program.
pub fn bad_max(max: i64) -> String {
    format!("`net_read` needs a `max` of at least 1, but got {max}")
}

/// The id of a socket: the task that made it, and how many sockets that task made before
/// it, plus one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SocketId {
    pub maker: TaskId,
    pub k: u32,
}

impl fmt::Display for SocketId {
    /// `2.1#3`: the third socket task 2.1 made; `#1` for the entry's first.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.maker, self.k)
    }
}

impl SocketId {
    /// The id that `text` writes (`Display`), or `None`.
    pub fn parse(text: &str) -> Option<SocketId> {
        let (maker, k) = text.rsplit_once('#')?;
        let digits = !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()) && !k.starts_with('0');
        let k: u32 = k.parse().ok().filter(|_| digits)?;
        Some(SocketId {
            maker: TaskId::parse(maker)?,
            k,
        })
    }
}

/// What a socket is: a `Listener` or a `Conn`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Listener,
    Conn,
}

impl Kind {
    /// The key of a socket's JSON form in a trace: `{"conn":"#1"}`.
    pub fn key(self) -> &'static str {
        match self {
            Kind::Listener => "listener",
            Kind::Conn => "conn",
        }
    }

    /// What an operation on a closed socket of this kind returns.
    pub fn closed(self) -> &'static str {
        match self {
            Kind::Listener => "the listener is closed",
            Kind::Conn => "the connection is closed",
        }
    }
}

/// A direction of a socket, which one task at a time uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    /// `net_read`, and `net_accept` on a listener.
    Read = 0,
    /// `net_write`, and the wait of `net_connect` for the connection.
    Write = 1,
}

/// A listener or a connection: the payload of `Value::Socket`.
#[derive(Clone)]
pub struct Socket(Arc<SocketData>);

pub struct SocketData {
    id: SocketId,
    kind: Kind,
    /// The descriptor, or -1 for a socket a replay made from its trace.
    fd: i32,
    state: Mutex<State>,
    /// A direction became free, or the socket was closed: for a thread that waits its
    /// turn (`Socket::acquire_blocking`).
    turn: Condvar,
}

struct State {
    /// `net_close`, `net_close_listener`, or a stop closed it: every operation returns
    /// `Err` from now on.
    closed: bool,
    /// The descriptor was closed (`State::closed` and no direction busy since).
    released: bool,
    /// Whether a task uses each direction (`Dir`).
    busy: [bool; 2],
}

/// The name of the poller thread, which tests count.
pub const POLLER: &str = "rift-poller";

/// How many panics reached the poller thread: 0 unless the runtime has a bug.
static POLLER_PANICS: AtomicU64 = AtomicU64::new(0);

/// How many panics reached the poller thread in this process. The tests assert it is 0.
pub fn poller_panics() -> u64 {
    POLLER_PANICS.load(Ordering::Relaxed)
}

/// How many sockets this process opened, for tests: a replay opens none.
static OPENED: AtomicU64 = AtomicU64::new(0);

/// How many sockets this process opened.
pub fn opened() -> u64 {
    OPENED.load(Ordering::Relaxed)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl fmt::Debug for Socket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}({})", self.0.kind, self.0.id)
    }
}

impl PartialEq for Socket {
    /// The same kind and id: a socket a replay read from its trace is the one the
    /// recorded run made.
    fn eq(&self, other: &Socket) -> bool {
        self.0.kind == other.0.kind && self.0.id == other.0.id
    }
}

impl Socket {
    /// The socket of descriptor `fd`, which it owns and closes.
    pub fn new(id: SocketId, kind: Kind, fd: i32) -> Socket {
        Socket(Arc::new(SocketData {
            id,
            kind,
            fd,
            state: Mutex::new(State {
                closed: false,
                released: false,
                busy: [false; 2],
            }),
            turn: Condvar::new(),
        }))
    }

    /// The socket that a trace names: an id and no descriptor.
    pub fn recorded(id: SocketId, kind: Kind) -> Socket {
        Socket::new(id, kind, -1)
    }

    pub fn id(&self) -> &SocketId {
        &self.0.id
    }

    pub fn kind(&self) -> Kind {
        self.0.kind
    }

    /// The descriptor; valid while this task uses a direction (`acquire`).
    pub fn fd(&self) -> i32 {
        self.0.fd
    }

    /// The address of the allocation, for tests of counts.
    pub fn as_ptr(&self) -> *const u8 {
        Arc::as_ptr(&self.0).cast()
    }

    /// How many values refer to the socket.
    pub fn count(&self) -> usize {
        Arc::strong_count(&self.0)
    }

    /// Waits until direction `dir` is free and takes it for this thread. `false` when the
    /// socket is closed.
    pub fn acquire_blocking(&self, dir: Dir) -> bool {
        let mut s = lock(&self.0.state);
        loop {
            if s.closed {
                return false;
            }
            if !s.busy[dir as usize] {
                s.busy[dir as usize] = true;
                return true;
            }
            s = self.0.turn.wait(s).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Gives up direction `dir`, which this thread took. When the socket is closed and no
    /// direction is busy, closes the descriptor.
    pub fn release(&self, dir: Dir) {
        let mut s = lock(&self.0.state);
        s.busy[dir as usize] = false;
        self.release_fd(&mut s);
        drop(s);
        self.0.turn.notify_all();
    }

    /// Whether the socket is closed.
    pub fn is_closed(&self) -> bool {
        lock(&self.0.state).closed
    }

    /// Closes the socket: every operation returns `Err` from now on, and a call that
    /// waits in the system for it returns (`shutdown`). The descriptor is closed when no
    /// direction is busy. A second close does nothing.
    pub fn close(&self) {
        let mut s = lock(&self.0.state);
        if s.closed {
            return;
        }
        s.closed = true;
        if self.0.fd >= 0 && !s.released && s.busy.iter().any(|&b| b) {
            // SAFETY: `shutdown` has no memory precondition; the descriptor is open, as
            // it is released only below or by the last user.
            unsafe { libc::shutdown(self.0.fd, libc::SHUT_RDWR) };
        }
        self.release_fd(&mut s);
        drop(s);
        self.0.turn.notify_all();
    }

    /// Closes the descriptor when the socket is closed, no direction is busy, and it was
    /// not closed before.
    fn release_fd(&self, s: &mut State) {
        if s.closed && !s.released && !s.busy.iter().any(|&b| b) {
            s.released = true;
            close_fd(self.0.fd);
        }
    }
}

impl Drop for SocketData {
    /// The last value that referred to the socket is gone: it is closed, and no task uses
    /// it.
    fn drop(&mut self) {
        let s = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        if !s.released {
            s.released = true;
            close_fd(self.fd);
        }
    }
}

fn close_fd(fd: i32) {
    if fd >= 0 {
        // SAFETY: `fd` is the socket's own descriptor, open until this call, and nothing
        // uses it any more (`release_fd`, `drop`).
        unsafe { libc::close(fd) };
    }
}

/// The system's message for the last error, without the trailing `(os error N)`.
fn last_error() -> String {
    message(&std::io::Error::last_os_error())
}

fn message(e: &std::io::Error) -> String {
    let full = e.to_string();
    match full.rfind(" (os error ") {
        Some(i) => full[..i].to_string(),
        None => full,
    }
}

/// The addresses that `address`, `host:port`, names: an IPv4 or IPv6 literal
/// (`127.0.0.1:80`, `[::1]:80`) without the resolver, or a name, which the system's
/// resolver turns into addresses (`resolve`).
pub enum Address {
    Literal(SocketAddr),
    Name(String),
}

/// Reads `address`: a literal, or a name for `resolve`. `Err` when it is not `host:port`.
pub fn address(address: &str) -> Result<Address, String> {
    if let Ok(a) = address.parse::<SocketAddr>() {
        return Ok(Address::Literal(a));
    }
    match address.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && port.parse::<u16>().is_ok() => {
            Ok(Address::Name(address.to_string()))
        }
        _ => Err(format!(
            "`{address}` is not an address of the form host:port"
        )),
    }
}

/// The addresses of `name`, `host:port`, from the system's resolver, which may wait for
/// the network: it runs on a thread for blocking calls (`crate::blocking`).
pub fn resolve(name: &str) -> Result<Vec<SocketAddr>, String> {
    let found: Vec<SocketAddr> = name
        .to_socket_addrs()
        .map_err(|e| format!("cannot find `{name}`: {}", message(&e)))?
        .collect();
    if found.is_empty() {
        return Err(format!("cannot find `{name}`: it has no address"));
    }
    Ok(found)
}

/// A C socket address for `a`, and its length.
fn sockaddr(a: &SocketAddr) -> (libc::sockaddr_storage, libc::socklen_t) {
    // SAFETY: `sockaddr_storage` is a C struct of integers, for which all zeros is a value.
    let mut storage: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let len = match a {
        SocketAddr::V4(v4) => {
            let sin = libc::sockaddr_in {
                #[cfg(target_os = "macos")]
                sin_len: std::mem::size_of::<libc::sockaddr_in>() as u8,
                sin_family: libc::AF_INET as libc::sa_family_t,
                sin_port: v4.port().to_be(),
                sin_addr: libc::in_addr {
                    s_addr: u32::from_ne_bytes(v4.ip().octets()),
                },
                sin_zero: [0; 8],
            };
            // SAFETY: `sockaddr_storage` is larger than `sockaddr_in` and aligned for it.
            unsafe { std::ptr::write((&raw mut storage).cast(), sin) };
            std::mem::size_of::<libc::sockaddr_in>()
        }
        SocketAddr::V6(v6) => {
            let sin6 = libc::sockaddr_in6 {
                #[cfg(target_os = "macos")]
                sin6_len: std::mem::size_of::<libc::sockaddr_in6>() as u8,
                sin6_family: libc::AF_INET6 as libc::sa_family_t,
                sin6_port: v6.port().to_be(),
                sin6_flowinfo: v6.flowinfo(),
                sin6_addr: libc::in6_addr {
                    s6_addr: v6.ip().octets(),
                },
                sin6_scope_id: v6.scope_id(),
            };
            // SAFETY: as for `sockaddr_in`.
            unsafe { std::ptr::write((&raw mut storage).cast(), sin6) };
            std::mem::size_of::<libc::sockaddr_in6>()
        }
    };
    (storage, len as libc::socklen_t)
}

/// The address in `storage`, which the system wrote.
fn from_sockaddr(storage: &libc::sockaddr_storage) -> Option<SocketAddr> {
    match storage.ss_family as i32 {
        libc::AF_INET => {
            // SAFETY: the family says the system wrote a `sockaddr_in`.
            let sin: &libc::sockaddr_in = unsafe { &*(storage as *const _ as *const _) };
            let ip = std::net::Ipv4Addr::from(sin.sin_addr.s_addr.to_ne_bytes());
            Some(SocketAddr::from((ip, u16::from_be(sin.sin_port))))
        }
        libc::AF_INET6 => {
            // SAFETY: the family says the system wrote a `sockaddr_in6`.
            let sin6: &libc::sockaddr_in6 = unsafe { &*(storage as *const _ as *const _) };
            let ip = std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr);
            Some(SocketAddr::V6(std::net::SocketAddrV6::new(
                ip,
                u16::from_be(sin6.sin6_port),
                sin6.sin6_flowinfo,
                sin6.sin6_scope_id,
            )))
        }
        _ => None,
    }
}

/// A new TCP socket for `a`, closed on `exec`, with no `SIGPIPE` for its writes.
fn new_socket(a: &SocketAddr) -> Result<i32, String> {
    let family = match a {
        SocketAddr::V4(_) => libc::AF_INET,
        SocketAddr::V6(_) => libc::AF_INET6,
    };
    // SAFETY: `socket` has no memory precondition.
    let fd = unsafe { libc::socket(family, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return Err(last_error());
    }
    OPENED.fetch_add(1, Ordering::Relaxed);
    if let Err(e) = prepare(fd) {
        close_fd(fd);
        return Err(e);
    }
    Ok(fd)
}

/// Makes `fd` close on `exec` and, where the system has the option, raise no `SIGPIPE`
/// when the other side closed (elsewhere each write passes `MSG_NOSIGNAL`).
fn prepare(fd: i32) -> Result<(), String> {
    // SAFETY: `fcntl` with `F_SETFD` has no memory precondition.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(last_error());
    }
    #[cfg(target_os = "macos")]
    set_option(fd, libc::SOL_SOCKET, libc::SO_NOSIGPIPE, 1)?;
    Ok(())
}

fn set_option(fd: i32, level: i32, name: i32, value: libc::c_int) -> Result<(), String> {
    // SAFETY: `value` is a `c_int` that lives for the call, and the length says so.
    let r = unsafe {
        libc::setsockopt(
            fd,
            level,
            name,
            (&raw const value).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if r < 0 {
        return Err(last_error());
    }
    Ok(())
}

/// A socket that listens on `a`: `SO_REUSEADDR`, bound, listening. `Err` with the
/// system's message.
pub fn listen(a: &SocketAddr) -> Result<i32, String> {
    let fd = new_socket(a)?;
    let done = (|| {
        set_option(fd, libc::SOL_SOCKET, libc::SO_REUSEADDR, 1)?;
        let (storage, len) = sockaddr(a);
        // SAFETY: `storage` holds an address of `len` bytes.
        if unsafe { libc::bind(fd, (&raw const storage).cast(), len) } < 0 {
            return Err(last_error());
        }
        // SAFETY: `listen` has no memory precondition.
        if unsafe { libc::listen(fd, libc::SOMAXCONN) } < 0 {
            return Err(last_error());
        }
        Ok(())
    })();
    match done {
        Ok(()) => Ok(fd),
        Err(e) => {
            close_fd(fd);
            Err(e)
        }
    }
}

/// A connected socket to `a`, waiting for the connection on this thread.
pub fn connect_blocking(a: &SocketAddr) -> Result<i32, String> {
    let fd = new_socket(a)?;
    let (storage, len) = sockaddr(a);
    loop {
        // SAFETY: `storage` holds an address of `len` bytes.
        if unsafe { libc::connect(fd, (&raw const storage).cast(), len) } == 0 {
            return Ok(fd);
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            close_fd(fd);
            return Err(message(&e));
        }
    }
}

/// The result of a system call that may not be able to go on yet.
pub enum Io<T> {
    Done(T),
    /// It would wait: the descriptor is not ready.
    Again,
    Failed(String),
}

/// Whether the last error says the call would wait. An interrupted call is tried again
/// by the caller as one that would wait is.
fn would_wait() -> Option<String> {
    let e = std::io::Error::last_os_error();
    match e.raw_os_error() {
        Some(libc::EAGAIN | libc::EINTR) => None,
        #[allow(unreachable_patterns)]
        Some(libc::EWOULDBLOCK) => None,
        _ => Some(message(&e)),
    }
}

/// Accepts a connection on the listener `fd`: the new descriptor, closed on `exec` and
/// with no `SIGPIPE`, non-blocking when `nonblocking`.
pub fn accept(fd: i32, nonblocking: bool) -> Io<i32> {
    // SAFETY: a null address asks for none.
    let c = unsafe { libc::accept(fd, std::ptr::null_mut(), std::ptr::null_mut()) };
    if c < 0 {
        return match would_wait() {
            None => Io::Again,
            Some(e) => Io::Failed(e),
        };
    }
    OPENED.fetch_add(1, Ordering::Relaxed);
    let ready = prepare(c).and_then(|()| match nonblocking {
        true => set_nonblocking(c),
        false => Ok(()),
    });
    match ready {
        Ok(()) => Io::Done(c),
        Err(e) => {
            close_fd(c);
            Io::Failed(e)
        }
    }
}

/// Makes `fd` non-blocking.
pub fn set_nonblocking(fd: i32) -> Result<(), String> {
    // SAFETY: `fcntl` with `F_GETFL` and `F_SETFL` has no memory precondition.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(last_error());
    }
    Ok(())
}

/// Reads up to `max` bytes (at most `MOST_READ`) from `fd`: the bytes, or none at the end
/// of the stream.
pub fn read(fd: i32, max: usize) -> Io<Bytes> {
    let mut buf = [0u8; MOST_READ];
    let want = max.min(MOST_READ);
    // SAFETY: `buf` has room for `want` bytes.
    let n = unsafe { libc::recv(fd, buf.as_mut_ptr().cast(), want, 0) };
    if n < 0 {
        return match would_wait() {
            None => Io::Again,
            Some(e) => Io::Failed(e),
        };
    }
    Io::Done(Bytes::from_slice(&buf[..n as usize]))
}

/// The flags of a write: no `SIGPIPE` where the socket option does not exist.
#[cfg(target_os = "macos")]
const SEND_FLAGS: i32 = 0;
#[cfg(not(target_os = "macos"))]
const SEND_FLAGS: i32 = libc::MSG_NOSIGNAL;

/// Writes some of `data` to `fd`: how many bytes went.
pub fn write(fd: i32, data: &[u8]) -> Io<usize> {
    // SAFETY: `data` is valid for its length.
    let n = unsafe { libc::send(fd, data.as_ptr().cast(), data.len(), SEND_FLAGS) };
    if n < 0 {
        return match would_wait() {
            None => Io::Again,
            Some(e) => Io::Failed(e),
        };
    }
    Io::Done(n as usize)
}

/// The local address of `fd`, as `host:port`.
pub fn local_address(fd: i32) -> Result<String, String> {
    name_of(fd, libc::getsockname)
}

/// The address of the other side of `fd`, as `host:port`.
pub fn peer_address(fd: i32) -> Result<String, String> {
    name_of(fd, libc::getpeername)
}

type NameFn = unsafe extern "C" fn(i32, *mut libc::sockaddr, *mut libc::socklen_t) -> i32;

fn name_of(fd: i32, f: NameFn) -> Result<String, String> {
    // SAFETY: as in `sockaddr`.
    let mut storage: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    // SAFETY: `storage` has room for `len` bytes.
    if unsafe { f(fd, (&raw mut storage).cast(), &mut len) } < 0 {
        return Err(last_error());
    }
    from_sockaddr(&storage)
        .map(|a| a.to_string())
        .ok_or_else(|| "the system gave an address of another family".to_string())
}

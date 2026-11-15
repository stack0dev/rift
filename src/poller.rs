//! The poller (plan 087): one thread of the process that waits for the descriptors of
//! sockets that tasks wait on, in `kqueue` on macOS and `epoll` on Linux, and tells each
//! socket when one of its directions may go on (`Watched::ready`).
//!
//! Every socket is non-blocking. A task tries its operation on its own thread; when the
//! operation would wait, the task is suspended and its socket is watched here, once per
//! direction for the life of the descriptor, edge-triggered (`EV_CLEAR`, `EPOLLET`): the
//! system reports each change, and the socket counts them (`net::Socket`), so a change
//! that comes between a try and the task's park is not lost.
//!
//! The poller holds nothing of a run. A registration names its socket by a token, an
//! index in the table of this module and a generation; the table holds a weak reference
//! to the socket, which the socket takes out (`forget`) before it closes its descriptor.
//! An event for a token that is gone, or whose socket was freed, is dropped. What a ready
//! socket does with a task that waits in it is the socket's (`net::Socket::ready`).
//!
//! The thread starts at the first watch, so a program that makes no network call, or
//! whose sockets never wait, starts none. It lives as long as the process.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

/// What the poller tells of a socket.
pub trait Watched: Send + Sync {
    /// Direction `dir` of the socket may go on: the descriptor is ready, or at its end.
    fn ready(&self, dir: crate::net::Dir);
}

/// The table of watched sockets: a weak reference to each, by token.
struct Table {
    slots: Vec<Slot>,
    free: Vec<u32>,
}

struct Slot {
    generation: u32,
    socket: Option<Weak<dyn Watched>>,
}

static TABLE: Mutex<Table> = Mutex::new(Table {
    slots: Vec::new(),
    free: Vec::new(),
});

fn table() -> MutexGuard<'static, Table> {
    TABLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How many panics reached the poller thread.
pub(crate) static PANICS: AtomicU64 = AtomicU64::new(0);

/// A token for `socket`, which the poller's events carry. Never 0.
pub fn register(socket: Weak<dyn Watched>) -> u64 {
    let mut t = table();
    let index = match t.free.pop() {
        Some(i) => i,
        None => {
            t.slots.push(Slot {
                generation: 0,
                socket: None,
            });
            (t.slots.len() - 1) as u32
        }
    };
    let slot = &mut t.slots[index as usize];
    slot.generation = slot.generation.wrapping_add(1);
    slot.socket = Some(socket);
    token(index, slot.generation)
}

fn token(index: u32, generation: u32) -> u64 {
    (u64::from(generation) << 32 | u64::from(index)) + 1
}

/// Takes the socket of `token` out of the table: an event for it is dropped from now on.
/// The socket calls it before it closes its descriptor.
pub fn forget(token: u64) {
    let (index, generation) = parts(token);
    let mut t = table();
    let slot = &mut t.slots[index as usize];
    if slot.generation == generation && slot.socket.take().is_some() {
        t.free.push(index);
    }
}

fn parts(token: u64) -> (u32, u32) {
    let t = token - 1;
    (t as u32, (t >> 32) as u32)
}

/// The socket of `token`, if it is still in the table and lives.
fn lookup(token: u64) -> Option<Arc<dyn Watched>> {
    let (index, generation) = parts(token);
    let weak = {
        let t = table();
        let slot = t.slots.get(index as usize)?;
        if slot.generation != generation {
            return None;
        }
        slot.socket.clone()?
    };
    // Upgraded with the table let go: the last reference may be this one, and the
    // socket's drop takes the table's lock (`forget`).
    weak.upgrade()
}

/// The poller of the process: the descriptor of its `kqueue` or `epoll`.
struct Poller {
    fd: i32,
}

static POLLER: OnceLock<Result<Poller, String>> = OnceLock::new();

/// The poller, started at the first call.
fn poller() -> Result<&'static Poller, String> {
    let p = POLLER.get_or_init(|| {
        let fd = sys::create()?;
        let started = std::thread::Builder::new()
            .name(crate::net::POLLER.into())
            .stack_size(256 << 10)
            .spawn(move || serve(fd));
        match started {
            Ok(_) => Ok(Poller { fd }),
            Err(e) => {
                // SAFETY: `fd` is the descriptor `create` made, which nothing else uses.
                unsafe { libc::close(fd) };
                Err(format!(
                    "cannot start the thread that waits for the network: {e}"
                ))
            }
        }
    });
    p.as_ref().map_err(String::clone)
}

/// Starts the poller thread unless it runs. A test that counts the descriptors of the
/// process calls it first: the poller's own descriptor lives as long as the process.
pub fn start() -> Result<(), String> {
    poller().map(|_| ())
}

/// Watches direction `dir` of descriptor `fd`, whose socket has token `token`, for the
/// life of the descriptor. The system reports at once a direction that is ready now.
pub fn watch(fd: i32, token: u64, dir: crate::net::Dir) -> Result<(), String> {
    let p = poller()?;
    sys::watch(p.fd, fd, token, dir)
}

/// For a test: how long the poller sleeps after the system gave it events and before it
/// tells the sockets, so that a task the events wake is made ready late. 0, and one load
/// of it per batch of events, outside tests.
static PAUSE_BEFORE_READY_MS: AtomicU64 = AtomicU64::new(0);

/// For a test: makes the poller sleep `ms` milliseconds before it tells the sockets of
/// each batch of events (`PAUSE_BEFORE_READY_MS`); 0 ends it.
#[doc(hidden)]
pub fn pause_before_ready(ms: u64) {
    PAUSE_BEFORE_READY_MS.store(ms, Ordering::Relaxed);
}

/// The loop of the poller thread: waits for events and tells each socket.
fn serve(fd: i32) {
    let mut events = sys::Events::new();
    loop {
        let n = sys::wait(fd, &mut events);
        let pause = PAUSE_BEFORE_READY_MS.load(Ordering::Relaxed);
        if pause > 0 {
            std::thread::sleep(std::time::Duration::from_millis(pause));
        }
        for i in 0..n {
            let (token, dirs) = events.get(i);
            let told = std::panic::catch_unwind(|| {
                if let Some(socket) = lookup(token) {
                    for dir in dirs.into_iter().flatten() {
                        socket.ready(dir);
                    }
                }
            });
            if told.is_err() {
                PANICS.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
mod sys {
    use crate::net::Dir;

    pub fn create() -> Result<i32, String> {
        // SAFETY: `kqueue` has no memory precondition.
        let fd = unsafe { libc::kqueue() };
        if fd < 0 {
            return Err(format!(
                "cannot wait for the network: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: `fcntl` with `F_SETFD` has no memory precondition.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        Ok(fd)
    }

    fn filter(dir: Dir) -> i16 {
        match dir {
            Dir::Read => libc::EVFILT_READ,
            Dir::Write => libc::EVFILT_WRITE,
        }
    }

    pub fn watch(kq: i32, fd: i32, token: u64, dir: Dir) -> Result<(), String> {
        // SAFETY: `kevent` is a C struct of integers and a pointer, for which all zeros is
        // a value.
        let mut change: libc::kevent = unsafe { std::mem::zeroed() };
        change.ident = fd as libc::uintptr_t;
        change.filter = filter(dir);
        change.flags = libc::EV_ADD | libc::EV_CLEAR;
        change.udata = token as usize as *mut libc::c_void;
        // SAFETY: one change, no events asked for.
        let r = unsafe { libc::kevent(kq, &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
        if r < 0 {
            return Err(format!(
                "cannot wait for the network: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    const BATCH: usize = 256;

    pub struct Events(Vec<libc::kevent>);

    impl Events {
        pub fn new() -> Events {
            // SAFETY: as in `watch`.
            Events(vec![unsafe { std::mem::zeroed() }; BATCH])
        }

        /// The token of event `i` and the direction it tells of.
        pub fn get(&self, i: usize) -> (u64, [Option<Dir>; 2]) {
            let e = &self.0[i];
            let dir = match e.filter {
                libc::EVFILT_READ => Dir::Read,
                _ => Dir::Write,
            };
            (e.udata as usize as u64, [Some(dir), None])
        }
    }

    /// Waits for events: how many `events` holds.
    pub fn wait(kq: i32, events: &mut Events) -> usize {
        loop {
            // SAFETY: `events` has room for `BATCH` events; no change is passed.
            let n = unsafe {
                libc::kevent(
                    kq,
                    std::ptr::null(),
                    0,
                    events.0.as_mut_ptr(),
                    BATCH as i32,
                    std::ptr::null(),
                )
            };
            if n >= 0 {
                return n as usize;
            }
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod sys {
    use crate::net::Dir;

    pub fn create() -> Result<i32, String> {
        // SAFETY: `epoll_create1` has no memory precondition.
        let fd = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if fd < 0 {
            return Err(format!(
                "cannot wait for the network: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(fd)
    }

    /// One registration covers both directions: the first watch adds it, edge-triggered,
    /// and a second finds it there.
    pub fn watch(ep: i32, fd: i32, token: u64, _dir: Dir) -> Result<(), String> {
        let mut event = libc::epoll_event {
            events: (libc::EPOLLIN | libc::EPOLLOUT | libc::EPOLLRDHUP | libc::EPOLLET) as u32,
            u64: token,
        };
        // SAFETY: `event` lives for the call.
        let r = unsafe { libc::epoll_ctl(ep, libc::EPOLL_CTL_ADD, fd, &mut event) };
        if r < 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::EEXIST) {
                return Ok(());
            }
            return Err(format!("cannot wait for the network: {e}"));
        }
        Ok(())
    }

    const BATCH: usize = 256;

    pub struct Events(Vec<libc::epoll_event>);

    impl Events {
        pub fn new() -> Events {
            Events(vec![libc::epoll_event { events: 0, u64: 0 }; BATCH])
        }

        /// The token of event `i` and the directions it tells of.
        pub fn get(&self, i: usize) -> (u64, [Option<Dir>; 2]) {
            let e = self.0[i];
            let bits = e.events as i32;
            let end = bits & (libc::EPOLLHUP | libc::EPOLLERR) != 0;
            let read = end || bits & (libc::EPOLLIN | libc::EPOLLRDHUP) != 0;
            let write = end || bits & libc::EPOLLOUT != 0;
            (
                e.u64,
                [read.then_some(Dir::Read), write.then_some(Dir::Write)],
            )
        }
    }

    /// Waits for events: how many `events` holds.
    pub fn wait(ep: i32, events: &mut Events) -> usize {
        loop {
            // SAFETY: `events` has room for `BATCH` events.
            let n = unsafe { libc::epoll_wait(ep, events.0.as_mut_ptr(), BATCH as i32, -1) };
            if n >= 0 {
                return n as usize;
            }
        }
    }
}

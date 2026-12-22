//! The network effect (plan 087): TCP listeners and connections.
//!
//! A `Listener` or a `Conn` is a `Value::Handle` of kind `KIND_SOCKET`, a counted handle (`Socket`) of one
//! allocation (`SocketData`): its id, its kind, its descriptor, and behind one lock
//! whether it is closed and, for each direction, who uses it. A socket that a replay
//! made from its trace has an id and no descriptor: a replay opens nothing.
//!
//! The id is made as a channel's id is (`channel::ChannelId`): the task that made the
//! socket and its number among the sockets that task made (`net_listen`, `net_accept`,
//! and `net_connect` each take the next number of their task, also when they fail). It
//! depends only on the program, so a trace names each socket the same way on every
//! thread count.
//!
//! Every socket is non-blocking. A task tries its operation on its own thread; when it
//! would wait, the task is suspended and parked in the socket, and the poller
//! (`crate::poller`) makes it ready when the descriptor may go on (`Socket::park`, whose
//! comment has the states). A task that cannot leave its thread (nothing else could run,
//! or no stack run) waits on its thread in `poll` (`wait_fd`).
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
//!
//! Half close (`net_close_write`, plan 094): the writing side is shut (`shutdown` with
//! `SHUT_WR`), so the other side reads the end of the stream, and this side still reads.
//! A write from then on returns `Err`, and so does a task that waits in a write when it
//! comes (`Socket::close_write`).

use std::collections::VecDeque;
use std::fmt;
use std::net::{SocketAddr, ToSocketAddrs};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use crate::poller::{INVALID_SOCK, RawSock, is_valid_sock};
use crate::tasks::{Run, RunPtr, TaskId};
use crate::value::Bytes;

/// The prelude's functions of the `net` effect, which the run performs itself when its
/// host takes live sockets (`host::Sockets::Live`).
pub const FUNCTIONS: [&str; 32] = [
    "net_listen",
    "net_listener_address",
    "net_accept",
    "net_connect",
    "net_read",
    "net_write",
    "net_peer_address",
    "net_close",
    "net_close_listener",
    "net_read_within",
    "net_accept_within",
    "net_connect_within",
    "net_write_within",
    "net_close_write",
    "udp_bind",
    "udp_address",
    "udp_send",
    "udp_recv",
    "udp_recv_within",
    "udp_close",
    "tls_connect",
    "tls_connect_within",
    "tls_connect_with_ca",
    "tls_upgrade",
    "tls_upgrade_with_ca",
    "tls_accept",
    "tls_accept_within",
    "tls_protocol",
    "tls_group",
    "unix_listen",
    "unix_connect",
    "unix_connect_within",
];

/// What a write returns in `Err` after `net_close_write` closed the writing side.
pub const WRITE_CLOSED: &str = "the connection is closed for writing";

/// What a call with a time limit returns in `Err` when the time ended first: the text
/// of the prelude's `timed_out()`.
pub const TIMED_OUT: &str = "timed out";

/// Whether `name` is a function of the `net` effect.
pub fn is_net(name: &str) -> bool {
    (name.starts_with("net_")
        || name.starts_with("udp_")
        || name.starts_with("tls_")
        || name.starts_with("unix_"))
        && FUNCTIONS.contains(&name)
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

/// The error of a `net_read` or a `net_read_within` (`name`) whose `max` is below 1,
/// which stops the program.
pub fn bad_max(name: &str, max: i64) -> String {
    format!("`{name}` needs a `max` of at least 1, but got {max}")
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

/// What a socket is: a `Listener`, a `Conn`, or a `UdpSocket`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Listener,
    Conn,
    Udp,
}

impl Kind {
    /// The key of a socket's JSON form in a trace: `{"conn":"#1"}`.
    pub fn key(self) -> &'static str {
        match self {
            Kind::Listener => "listener",
            Kind::Conn => "conn",
            Kind::Udp => "udp",
        }
    }

    /// What an operation on a closed socket of this kind returns.
    pub fn closed(self) -> &'static str {
        match self {
            Kind::Listener => "the listener is closed",
            Kind::Conn => "the connection is closed",
            Kind::Udp => "the UDP socket is closed",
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

/// A listener or a connection, held by a `Value::Handle` of kind `KIND_SOCKET`: a counted
/// handle.
#[derive(Clone)]
pub struct Socket(Arc<SocketData>);

/// A socket as the run's list of its sockets holds it (`tasks::Run`), which a stop closes.
pub struct WeakSocket(Weak<SocketData>);

impl WeakSocket {
    pub fn upgrade(&self) -> Option<Socket> {
        self.0.upgrade().map(Socket)
    }
}

pub struct SocketData {
    id: SocketId,
    kind: Kind,
    /// The descriptor, non-blocking, or `INVALID_SOCK` for a socket a replay made from its trace.
    fd: RawSock,
    /// Optional TLS session wrapping `fd` (`None` for plain TCP / listeners / UDP / replay).
    /// Locked only for a single non-blocking `SSL_*` call, never while parked.
    tls: Mutex<Option<crate::tls::TlsSession>>,
    /// The descriptor to wait for before a read, when a TLS session has one of its own.
    read_fd: OnceLock<RawSock>,
    state: Mutex<State>,
    /// A direction became free, or the socket was closed: for a thread that waits its
    /// turn without a stack run (`Socket::wait_turn`).
    turn: Condvar,
}

/// A task parked in a socket: its stack run, the queue of the thread to put it on, and
/// its run (`Parked::wake`).
pub struct Parked {
    pub run: RunPtr,
    pub at: usize,
    pub owner: RunRef,
}

/// The run of a parked task. Read only while the task is parked in the socket and the
/// reader holds the socket's lock: see `Socket`'s comment of the states.
pub struct RunRef(NonNull<Run<'static>>);

// SAFETY: a `RunRef` is read only under the socket's lock, while the task it belongs to
// is parked (see the table on `Socket::park`); `Run` is `Sync`.
unsafe impl Send for RunRef {}

impl RunRef {
    pub fn of(run: &Run<'_>) -> RunRef {
        RunRef(NonNull::from(run).cast())
    }
}

impl Parked {
    /// The address of the parked task's `StackRun`, for matching in `Socket::cancel_waiter`.
    pub(crate) fn run_addr(&self) -> usize {
        self.run.addr()
    }

    /// Notes in the task's stack run that the time of its wait ended, before `wake`.
    ///
    /// # Safety
    ///
    /// As for `wake`.
    unsafe fn timed_out(&self) {
        // SAFETY: as the caller guarantees: this thread took the task out of the socket
        // under its lock, so it holds the task's stack run until it wakes it.
        unsafe { self.run.note_timed_out() };
    }

    /// Puts the parked task on its thread's queue (`Run::deliver_socket`).
    ///
    /// # Safety
    ///
    /// The caller took the task out of the socket under its lock: the task waits there,
    /// so its run lives (see `Socket::park`).
    pub(crate) unsafe fn wake(self) {
        // SAFETY: as the caller guarantees.
        unsafe { self.owner.0.as_ref() }.deliver_socket(self.at, self.run);
    }
}

struct State {
    /// `net_close`, `net_close_listener`, or a stop closed it: every operation returns
    /// `Err` from now on.
    closed: bool,
    /// The descriptor was closed: the socket is closed and no direction has been used
    /// since.
    released: bool,
    /// `net_close_write` shut the writing side: every write returns `Err` from now on.
    write_closed: bool,
    /// The number of the next operation that takes a turn (`Socket::acquire`).
    next_ticket: u64,
    /// The poller cannot watch the descriptor: its message, which each operation that
    /// would wait returns.
    broken: Option<String>,
    /// The socket's token in the poller's table, or 0 before a task first waited for it.
    token: u64,
    /// How many threads wait their turn without a stack run.
    blocked: usize,
    sides: [Side; 2],
}

/// What a socket tells a `select` waiting on it when the descriptor may go on,
/// when another reader gives up its turn, or when the socket closes.
pub trait SelectWake: Send + Sync {
    /// Claims the `select` (if still armed) and schedules its task.
    fn wake_select(&self);
}

struct SelectWatcher {
    id: usize,
    wake: Arc<dyn SelectWake>,
}

/// One direction of a socket (`Dir`).
#[derive(Default)]
struct Side {
    /// The operation that uses it, by its ticket.
    owner: Option<u64>,
    /// How many times the poller said it may go on (`Socket::ready`).
    ticks: u64,
    /// The poller watches it.
    watched: bool,
    /// The task of `owner`, parked until the descriptor is ready.
    ready: Option<Parked>,
    /// The tasks that wait their turn, first in first out, each with its ticket.
    turns: VecDeque<(u64, Parked)>,
    /// `select` arms waiting for this direction to become ready, free, or closed.
    selects: Vec<SelectWatcher>,
}

/// Result of a non-blocking `Socket::try_acquire` for a `select` arm.
pub enum TryAcquired {
    /// The `select` arm holds `dir` exclusively with `ticket` for a single non-blocking try.
    Owner { ticket: u64, ticks: u64 },
    /// Another operation currently holds `dir`; wait for its `release`.
    Busy,
    /// The socket is closed.
    Closed,
    /// The poller failed to watch the descriptor.
    Broken(String),
}

impl State {
    fn busy(&self) -> bool {
        self.sides.iter().any(|s| s.owner.is_some())
    }
}

/// How `Socket::acquire` found direction `dir`.
pub enum Acquired {
    /// The operation `ticket` uses it now; the poller had said `ticks` times that it may
    /// go on.
    Owner {
        ticket: u64,
        ticks: u64,
    },
    /// Another operation uses it: `ticket` waits its turn (`SocketWait::Turn`).
    Busy {
        ticket: u64,
    },
    Closed,
    /// The direction is writing, and `net_close_write` shut it.
    WriteClosed,
}

/// What a task waits for in a socket.
#[derive(Clone, Copy, Debug)]
pub enum SocketWait {
    /// Its turn, as operation `ticket`.
    Turn(u64),
    /// The descriptor to be ready, after the poller said `ticks` times that it may go on.
    Ready(u64),
}

/// How a task that waited in a socket finds it (`Socket::resumed`).
pub enum Resumed {
    /// It may try again: the poller has said this many times that it may go on.
    Go(u64),
    /// The socket was closed.
    Closed,
    /// The poller cannot watch the descriptor.
    Broken(String),
    /// The task waited to write, and `net_close_write` shut the writing side.
    WriteClosed,
}

/// How `Socket::release` found the socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Released {
    Open,
    /// A close came while the operation was in the system.
    Closed,
    /// The direction is writing, and `net_close_write` shut it while the operation was
    /// in the system.
    WriteClosed,
}

/// The name of the poller thread, which tests count.
pub const POLLER: &str = "rift-poller";

/// How many panics reached the poller thread in this process: 0 unless the runtime has a
/// bug. The tests assert it.
pub fn poller_panics() -> u64 {
    crate::poller::PANICS.load(Ordering::Relaxed)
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

// SAFETY: `into_raw` gives up the socket's reference as the data pointer of its `Arc`,
// aligned to 8 (`SocketData` holds a `Mutex`), and `from_raw` takes that reference back.
unsafe impl crate::handle::Opaque for Socket {
    const KIND: usize = crate::handle::KIND_SOCKET;
    #[inline(always)]
    fn into_raw(self) -> *const () {
        Arc::into_raw(self.0).cast()
    }
    #[inline(always)]
    unsafe fn from_raw(p: *const ()) -> Socket {
        // SAFETY: `p` came from `into_raw`, which kept the reference.
        Socket(unsafe { Arc::from_raw(p.cast()) })
    }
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

/// The states of a direction for a task that waits in it, and what each event does,
/// each under the socket's lock (`State`). The events: the task parks (`park`, on the
/// thread that resumed it, after it was suspended), the poller says the descriptor may
/// go on (`ready`), the operation that holds the direction ends (`release`), the socket
/// is closed (`close`: `net_close`, a drop, or a stop of the run), and the resumed task
/// looks (`resumed`).
///
/// | waits for | park                       | ready          | release     | close        |
/// |-----------|----------------------------|----------------|-------------|--------------|
/// | Ready(t)  | ticks != t or closed: wake; else parked in `ready` | ticks + 1; parked: wake | ! the parked task holds it | parked: wake |
/// | Turn(k)   | free or closed: wake (free: k holds it); else in `turns` | (nothing) | first of `turns`: k holds it, wake | every `turns`: wake |
///
/// A woken task goes on its thread's queue (`Run::deliver_socket`) and, once resumed,
/// takes the lock (`resumed`) before it goes on. Each parked task is taken out of the
/// socket exactly once, by the event that wakes it, under the lock.
///
/// `close_write` (`net_close_write`) is a close for the tasks that wait to write only:
/// it wakes the task parked for the descriptor in the writing direction and every task
/// in its `turns`, and each finds `Resumed::WriteClosed`. A park after it does not link
/// a task that waits to write.
///
/// A wait with a time limit (plan 094) has a timer of the poller, set before the task
/// is suspended, whose target is the socket with the direction and the ticket of the
/// operation (`expired`). The time is one more event, under the same lock, so of the
/// time and any other event one takes the parked task out, and the other finds it gone:
///
/// | waits for | park, timer gone | time (`expired`)                  | any other event after the time |
/// |-----------|------------------|-----------------------------------|--------------------------------|
/// | Ready(t)  | wake             | parked: out of `ready`, timed out, wake; not parked: nothing | finds no task parked |
/// | Turn(k)   | wake             | in `turns`: out of it, timed out, wake; not there: nothing   | finds no `k` in `turns` |
///
/// "Timer gone" at the park: the timer is no longer in the poller's table (`is_set`),
/// because its time came, or a stop ended it, before the task was parked; `expired`
/// found nothing to take out then, so the park does not link the task. A task woken as
/// timed out (`Parked::timed_out`) returns `Err("timed out")`; it held no turn when it
/// waited for one, and gives up the direction when it held it, which hands the turn on
/// (`release`). The descriptor is not touched, so bytes that come later are there for
/// the next read. A task woken by another event tries its operation again, and when it
/// would wait again it looks at the clock first: one deadline covers the whole call.
/// The timer of a wait that another event ended is taken out by the resumed task
/// (`poller::cancel`), without this lock. When the poller took the timer out at the same
/// moment, `expired` comes after the task went on: it finds the ticket in no list, or,
/// when the same operation waits again, ends that wait, whose deadline is the same and
/// has passed. A wait without a time limit sets no timer and reads none of this.
///
/// Why the poller, or a thread that closes or releases, never reaches a run that is
/// gone: it reads a parked task's run (`RunRef`) only while it holds the lock and takes
/// the task out of the socket. While a task is parked, its stack run lives and waits, so
/// its run lives (a run ends only when no stack run lives); the task, once resumed, takes
/// the lock before it goes on, so the run lives until the waker let the lock go. A
/// socket that outlives its run (a value of a cycle that a stopped run leaked) has no
/// task parked in it: a stop closes every socket of the run (`tasks::Run::stop_by`),
/// which wakes each parked task, and a socket made after the stop is closed when it is
/// made. The poller's table holds no socket alive (`crate::poller`).
impl Socket {
    /// The socket of descriptor `fd`, which it takes and closes.
    pub fn new(id: SocketId, kind: Kind, fd: Fd) -> Socket {
        Socket::with_fd(id, kind, fd.into_raw())
    }

    /// Take an idle stream for a TLS handshake. Close all plain handles before TLS starts.
    pub(crate) fn take_for_tls(&self) -> Result<Fd, String> {
        let mut state = lock(&self.0.state);
        if state.closed || !is_valid_sock(self.fd()) {
            return Err(self.kind().closed().into());
        }
        if state.write_closed {
            return Err(WRITE_CLOSED.into());
        }
        if state.busy() || state.blocked != 0 || state.sides.iter().any(|s| !s.selects.is_empty()) {
            return Err("the connection is in use".into());
        }
        if self.is_tls() {
            return Err("the connection already uses TLS".into());
        }
        // Use a new descriptor so the TLS socket has its own poller registration.
        #[cfg(unix)]
        let fd = {
            use std::os::fd::{BorrowedFd, IntoRawFd};
            // SAFETY: the state lock keeps the open descriptor alive during the copy.
            unsafe { BorrowedFd::borrow_raw(self.fd()) }
                .try_clone_to_owned()
                .map_err(|e| e.to_string())?
                .into_raw_fd()
        };
        #[cfg(windows)]
        let fd = {
            use std::os::windows::io::{BorrowedSocket, IntoRawSocket};
            // SAFETY: the state lock keeps the open socket alive during the copy.
            unsafe { BorrowedSocket::borrow_raw(self.fd() as _) }
                .try_clone_to_owned()
                .map_err(|e| e.to_string())?
                .into_raw_socket() as RawSock
        };
        state.closed = true;
        self.release_fd(&mut state);
        Ok(Fd(fd))
    }

    /// The socket of the descriptor `fd`, or of none for `INVALID_SOCK`.
    fn with_fd(id: SocketId, kind: Kind, fd: RawSock) -> Socket {
        Socket(Arc::new(SocketData {
            id,
            kind,
            fd,
            tls: Mutex::new(None),
            read_fd: OnceLock::new(),
            state: Mutex::new(State {
                closed: false,
                released: false,
                write_closed: false,
                next_ticket: 0,
                broken: None,
                token: 0,
                blocked: 0,
                sides: [Side::default(), Side::default()],
            }),
            turn: Condvar::new(),
        }))
    }

    /// Attaches a TLS session to this connection before it is exposed to the program.
    pub fn attach_tls(&self, session: crate::tls::TlsSession) {
        if let Some(fd) = session.read_fd() {
            let _ = self.0.read_fd.set(fd);
        }
        *lock(&self.0.tls) = Some(session);
    }

    /// Whether this connection carries an attached TLS session.
    pub fn is_tls(&self) -> bool {
        lock(&self.0.tls).is_some()
    }

    /// Runs `f` with the attached TLS session, if any. Never holds `state` while running `f`.
    pub fn with_tls<R>(&self, f: impl FnOnce(&mut crate::tls::TlsSession) -> R) -> Option<R> {
        let mut guard = lock(&self.0.tls);
        guard.as_mut().map(f)
    }

    /// The socket that a trace names: an id and no descriptor.
    pub fn recorded(id: SocketId, kind: Kind) -> Socket {
        Socket::with_fd(id, kind, INVALID_SOCK)
    }

    pub fn id(&self) -> &SocketId {
        &self.0.id
    }

    pub fn kind(&self) -> Kind {
        self.0.kind
    }

    /// The descriptor; valid while an operation of this thread holds a direction.
    pub fn fd(&self) -> RawSock {
        self.0.fd
    }

    /// The descriptor that tells when direction `dir` may go on; valid as `fd` is.
    pub fn wait_fd(&self, dir: Dir) -> RawSock {
        match dir {
            Dir::Read => *self.0.read_fd.get().unwrap_or(&self.0.fd),
            Dir::Write => self.0.fd,
        }
    }

    /// The address of the allocation, for tests of counts.
    pub fn as_ptr(&self) -> *const u8 {
        Arc::as_ptr(&self.0).cast()
    }

    /// How many values refer to the socket.
    pub fn count(&self) -> usize {
        Arc::strong_count(&self.0)
    }

    pub fn downgrade(&self) -> WeakSocket {
        WeakSocket(Arc::downgrade(&self.0))
    }

    /// Non-blocking acquire for a `select` arm: takes `dir` only when it is immediately free.
    pub fn try_acquire(&self, dir: Dir) -> TryAcquired {
        let mut s = lock(&self.0.state);
        if s.closed {
            return TryAcquired::Closed;
        }
        if let Some(e) = &s.broken {
            return TryAcquired::Broken(e.clone());
        }
        let side = &mut s.sides[dir as usize];
        if side.owner.is_some() {
            return TryAcquired::Busy;
        }
        let ticket = s.next_ticket;
        s.next_ticket += 1;
        let side = &mut s.sides[dir as usize];
        side.owner = Some(ticket);
        TryAcquired::Owner {
            ticket,
            ticks: side.ticks,
        }
    }

    /// Current readiness tick count for `dir` (used when TLS `net_read` wants write readiness).
    pub fn ticks(&self, dir: Dir) -> u64 {
        lock(&self.0.state).sides[dir as usize].ticks
    }

    /// Registers a `select` arm watcher on `dir`. Returns `false` if the arm should wake
    /// immediately (socket closed/broken, a readiness event already arrived since
    /// `waited_ticks`, or a busy direction is now free).
    pub fn park_select(
        &self,
        dir: Dir,
        waited_ticks: Option<u64>,
        id: usize,
        wake: Arc<dyn SelectWake>,
    ) -> bool {
        let mut s = lock(&self.0.state);
        if s.closed || s.broken.is_some() {
            return false;
        }
        match waited_ticks {
            None => {
                // Was busy when polled; if it became free in the meantime, retry now.
                if s.sides[dir as usize].owner.is_none() {
                    return false;
                }
            }
            Some(ticks) => {
                if s.sides[dir as usize].ticks != ticks {
                    return false;
                }
                if !s.sides[dir as usize].watched
                    && let Err(e) = self.watch(&mut s, dir)
                {
                    s.broken = Some(e);
                    return false;
                }
            }
        }
        s.sides[dir as usize]
            .selects
            .push(SelectWatcher { id, wake });
        true
    }

    /// Removes the `select` watcher with `id` from `dir` when the `select` wakes.
    pub fn remove_select(&self, dir: Dir, id: usize) {
        let mut s = lock(&self.0.state);
        let selects = &mut s.sides[dir as usize].selects;
        if let Some(pos) = selects.iter().position(|w| w.id == id) {
            selects.swap_remove(pos);
        }
    }

    /// Takes direction `dir` for a new operation, or a ticket to wait its turn.
    pub fn acquire(&self, dir: Dir) -> Acquired {
        let mut s = lock(&self.0.state);
        if s.closed {
            return Acquired::Closed;
        }
        if dir == Dir::Write && s.write_closed {
            return Acquired::WriteClosed;
        }
        let ticket = s.next_ticket;
        s.next_ticket += 1;
        let side = &mut s.sides[dir as usize];
        match side.owner {
            Some(_) => Acquired::Busy { ticket },
            None => {
                side.owner = Some(ticket);
                Acquired::Owner {
                    ticket,
                    ticks: side.ticks,
                }
            }
        }
    }

    /// Parks `parked`, a task suspended while it waited for `waiting` on direction `dir`
    /// (the table on `Socket`), with the timer `timer` when its wait has a time limit.
    /// `Err` with it when it can go on at once: the caller puts it on a queue.
    pub fn park(
        &self,
        dir: Dir,
        waiting: SocketWait,
        parked: Parked,
        timer: Option<crate::poller::TimerId>,
    ) -> Result<(), Parked> {
        let mut s = lock(&self.0.state);
        if s.closed || s.broken.is_some() || (dir == Dir::Write && s.write_closed) {
            return Err(parked);
        }
        // The time came, or a stop ended the timer, before this park: nothing would
        // wake the task for it.
        if timer.is_some_and(|t| !crate::poller::is_set(t)) {
            return Err(parked);
        }
        match waiting {
            SocketWait::Turn(ticket) => {
                let side = &mut s.sides[dir as usize];
                if side.owner.is_none() {
                    side.owner = Some(ticket);
                    return Err(parked);
                }
                side.turns.push_back((ticket, parked));
                Ok(())
            }
            SocketWait::Ready(ticks) => {
                if s.sides[dir as usize].ticks != ticks {
                    return Err(parked);
                }
                if !s.sides[dir as usize].watched
                    && let Err(e) = self.watch(&mut s, dir)
                {
                    s.broken = Some(e);
                    return Err(parked);
                }
                let side = &mut s.sides[dir as usize];
                debug_assert!(side.ready.is_none(), "one task waits for a direction");
                side.ready = Some(parked);
                Ok(())
            }
        }
    }

    /// Has the poller watch direction `dir` of the descriptor, for its life. The poller
    /// reports a direction that is ready now at once, as a change.
    fn watch(&self, s: &mut State, dir: Dir) -> Result<(), String> {
        if s.token == 0 {
            let weak: Weak<dyn crate::poller::Watched> = Arc::downgrade(&self.0) as _;
            s.token = crate::poller::register(weak);
        }
        crate::poller::watch(self.wait_fd(dir), s.token, dir)?;
        s.sides[dir as usize].watched = true;
        Ok(())
    }

    /// Takes a task parked in direction `dir` whose `StackRun` address is `run_addr` out
    /// of the socket, so cancellation can wake it without holding the socket lock.
    pub fn cancel_waiter(&self, dir: Dir, run_addr: usize) -> Option<Parked> {
        let mut s = lock(&self.0.state);
        let side = &mut s.sides[dir as usize];
        if side
            .ready
            .as_ref()
            .is_some_and(|p| p.run_addr() == run_addr)
        {
            return side.ready.take();
        }
        let at = side
            .turns
            .iter()
            .position(|(_, p)| p.run_addr() == run_addr);
        at.and_then(|i| side.turns.remove(i)).map(|(_, p)| p)
    }

    /// How the task of operation `ticket`, which waited in direction `dir`, finds the
    /// socket once resumed.
    /// Also whether the operation holds the direction.
    pub fn resumed(&self, dir: Dir, ticket: u64) -> (Resumed, bool) {
        let s = lock(&self.0.state);
        let side = &s.sides[dir as usize];
        let owned = side.owner == Some(ticket);
        if s.closed {
            return (Resumed::Closed, owned);
        }
        if let Some(e) = &s.broken {
            return (Resumed::Broken(e.clone()), owned);
        }
        if dir == Dir::Write && s.write_closed {
            return (Resumed::WriteClosed, owned);
        }
        // A task that does not hold its turn here waited for it with a time limit, and
        // the time ended.
        (Resumed::Go(side.ticks), owned)
    }

    /// Waits on this thread, which has no stack run to suspend, until operation `ticket`
    /// holds direction `dir`, the socket is closed, or the clock of the timers is at
    /// `deadline`: `true` when it holds it.
    pub fn wait_turn(&self, dir: Dir, ticket: u64, deadline: Option<u64>) -> bool {
        let mut s = lock(&self.0.state);
        s.blocked += 1;
        let got = loop {
            if s.closed || (dir == Dir::Write && s.write_closed) {
                break false;
            }
            let side = &mut s.sides[dir as usize];
            if side.owner.is_none() {
                side.owner = Some(ticket);
                break true;
            }
            s = match deadline {
                None => (self.0.turn.wait(s)).unwrap_or_else(PoisonError::into_inner),
                Some(at) => {
                    let now = crate::poller::now();
                    if now >= at {
                        break false;
                    }
                    let left = std::time::Duration::from_nanos(at - now);
                    (self.0.turn.wait_timeout(s, left))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        };
        s.blocked -= 1;
        got
    }

    /// The socket as the target of a timer of the poller (`expired`).
    pub fn expires(&self) -> Arc<dyn crate::poller::Expires> {
        self.0.clone()
    }

    /// Operation `ticket` gives up direction `dir`: the first task that waits its turn
    /// takes it. When the socket is closed and no direction is used, closes the
    /// descriptor. Whether the socket was closed, or its writing side shut: a close that
    /// came while the operation was in the system (whose `shutdown` it may have seen as
    /// the end of the stream, or as a failed write) makes the operation fail.
    pub fn release(&self, dir: Dir, ticket: u64) -> Released {
        let mut s = lock(&self.0.state);
        let found = match (s.closed, dir == Dir::Write && s.write_closed) {
            (true, _) => Released::Closed,
            (false, true) => Released::WriteClosed,
            (false, false) => Released::Open,
        };
        let side = &mut s.sides[dir as usize];
        debug_assert_eq!(side.owner, Some(ticket), "only the holder gives up a turn");
        side.owner = None;
        let mut wake_selects = Vec::new();
        if found == Released::Open
            && let Some((next, parked)) = side.turns.pop_front()
        {
            side.owner = Some(next);
            // SAFETY: this thread holds the lock and took the task out of the socket.
            unsafe { parked.wake() };
        } else if found == Released::Open && !side.selects.is_empty() {
            wake_selects = std::mem::take(&mut side.selects);
        }
        let blocked = s.blocked > 0;
        self.release_fd(&mut s);
        drop(s);
        if blocked {
            self.0.turn.notify_all();
        }
        for w in wake_selects {
            w.wake.wake_select();
        }
        found
    }

    /// Shuts the writing side (`net_close_write`): the other side reads the end of the
    /// stream, and this side can still read. Every write returns `Err` from now on, and
    /// each task that waits to write, for the descriptor or for its turn, is woken and
    /// gets `Err` too (`Resumed::WriteClosed`); one whose write is in the system finds
    /// it when it gives up its turn (`Released::WriteClosed`). A second call, and a call
    /// on a closed socket, does nothing.
    pub fn close_write(&self) {
        let mut s = lock(&self.0.state);
        if s.closed || s.write_closed {
            return;
        }
        s.write_closed = true;
        let side = &mut s.sides[Dir::Write as usize];
        let woken = side.ready.take().into_iter();
        let turns = std::mem::take(&mut side.turns).into_iter().map(|(_, p)| p);
        for parked in woken.chain(turns) {
            // SAFETY: this thread holds the lock and took the task out of the socket.
            unsafe { parked.wake() };
        }
        if is_valid_sock(self.0.fd) {
            if let Some(session) = lock(&self.0.tls).as_mut() {
                session.shutdown_best_effort();
            }
            shutdown_write(self.0.fd);
        }
        let blocked = s.blocked > 0;
        drop(s);
        if blocked {
            self.0.turn.notify_all();
        }
    }

    /// The directions in which a task waits for the descriptor, each with its descriptor
    /// (`tasks::Run::strand_unless_ready`).
    pub fn waited_for(&self) -> Vec<(Dir, RawSock)> {
        let s = lock(&self.0.state);
        if s.closed || !is_valid_sock(self.0.fd) {
            return Vec::new();
        }
        [Dir::Read, Dir::Write]
            .into_iter()
            .filter(|&d| {
                let side = &s.sides[d as usize];
                side.ready.is_some() || !side.selects.is_empty()
            })
            .map(|d| (d, self.wait_fd(d)))
            .collect()
    }

    /// Direction `dir` may go on, as the poller would say: wakes the task that waits there.
    pub fn ready(&self, dir: Dir) {
        crate::poller::Watched::ready(&*self.0, dir);
    }

    /// Whether the socket is closed.
    pub fn is_closed(&self) -> bool {
        lock(&self.0.state).closed
    }

    /// Closes the socket: every operation returns `Err` from now on, each task that waits
    /// in it is woken, and a thread that waits in the system for the descriptor returns
    /// (`shutdown`). The descriptor is closed when no direction is used. A second close
    /// does nothing.
    pub fn close(&self) {
        let mut s = lock(&self.0.state);
        if s.closed {
            return;
        }
        s.closed = true;
        let mut wake_selects = Vec::new();
        for side in &mut s.sides {
            let woken = side.ready.take().into_iter();
            let turns = std::mem::take(&mut side.turns).into_iter().map(|(_, p)| p);
            for parked in woken.chain(turns) {
                // SAFETY: this thread holds the lock and took the task out of the socket.
                unsafe { parked.wake() };
            }
            wake_selects.append(&mut side.selects);
        }
        if is_valid_sock(self.0.fd) && s.busy() {
            shutdown_both(self.0.fd);
        }
        let blocked = s.blocked > 0;
        self.release_fd(&mut s);
        drop(s);
        if blocked {
            self.0.turn.notify_all();
        }
        for w in wake_selects {
            w.wake.wake_select();
        }
    }

    /// The address of the socket (`peer` false) or of its other side, as `host:port`, or
    /// the empty text when it is closed. Under the lock, so the descriptor stays open.
    pub fn address(&self, peer: bool) -> String {
        let s = lock(&self.0.state);
        if s.closed || !is_valid_sock(self.0.fd) {
            return String::new();
        }
        let shown = sock_address(self.0.fd, peer).unwrap_or_default();
        drop(s);
        shown
    }

    /// Negotiated TLS protocol version (e.g. `"TLSv1.3"`), or `""` for plain TCP / closed sockets.
    pub fn tls_protocol(&self) -> String {
        if lock(&self.0.state).closed {
            return String::new();
        }
        self.with_tls(|tls| tls.protocol()).unwrap_or_default()
    }

    /// Negotiated TLS key-exchange group (e.g. `"X25519MLKEM768"`), or `""` for plain TCP / closed sockets.
    pub fn tls_group(&self) -> String {
        if lock(&self.0.state).closed {
            return String::new();
        }
        self.with_tls(|tls| tls.group()).unwrap_or_default()
    }

    /// Closes the descriptor when the socket is closed, no direction is used, and it was
    /// not closed before. The poller forgets it first.
    fn release_fd(&self, s: &mut State) {
        if s.closed && !s.released && !s.busy() {
            s.released = true;
            if s.token != 0 {
                crate::poller::forget(s.token);
            }
            self.0.end_tls();
            close_fd(self.0.fd);
        }
    }
}

impl SocketData {
    /// Ends the TLS session, if there is one, before the descriptor is closed: the other
    /// side is told that the stream is whole.
    fn end_tls(&self) {
        if let Some(mut session) = lock(&self.tls).take() {
            session.shutdown_best_effort();
        }
    }
}

impl crate::poller::Watched for SocketData {
    /// The poller says direction `dir` may go on: counts it, and wakes the task that
    /// waits for the descriptor there.
    fn ready(&self, dir: Dir) {
        let mut s = lock(&self.state);
        let side = &mut s.sides[dir as usize];
        side.ticks += 1;
        if let Some(parked) = side.ready.take() {
            // SAFETY: this thread holds the lock and took the task out of the socket.
            unsafe { parked.wake() };
        }
        let wake_selects = std::mem::take(&mut side.selects);
        drop(s);
        for w in wake_selects {
            w.wake.wake_select();
        }
    }
}

impl crate::poller::Expires for SocketData {
    /// The time of a wait of operation `ticket` in direction `dir` ended (the table on
    /// `Socket`): a task parked for it is taken out and woken as timed out.
    fn expired(&self, _: crate::poller::TimerId, dir: usize, ticket: u64) {
        let mut s = lock(&self.state);
        let side = &mut s.sides[dir];
        let parked = match side.owner == Some(ticket) {
            true => side.ready.take(),
            false => {
                let at = side.turns.iter().position(|&(t, _)| t == ticket);
                at.and_then(|i| side.turns.remove(i)).map(|(_, p)| p)
            }
        };
        if let Some(parked) = parked {
            // SAFETY: this thread holds the lock and took the task out of the socket.
            unsafe {
                parked.timed_out();
                parked.wake();
            }
        }
    }
}

impl Drop for SocketData {
    /// The last value that referred to the socket is gone: it is closed, and no task uses
    /// it.
    fn drop(&mut self) {
        let s = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        debug_assert!(!s.busy(), "a socket in use has a value that refers to it");
        if !s.released {
            s.released = true;
            if s.token != 0 {
                crate::poller::forget(s.token);
            }
            self.end_tls();
            close_fd(self.fd);
        }
    }
}

/// Waits on this thread until descriptor `fd` may go on in direction `dir`, or is at its
/// end, or, with `deadline`, until the clock of the timers is there: for a task that has
/// no stack run to suspend, or when nothing else could run.
pub fn wait_fd(fd: RawSock, dir: Dir, deadline: Option<u64>) {
    // The time left in milliseconds, rounded up, so the wait does not end early; a
    // longer one than `poll` takes is waited for in parts by the caller's loop.
    let ms = deadline.map_or(-1, |at| {
        let left = at.saturating_sub(crate::poller::now()).div_ceil(1_000_000);
        left.min(i32::MAX as u64) as i32
    });
    let _ = crate::poller::poll_ready(&[(fd, dir)], ms);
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

/// A descriptor that no `Socket` owns yet: it closes it when it is dropped, until
/// `Socket::new` takes it (`into_raw`). Every descriptor the system gives is held in one
/// from the call that made it, so no path drops a bare number: an accepted connection
/// whose listener was closed meanwhile is closed with the result that holds it.
pub struct Fd(RawSock);

impl Fd {
    /// The number, for a system call; this `Fd` still owns it.
    pub fn raw(&self) -> RawSock {
        self.0
    }

    /// The number, which the caller owns from now on.
    fn into_raw(self) -> RawSock {
        let fd = self.0;
        std::mem::forget(self);
        fd
    }
}

impl Drop for Fd {
    fn drop(&mut self) {
        close_fd(self.0);
    }
}

/// The result of a system call that may not be able to go on yet.
pub enum Io<T> {
    Done(T),
    /// It would wait: the descriptor is not ready.
    Again,
    Failed(String),
}

/// For a test: how long `accept` sleeps after the system gave it a descriptor, so that a
/// close of the listener by another task comes while the call is in the system. 0, and
/// one load of it per accepted connection, outside tests.
static PAUSE_AFTER_ACCEPT_MS: AtomicU64 = AtomicU64::new(0);

/// For a test: makes each accept sleep `ms` milliseconds after the system gave it a
/// descriptor (`PAUSE_AFTER_ACCEPT_MS`); 0 ends it.
#[doc(hidden)]
pub fn pause_after_accept(ms: u64) {
    PAUSE_AFTER_ACCEPT_MS.store(ms, Ordering::Relaxed);
}

pub use os_net::{
    accept, connect, connected, listen, read, udp_bind, udp_recv, udp_send, unix_connect,
    unix_listen, write,
};
use os_net::{close_fd, shutdown_both, shutdown_write, sock_address};

#[cfg(unix)]
mod os_net {
    use super::*;

    pub fn close_fd(fd: i32) {
        if fd >= 0 {
            // SAFETY: `fd` is the socket's own descriptor, open until this call, and nothing
            // uses it any more (`release_fd`, `drop`).
            unsafe { libc::close(fd) };
        }
    }

    pub fn shutdown_write(fd: i32) {
        // SAFETY: `shutdown` has no memory precondition; the caller holds the lock while open.
        unsafe { libc::shutdown(fd, libc::SHUT_WR) };
    }

    pub fn shutdown_both(fd: i32) {
        // SAFETY: `shutdown` has no memory precondition; the descriptor is open while busy.
        unsafe { libc::shutdown(fd, libc::SHUT_RDWR) };
    }

    pub fn sock_address(fd: i32, peer: bool) -> Result<String, String> {
        let f: NameFn = match peer {
            true => libc::getpeername,
            false => libc::getsockname,
        };
        name_of(fd, f)
    }

    /// The system's message for the last error, without the trailing `(os error N)`.
    fn last_error() -> String {
        message(&std::io::Error::last_os_error())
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

    /// A new non-blocking TCP socket for `a` (`prepare`).
    fn new_socket(a: &SocketAddr) -> Result<Fd, String> {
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
        let fd = Fd(fd);
        prepare(fd.raw())?;
        Ok(fd)
    }

    /// Makes `fd` non-blocking and closed on `exec`, and, where the system has the option,
    /// raise no `SIGPIPE` when the other side closed (elsewhere each write passes
    /// `MSG_NOSIGNAL`).
    fn prepare(fd: i32) -> Result<(), String> {
        // SAFETY: `fcntl` with `F_SETFD`, `F_GETFL`, and `F_SETFL` has no memory
        // precondition.
        unsafe {
            if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                return Err(last_error());
            }
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
                return Err(last_error());
            }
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
    pub fn listen(a: &SocketAddr) -> Result<Fd, String> {
        let fd = new_socket(a)?;
        set_option(fd.raw(), libc::SOL_SOCKET, libc::SO_REUSEADDR, 1)?;
        let (storage, len) = sockaddr(a);
        // SAFETY: `storage` holds an address of `len` bytes.
        if unsafe { libc::bind(fd.raw(), (&raw const storage).cast(), len) } < 0 {
            return Err(last_error());
        }
        // SAFETY: `listen` has no memory precondition.
        if unsafe { libc::listen(fd.raw(), libc::SOMAXCONN) } < 0 {
            return Err(last_error());
        }
        Ok(fd)
    }

    /// Starts a connection to `a`: the new socket, and whether it is connected already.
    /// When it is not, the caller waits until the descriptor may be written, then reads the
    /// result with `connected`.
    pub fn connect(a: &SocketAddr) -> Result<(Fd, bool), String> {
        let fd = new_socket(a)?;
        let (storage, len) = sockaddr(a);
        // SAFETY: `storage` holds an address of `len` bytes.
        if unsafe { libc::connect(fd.raw(), (&raw const storage).cast(), len) } == 0 {
            return Ok((fd, true));
        }
        let e = std::io::Error::last_os_error();
        match e.raw_os_error() {
            Some(libc::EINPROGRESS | libc::EINTR) => Ok((fd, false)),
            _ => Err(message(&e)),
        }
    }

    /// Whether the connection that `connect` started on `fd` is made: `Again` while it is
    /// not, `Failed` with the system's message when it was refused.
    pub fn connected(fd: i32) -> Io<()> {
        let mut error: libc::c_int = 0;
        let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        // SAFETY: `error` is a `c_int`, and `len` says so.
        let r = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_ERROR,
                (&raw mut error).cast(),
                &mut len,
            )
        };
        if r < 0 {
            return Io::Failed(last_error());
        }
        if error != 0 {
            return Io::Failed(message(&std::io::Error::from_raw_os_error(error)));
        }
        match name_of(fd, libc::getpeername) {
            Ok(_) => Io::Done(()),
            Err(_) => Io::Again,
        }
    }

    /// `None` when the last error says the call would wait, or was interrupted (the caller
    /// tries again as for one that would wait); else the system's message.
    fn would_wait() -> Option<String> {
        let e = std::io::Error::last_os_error();
        match e.raw_os_error() {
            Some(libc::EAGAIN | libc::EINTR) => None,
            #[allow(unreachable_patterns)]
            Some(libc::EWOULDBLOCK) => None,
            _ => Some(message(&e)),
        }
    }

    /// Accepts a connection on the listener `fd`: the new descriptor, prepared as every
    /// socket is (`prepare`).
    pub fn accept(fd: i32) -> Io<Fd> {
        // SAFETY: a null address asks for none.
        let c = unsafe { libc::accept(fd, std::ptr::null_mut(), std::ptr::null_mut()) };
        if c < 0 {
            return match would_wait() {
                None => Io::Again,
                Some(e) => Io::Failed(e),
            };
        }
        OPENED.fetch_add(1, Ordering::Relaxed);
        let c = Fd(c);
        let pause = PAUSE_AFTER_ACCEPT_MS.load(Ordering::Relaxed);
        if pause > 0 {
            std::thread::sleep(std::time::Duration::from_millis(pause));
        }
        match prepare(c.raw()) {
            Ok(()) => Io::Done(c),
            Err(e) => Io::Failed(e),
        }
    }

    /// Reads up to `max` bytes (at most `MOST_READ`) from `fd`: the bytes, or none at the end
    /// of the stream.
    #[inline(never)]
    pub fn read(fd: i32, max: usize) -> Io<Bytes> {
        thread_local! {
            static BUFFER: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        let want = max.min(MOST_READ);
        BUFFER.with_borrow_mut(|buf| {
            if buf.len() < want {
                buf.resize(MOST_READ, 0);
            }
            // SAFETY: `buf` has room for `want` bytes, which `recv` writes.
            let n = unsafe { libc::recv(fd, buf.as_mut_ptr().cast(), want, 0) };
            if n < 0 {
                return match would_wait() {
                    None => Io::Again,
                    Some(e) => Io::Failed(e),
                };
            }
            Io::Done(Bytes::from_slice(&buf[..n as usize]))
        })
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

    /// A new non-blocking UDP socket bound to `a`.
    pub fn udp_bind(a: &SocketAddr) -> Result<Fd, String> {
        let family = match a {
            SocketAddr::V4(_) => libc::AF_INET,
            SocketAddr::V6(_) => libc::AF_INET6,
        };
        // SAFETY: `socket` has no memory precondition.
        let fd = unsafe { libc::socket(family, libc::SOCK_DGRAM, 0) };
        if fd < 0 {
            return Err(last_error());
        }
        OPENED.fetch_add(1, Ordering::Relaxed);
        let fd = Fd(fd);
        prepare(fd.raw())?;
        set_option(fd.raw(), libc::SOL_SOCKET, libc::SO_REUSEADDR, 1)?;
        let (storage, len) = sockaddr(a);
        // SAFETY: `storage` holds an address of `len` bytes.
        if unsafe { libc::bind(fd.raw(), (&raw const storage).cast(), len) } < 0 {
            return Err(last_error());
        }
        Ok(fd)
    }

    /// Sends a UDP datagram `data` to `a` on non-blocking `fd`, returning bytes sent.
    pub fn udp_send(fd: i32, a: &SocketAddr, data: &[u8]) -> Io<usize> {
        let (storage, len) = sockaddr(a);
        // SAFETY: `data` is valid for its length, and `storage` holds an address of `len` bytes.
        let n = unsafe {
            libc::sendto(
                fd,
                data.as_ptr().cast(),
                data.len(),
                SEND_FLAGS,
                (&raw const storage).cast(),
                len,
            )
        };
        if n < 0 {
            return match would_wait() {
                None => Io::Again,
                Some(e) => Io::Failed(e),
            };
        }
        Io::Done(n as usize)
    }

    /// Receives one UDP datagram up to `max` bytes (capped at `MOST_READ`) from `fd`,
    /// returning `(data, sender_address)`.
    #[inline(never)]
    pub fn udp_recv(fd: i32, max: usize) -> Io<(Bytes, String)> {
        thread_local! {
            static BUFFER: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        let want = max.min(MOST_READ);
        BUFFER.with_borrow_mut(|buf| {
            if buf.len() < want {
                buf.resize(MOST_READ, 0);
            }
            // SAFETY: `sockaddr_storage` is a C struct of integers, for which all zeros is valid.
            let mut storage: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
            let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
            // SAFETY: `buf` has room for `want` bytes and `storage` has room for `len` bytes.
            let n = unsafe {
                libc::recvfrom(
                    fd,
                    buf.as_mut_ptr().cast(),
                    want,
                    0,
                    (&raw mut storage).cast(),
                    &mut len,
                )
            };
            if n < 0 {
                return match would_wait() {
                    None => Io::Again,
                    Some(e) => Io::Failed(e),
                };
            }
            let from = from_sockaddr(&storage)
                .map(|a| a.to_string())
                .unwrap_or_default();
            Io::Done((Bytes::from_slice(&buf[..n as usize]), from))
        })
    }

    /// Builds a `sockaddr_un` for `path`, validating that it is non-empty, NUL-free,
    /// and fits inside `sun_path` with a trailing NUL.
    fn unix_sockaddr(path: &str) -> Result<(libc::sockaddr_un, libc::socklen_t), String> {
        if path.is_empty() {
            return Err("Unix socket path must not be empty".to_string());
        }
        let bytes = path.as_bytes();
        if bytes.contains(&0) {
            return Err("Unix socket path must not contain a NUL byte".to_string());
        }
        // SAFETY: `sockaddr_un` is a C struct of integers and bytes, for which all zeros is valid.
        let mut sun: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        if bytes.len() >= sun.sun_path.len() {
            return Err(format!(
                "Unix socket path is too long ({} bytes, max {})",
                bytes.len(),
                sun.sun_path.len() - 1
            ));
        }
        sun.sun_family = libc::AF_UNIX as libc::sa_family_t;
        // SAFETY: `bytes.len() < sun.sun_path.len()`, and the two buffers do not overlap.
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                sun.sun_path.as_mut_ptr().cast::<u8>(),
                bytes.len(),
            );
        }
        let path_offset = std::mem::offset_of!(libc::sockaddr_un, sun_path);
        let len = path_offset + bytes.len() + 1;
        #[cfg(target_os = "macos")]
        {
            sun.sun_len = len as u8;
        }
        Ok((sun, len as libc::socklen_t))
    }

    /// Extracts the UTF-8 path from an `AF_UNIX` `sockaddr_storage` written by the system.
    fn unix_path_from_storage(storage: &libc::sockaddr_storage, len: usize) -> String {
        let path_offset = std::mem::offset_of!(libc::sockaddr_un, sun_path);
        if len <= path_offset {
            return String::new();
        }
        let max_path =
            (len - path_offset).min(std::mem::size_of::<libc::sockaddr_un>() - path_offset);
        let base = (storage as *const libc::sockaddr_storage).cast::<u8>();
        // SAFETY: `ss_family == AF_UNIX`, and `path_offset + max_path <= size_of::<sockaddr_un>() <= size_of::<sockaddr_storage>()`.
        let slice = unsafe { std::slice::from_raw_parts(base.add(path_offset), max_path) };
        let nul = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
        String::from_utf8_lossy(&slice[..nul]).into_owned()
    }

    /// A non-blocking `AF_UNIX` stream listener bound to `path`.
    pub fn unix_listen(path: &str) -> Result<Fd, String> {
        let (sun, len) = unix_sockaddr(path)?;
        // SAFETY: `socket` has no memory precondition.
        let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
        if fd < 0 {
            return Err(last_error());
        }
        OPENED.fetch_add(1, Ordering::Relaxed);
        let fd = Fd(fd);
        prepare(fd.raw())?;
        // SAFETY: `sun` holds a valid `sockaddr_un` of `len` bytes.
        if unsafe { libc::bind(fd.raw(), (&raw const sun).cast(), len) } < 0 {
            return Err(last_error());
        }
        // SAFETY: `listen` has no memory precondition.
        if unsafe { libc::listen(fd.raw(), libc::SOMAXCONN) } < 0 {
            return Err(last_error());
        }
        Ok(fd)
    }

    /// Starts a non-blocking `AF_UNIX` stream connection to `path`.
    pub fn unix_connect(path: &str) -> Result<(Fd, bool), String> {
        let (sun, len) = unix_sockaddr(path)?;
        // SAFETY: `socket` has no memory precondition.
        let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
        if fd < 0 {
            return Err(last_error());
        }
        OPENED.fetch_add(1, Ordering::Relaxed);
        let fd = Fd(fd);
        prepare(fd.raw())?;
        // SAFETY: `sun` holds a valid `sockaddr_un` of `len` bytes.
        if unsafe { libc::connect(fd.raw(), (&raw const sun).cast(), len) } == 0 {
            return Ok((fd, true));
        }
        let e = std::io::Error::last_os_error();
        match e.raw_os_error() {
            Some(libc::EINPROGRESS | libc::EINTR) => Ok((fd, false)),
            _ => Err(message(&e)),
        }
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
        if storage.ss_family as i32 == libc::AF_UNIX {
            return Ok(unix_path_from_storage(&storage, len as usize));
        }
        from_sockaddr(&storage)
            .map(|a| a.to_string())
            .ok_or_else(|| "the system gave an address of another family".to_string())
    }
}

#[cfg(windows)]
mod os_net {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};
    use std::sync::Once;

    use super::*;

    const AF_INET: i32 = 2;
    const AF_INET6: i32 = 23;
    const SOCK_STREAM: i32 = 1;
    const SOCK_DGRAM: i32 = 2;
    const SOL_SOCKET: i32 = 0xffff;
    const SO_REUSEADDR: i32 = 0x0004;
    const SO_ERROR: i32 = 0x1007;
    const SOMAXCONN: i32 = 0x7fff_ffff;
    const SD_SEND: i32 = 1;
    const SD_BOTH: i32 = 2;
    const FIONBIO: u32 = 0x8004_667e;
    const WSAEINTR: i32 = 10004;
    const WSAEWOULDBLOCK: i32 = 10035;
    const WSAEINPROGRESS: i32 = 10036;

    mod raw {
        use std::ffi::c_void;

        #[repr(C)]
        pub struct WsaData {
            pub data: [u8; 512],
        }

        #[link(name = "ws2_32")]
        unsafe extern "system" {
            pub fn WSAStartup(version: u16, data: *mut WsaData) -> i32;
            pub fn WSAGetLastError() -> i32;
            pub fn socket(af: i32, ty: i32, protocol: i32) -> usize;
            pub fn closesocket(s: usize) -> i32;
            pub fn shutdown(s: usize, how: i32) -> i32;
            pub fn ioctlsocket(s: usize, cmd: i32, argp: *mut u32) -> i32;
            pub fn setsockopt(
                s: usize,
                level: i32,
                optname: i32,
                optval: *const i8,
                optlen: i32,
            ) -> i32;
            pub fn getsockopt(
                s: usize,
                level: i32,
                optname: i32,
                optval: *mut i8,
                optlen: *mut i32,
            ) -> i32;
            pub fn bind(s: usize, name: *const c_void, namelen: i32) -> i32;
            pub fn listen(s: usize, backlog: i32) -> i32;
            pub fn connect(s: usize, name: *const c_void, namelen: i32) -> i32;
            pub fn accept(s: usize, addr: *mut c_void, addrlen: *mut i32) -> usize;
            pub fn recv(s: usize, buf: *mut i8, len: i32, flags: i32) -> i32;
            pub fn send(s: usize, buf: *const i8, len: i32, flags: i32) -> i32;
            pub fn sendto(
                s: usize,
                buf: *const i8,
                len: i32,
                flags: i32,
                to: *const c_void,
                tolen: i32,
            ) -> i32;
            pub fn recvfrom(
                s: usize,
                buf: *mut i8,
                len: i32,
                flags: i32,
                from: *mut c_void,
                fromlen: *mut i32,
            ) -> i32;
            pub fn getsockname(s: usize, name: *mut c_void, namelen: *mut i32) -> i32;
            pub fn getpeername(s: usize, name: *mut c_void, namelen: *mut i32) -> i32;
        }
    }

    fn init_wsa() {
        static INIT: Once = Once::new();
        INIT.call_once(|| {
            let mut data = raw::WsaData { data: [0; 512] };
            // SAFETY: `WSAStartup` initializes Winsock 2.2 into `data`.
            unsafe {
                let _ = raw::WSAStartup(0x0202, &mut data);
            }
        });
    }

    fn wsa_err() -> i32 {
        // SAFETY: `WSAGetLastError` reads thread-local Winsock error status.
        unsafe { raw::WSAGetLastError() }
    }

    fn last_error() -> String {
        message(&std::io::Error::from_raw_os_error(wsa_err()))
    }

    fn would_wait() -> Option<String> {
        let code = wsa_err();
        if code == WSAEWOULDBLOCK || code == WSAEINTR {
            None
        } else {
            Some(message(&std::io::Error::from_raw_os_error(code)))
        }
    }

    pub fn close_fd(fd: usize) {
        if fd != INVALID_SOCK {
            // SAFETY: `fd` is owned exclusively by this socket until closed.
            unsafe {
                let _ = raw::closesocket(fd);
            }
        }
    }

    pub fn shutdown_write(fd: usize) {
        // SAFETY: `fd` is open under the socket's lock.
        unsafe {
            let _ = raw::shutdown(fd, SD_SEND);
        }
    }

    pub fn shutdown_both(fd: usize) {
        // SAFETY: `fd` is open while busy.
        unsafe {
            let _ = raw::shutdown(fd, SD_BOTH);
        }
    }

    #[repr(C)]
    struct SockAddrIn {
        sin_family: u16,
        sin_port: u16,
        sin_addr: [u8; 4],
        sin_zero: [u8; 8],
    }

    #[repr(C)]
    struct SockAddrIn6 {
        sin6_family: u16,
        sin6_port: u16,
        sin6_flowinfo: u32,
        sin6_addr: [u8; 16],
        sin6_scope_id: u32,
    }

    #[repr(C, align(8))]
    struct SockAddrStorage {
        ss_family: u16,
        pad: [u8; 126],
    }

    fn sockaddr(a: &SocketAddr) -> (SockAddrStorage, i32) {
        let mut storage = SockAddrStorage {
            ss_family: 0,
            pad: [0; 126],
        };
        let len = match a {
            SocketAddr::V4(v4) => {
                let sin = SockAddrIn {
                    sin_family: AF_INET as u16,
                    sin_port: v4.port().to_be(),
                    sin_addr: v4.ip().octets(),
                    sin_zero: [0; 8],
                };
                // SAFETY: `SockAddrStorage` is larger and 8-byte aligned.
                unsafe { std::ptr::write((&raw mut storage).cast(), sin) };
                std::mem::size_of::<SockAddrIn>()
            }
            SocketAddr::V6(v6) => {
                let sin6 = SockAddrIn6 {
                    sin6_family: AF_INET6 as u16,
                    sin6_port: v6.port().to_be(),
                    sin6_flowinfo: v6.flowinfo(),
                    sin6_addr: v6.ip().octets(),
                    sin6_scope_id: v6.scope_id(),
                };
                // SAFETY: `SockAddrStorage` is larger and 8-byte aligned.
                unsafe { std::ptr::write((&raw mut storage).cast(), sin6) };
                std::mem::size_of::<SockAddrIn6>()
            }
        };
        (storage, len as i32)
    }

    fn from_sockaddr(storage: &SockAddrStorage) -> Option<SocketAddr> {
        match storage.ss_family as i32 {
            AF_INET => {
                // SAFETY: `ss_family == AF_INET` guarantees a valid `SockAddrIn`.
                let sin: &SockAddrIn = unsafe { &*(storage as *const _ as *const SockAddrIn) };
                Some(SocketAddr::from((
                    Ipv4Addr::from(sin.sin_addr),
                    u16::from_be(sin.sin_port),
                )))
            }
            AF_INET6 => {
                // SAFETY: `ss_family == AF_INET6` guarantees a valid `SockAddrIn6`.
                let sin6: &SockAddrIn6 = unsafe { &*(storage as *const _ as *const SockAddrIn6) };
                Some(SocketAddr::V6(SocketAddrV6::new(
                    Ipv6Addr::from(sin6.sin6_addr),
                    u16::from_be(sin6.sin6_port),
                    sin6.sin6_flowinfo,
                    sin6.sin6_scope_id,
                )))
            }
            _ => None,
        }
    }

    pub fn sock_address(fd: usize, peer: bool) -> Result<String, String> {
        let mut storage = SockAddrStorage {
            ss_family: 0,
            pad: [0; 126],
        };
        let mut len = std::mem::size_of::<SockAddrStorage>() as i32;
        // SAFETY: `storage` has room for `len` bytes.
        let r = unsafe {
            if peer {
                raw::getpeername(fd, (&raw mut storage).cast(), &mut len)
            } else {
                raw::getsockname(fd, (&raw mut storage).cast(), &mut len)
            }
        };
        if r != 0 {
            return Err(last_error());
        }
        from_sockaddr(&storage)
            .map(|a| a.to_string())
            .ok_or_else(|| "the system gave an address of another family".to_string())
    }

    fn prepare(fd: usize) -> Result<(), String> {
        let mut nonblocking: u32 = 1;
        // SAFETY: `nonblocking` lives for the call.
        if unsafe { raw::ioctlsocket(fd, FIONBIO as i32, &mut nonblocking) } != 0 {
            return Err(last_error());
        }
        Ok(())
    }

    fn set_option(fd: usize, level: i32, name: i32, value: i32) -> Result<(), String> {
        // SAFETY: `value` lives for the call.
        if unsafe {
            raw::setsockopt(
                fd,
                level,
                name,
                (&raw const value).cast(),
                std::mem::size_of::<i32>() as i32,
            )
        } != 0
        {
            return Err(last_error());
        }
        Ok(())
    }

    fn new_socket(a: &SocketAddr, ty: i32) -> Result<Fd, String> {
        init_wsa();
        let family = match a {
            SocketAddr::V4(_) => AF_INET,
            SocketAddr::V6(_) => AF_INET6,
        };
        // SAFETY: `socket` has no memory precondition after `WSAStartup`.
        let fd = unsafe { raw::socket(family, ty, 0) };
        if fd == INVALID_SOCK {
            return Err(last_error());
        }
        OPENED.fetch_add(1, Ordering::Relaxed);
        let fd = Fd(fd);
        prepare(fd.raw())?;
        Ok(fd)
    }

    pub fn listen(a: &SocketAddr) -> Result<Fd, String> {
        let fd = new_socket(a, SOCK_STREAM)?;
        set_option(fd.raw(), SOL_SOCKET, SO_REUSEADDR, 1)?;
        let (storage, len) = sockaddr(a);
        // SAFETY: `storage` holds an address of `len` bytes.
        if unsafe { raw::bind(fd.raw(), (&raw const storage).cast(), len) } != 0 {
            return Err(last_error());
        }
        // SAFETY: `fd` is a valid bound socket.
        if unsafe { raw::listen(fd.raw(), SOMAXCONN) } != 0 {
            return Err(last_error());
        }
        Ok(fd)
    }

    pub fn connect(a: &SocketAddr) -> Result<(Fd, bool), String> {
        let fd = new_socket(a, SOCK_STREAM)?;
        let (storage, len) = sockaddr(a);
        // SAFETY: `storage` holds an address of `len` bytes.
        if unsafe { raw::connect(fd.raw(), (&raw const storage).cast(), len) } == 0 {
            return Ok((fd, true));
        }
        let code = wsa_err();
        if code == WSAEWOULDBLOCK || code == WSAEINPROGRESS || code == WSAEINTR {
            Ok((fd, false))
        } else {
            Err(message(&std::io::Error::from_raw_os_error(code)))
        }
    }

    pub fn connected(fd: usize) -> Io<()> {
        let mut error: i32 = 0;
        let mut len = std::mem::size_of::<i32>() as i32;
        // SAFETY: `error` has room for `len` bytes.
        let r =
            unsafe { raw::getsockopt(fd, SOL_SOCKET, SO_ERROR, (&raw mut error).cast(), &mut len) };
        if r != 0 {
            return Io::Failed(last_error());
        }
        if error != 0 {
            return Io::Failed(message(&std::io::Error::from_raw_os_error(error)));
        }
        match sock_address(fd, true) {
            Ok(_) => Io::Done(()),
            Err(_) => Io::Again,
        }
    }

    pub fn accept(fd: usize) -> Io<Fd> {
        // SAFETY: null address asks for none.
        let c = unsafe { raw::accept(fd, std::ptr::null_mut(), std::ptr::null_mut()) };
        if c == INVALID_SOCK {
            return match would_wait() {
                None => Io::Again,
                Some(e) => Io::Failed(e),
            };
        }
        OPENED.fetch_add(1, Ordering::Relaxed);
        let c = Fd(c);
        let pause = PAUSE_AFTER_ACCEPT_MS.load(Ordering::Relaxed);
        if pause > 0 {
            std::thread::sleep(std::time::Duration::from_millis(pause));
        }
        match prepare(c.raw()) {
            Ok(()) => Io::Done(c),
            Err(e) => Io::Failed(e),
        }
    }

    #[inline(never)]
    pub fn read(fd: usize, max: usize) -> Io<Bytes> {
        thread_local! {
            static BUFFER: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        let want = max.min(MOST_READ);
        BUFFER.with_borrow_mut(|buf| {
            if buf.len() < want {
                buf.resize(MOST_READ, 0);
            }
            // SAFETY: `buf` has room for `want` bytes.
            let n = unsafe { raw::recv(fd, buf.as_mut_ptr().cast(), want as i32, 0) };
            if n < 0 {
                return match would_wait() {
                    None => Io::Again,
                    Some(e) => Io::Failed(e),
                };
            }
            Io::Done(Bytes::from_slice(&buf[..n as usize]))
        })
    }

    pub fn write(fd: usize, data: &[u8]) -> Io<usize> {
        let len = data.len().min(i32::MAX as usize) as i32;
        // SAFETY: `data` is valid for `len` bytes.
        let n = unsafe { raw::send(fd, data.as_ptr().cast(), len, 0) };
        if n < 0 {
            return match would_wait() {
                None => Io::Again,
                Some(e) => Io::Failed(e),
            };
        }
        Io::Done(n as usize)
    }

    pub fn udp_bind(a: &SocketAddr) -> Result<Fd, String> {
        let fd = new_socket(a, SOCK_DGRAM)?;
        set_option(fd.raw(), SOL_SOCKET, SO_REUSEADDR, 1)?;
        let (storage, len) = sockaddr(a);
        // SAFETY: `storage` holds an address of `len` bytes.
        if unsafe { raw::bind(fd.raw(), (&raw const storage).cast(), len) } != 0 {
            return Err(last_error());
        }
        Ok(fd)
    }

    pub fn udp_send(fd: usize, a: &SocketAddr, data: &[u8]) -> Io<usize> {
        let (storage, len) = sockaddr(a);
        let dlen = data.len().min(i32::MAX as usize) as i32;
        // SAFETY: `data` and `storage` are valid for their lengths.
        let n = unsafe {
            raw::sendto(
                fd,
                data.as_ptr().cast(),
                dlen,
                0,
                (&raw const storage).cast(),
                len,
            )
        };
        if n < 0 {
            return match would_wait() {
                None => Io::Again,
                Some(e) => Io::Failed(e),
            };
        }
        Io::Done(n as usize)
    }

    #[inline(never)]
    pub fn udp_recv(fd: usize, max: usize) -> Io<(Bytes, String)> {
        thread_local! {
            static BUFFER: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        let want = max.min(MOST_READ);
        BUFFER.with_borrow_mut(|buf| {
            if buf.len() < want {
                buf.resize(MOST_READ, 0);
            }
            let mut storage = SockAddrStorage {
                ss_family: 0,
                pad: [0; 126],
            };
            let mut len = std::mem::size_of::<SockAddrStorage>() as i32;
            // SAFETY: `buf` and `storage` are valid for their lengths.
            let n = unsafe {
                raw::recvfrom(
                    fd,
                    buf.as_mut_ptr().cast(),
                    want as i32,
                    0,
                    (&raw mut storage).cast(),
                    &mut len,
                )
            };
            if n < 0 {
                return match would_wait() {
                    None => Io::Again,
                    Some(e) => Io::Failed(e),
                };
            }
            let from = from_sockaddr(&storage)
                .map(|a| a.to_string())
                .unwrap_or_default();
            Io::Done((Bytes::from_slice(&buf[..n as usize]), from))
        })
    }

    pub fn unix_listen(_path: &str) -> Result<Fd, String> {
        Err("Unix domain sockets are not supported on Windows".to_string())
    }

    pub fn unix_connect(_path: &str) -> Result<(Fd, bool), String> {
        Err("Unix domain sockets are not supported on Windows".to_string())
    }
}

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
//! The thread starts at the first watch or the first timer, so a program that makes no
//! network call and never waits for a time, or whose sockets never wait, starts none. It
//! lives as long as the process.
//!
//! Timers (plan 094). The same thread serves the timers of the process: `sleep_ms` and
//! the calls with a time limit (`net_read_within` and the others). One clock, monotonic
//! (`now`, nanoseconds since the process first asked). The timers are in one table behind
//! one lock (`Timers`): a binary heap of deadlines, the earliest first, and a slot per
//! timer that knows its place in the heap, so a timer is taken out in `O(log n)` when its
//! event came first, and none is left behind. The thread waits for descriptors no longer
//! than until the earliest deadline (`Timers::armed`), and a timer set with an earlier
//! one wakes it (`sys::wake`). When a deadline has passed the thread takes the timer out
//! of the table and tells its target (`Expires::expired`), with the table's lock let go.
//! What that does to a task that waits is the target's, under the lock the task is
//! parked under (`net::Socket::park`, `channel::Channel::park_timed`, `tasks::Flight`).
//!
//! The other design, one timer event of the system per timer (`EVFILT_TIMER`), was
//! measured against this one for 100,000 timers
//! (`the_cost_of_100_000_timers_in_a_heap_and_as_timer_events_of_the_system`, whose
//! comment has the numbers).

use crate::tasks::{LeftReady, STALLED};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Instant;

/// OS socket handle type (`c_int` fd on Unix, `SOCKET` (`usize`) on Windows).
#[cfg(unix)]
pub type RawSock = i32;
#[cfg(windows)]
pub type RawSock = usize;

/// Sentinel value representing no socket (e.g., a replay socket).
#[cfg(unix)]
pub const INVALID_SOCK: RawSock = -1;
#[cfg(windows)]
pub const INVALID_SOCK: RawSock = usize::MAX;

#[inline]
pub fn is_valid_sock(fd: RawSock) -> bool {
    #[cfg(unix)]
    {
        fd >= 0
    }
    #[cfg(windows)]
    {
        fd != INVALID_SOCK
    }
}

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
    drop(t);
    #[cfg(windows)]
    sys::forget_token(token);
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

/// The poller of the process: the descriptor of its `kqueue` or `epoll`, and the
/// descriptor that wakes its thread (`sys::wake`): the `kqueue` itself, or an `eventfd`.
struct Poller {
    fd: i32,
    wake: i32,
}

static POLLER: OnceLock<Result<Poller, String>> = OnceLock::new();

/// The poller, started at the first call.
fn poller() -> Result<&'static Poller, String> {
    let p = POLLER.get_or_init(|| {
        let (fd, wake) = sys::create()?;
        let started = std::thread::Builder::new()
            .name(crate::net::POLLER.into())
            .stack_size(256 << 10)
            .spawn(move || serve(fd, wake));
        match started {
            Ok(_) => Ok(Poller { fd, wake }),
            Err(e) => {
                #[cfg(unix)]
                // SAFETY: the descriptors are the ones `create` made, which nothing else
                // uses.
                unsafe {
                    if wake != fd {
                        libc::close(wake);
                    }
                    libc::close(fd);
                }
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
pub fn watch(fd: RawSock, token: u64, dir: crate::net::Dir) -> Result<(), String> {
    let p = poller()?;
    sys::watch(p.fd, fd, token, dir)
}

/// Polls `(fd, dir)` pairs once for up to `timeout_ms` milliseconds, returning a boolean
/// for each entry indicating whether it is ready (or errored/closed).
pub fn poll_ready(items: &[(RawSock, crate::net::Dir)], timeout_ms: i32) -> Vec<bool> {
    if items.is_empty() {
        return Vec::new();
    }
    #[cfg(unix)]
    {
        let mut fds: Vec<libc::pollfd> = items
            .iter()
            .map(|&(fd, dir)| libc::pollfd {
                fd,
                events: match dir {
                    crate::net::Dir::Read => libc::POLLIN,
                    crate::net::Dir::Write => libc::POLLOUT,
                },
                revents: 0,
            })
            .collect();
        // SAFETY: `fds` holds `fds.len()` valid `pollfd` entries.
        let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout_ms) };
        if n > 0 {
            fds.into_iter().map(|p| p.revents != 0).collect()
        } else {
            vec![false; items.len()]
        }
    }
    #[cfg(windows)]
    {
        sys::poll_ready(items, timeout_ms)
    }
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

/// What the poller left to the threads that are awake. It holds memory of a run, so the
/// end of a run takes its entry out (`forget_left`).
static LEFT: Mutex<Vec<LeftReady>> = Mutex::new(Vec::new());

thread_local! {
    static IS_POLLER: Cell<bool> = const { Cell::new(false) };
}

fn left() -> MutexGuard<'static, Vec<LeftReady>> {
    LEFT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Calls `f` with what the poller left, on the poller thread, and gives `None` on another.
/// Not inlined: a task can go on with another thread after a wait, and a compiler can keep
/// the address of a thread-local for a whole function.
#[inline(never)]
pub(crate) fn with_left<T>(f: impl FnOnce(&mut Vec<LeftReady>) -> T) -> Option<T> {
    IS_POLLER.get().then(|| f(&mut left()))
}

/// Takes the entries that `of` names out: their run is over.
pub(crate) fn forget_left(of: impl Fn(&LeftReady) -> bool) {
    left().retain(|l| !of(l));
}

/// Looks again at what the poller left, and gives the time until the next look.
fn look_at_left() -> Option<u64> {
    let mut left = left();
    if left.is_empty() {
        return None;
    }
    let now = now();
    left.retain_mut(|l| l.look(now));
    (!left.is_empty()).then_some(STALLED)
}

/// The loop of the poller thread: waits for events, no longer than until the earliest
/// deadline, tells each socket, and tells the target of each timer whose time came.
fn serve(fd: i32, wake: i32) {
    let mut events = sys::Events::new();
    let mut due = Vec::new();
    IS_POLLER.set(true);
    loop {
        let look = look_at_left();
        let limit = match (sleep_for(), look) {
            (Some(timer), Some(look)) => Some(timer.min(look)),
            (timer, look) => timer.or(look),
        };
        let n = sys::wait(fd, &mut events, limit);
        let pause = PAUSE_BEFORE_READY_MS.load(Ordering::Relaxed);
        if pause > 0 {
            std::thread::sleep(std::time::Duration::from_millis(pause));
        }
        for i in 0..n {
            let (token, dirs) = events.get(i);
            if token == 0 {
                sys::woken(wake);
                continue;
            }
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
        take_due(&mut due);
        for timer in due.drain(..) {
            timer.tell();
        }
        // The last handle of a target, such as a channel with values, can have been a
        // timer's, and its drop can leave loans on this thread.
        crate::loan::settle();
    }
}

/// The clock of the timers: nanoseconds since the process first asked. Monotonic.
pub fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = *START.get_or_init(Instant::now);
    u64::try_from(start.elapsed().as_nanos()).unwrap_or(NEVER)
}

/// The deadline of a wait of `ms` milliseconds that starts now, on the clock of `now`.
/// `ms` of 0 or less is a deadline that has passed (0), and one too far for the clock is
/// `NEVER`.
pub fn deadline(ms: i64) -> u64 {
    if ms <= 0 {
        return 0;
    }
    (ms as u64)
        .checked_mul(1_000_000)
        .and_then(|ns| now().checked_add(ns))
        .unwrap_or(NEVER)
}

/// A deadline that never comes.
pub const NEVER: u64 = u64::MAX;

/// The longest the poller thread waits in one call of the system, one day, in
/// nanoseconds: a deadline further away is looked at again then.
const LONGEST_WAIT_NS: u64 = 86_400 * 1_000_000_000;

/// What a timer tells when its time came.
pub trait Expires: Send + Sync {
    /// The time of a timer set with `a` and `b` came, or a stop of its run ended it
    /// (`expire_owned`). The timer is out of the table. Called once for a timer, on the
    /// poller thread or the thread that stops the run, with no lock of this module held.
    /// `id` is the timer's own, which a target that parks a task for a timer compares
    /// with the one the task waits for: a timer that was taken out as the task went on
    /// must not end a later wait of the same task.
    fn expired(&self, id: TimerId, a: usize, b: u64);
}

/// A timer in the table: its slot, and its number among all timers ever set, so the id
/// of a timer that is gone names no later one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimerId {
    slot: u32,
    seq: u64,
}

#[cfg(test)]
impl TimerId {
    /// An id that names no timer the process set, for a test of a timer told late.
    pub(crate) fn for_test(slot: u32, seq: u64) -> TimerId {
        TimerId { slot, seq }
    }
}

/// One timer of the heap: its deadline and its slot.
#[derive(Clone, Copy)]
struct Due {
    at: u64,
    slot: u32,
}

/// The slot of a timer: its place in the heap and what it tells.
struct TimerSlot {
    seq: u64,
    /// The timer's index in `Timers::heap`.
    pos: u32,
    /// The run that set it, as a number (`expire_owned`); never read as an address.
    owner: usize,
    /// `None` for a free slot.
    target: Option<Arc<dyn Expires>>,
    a: usize,
    b: u64,
}

/// A timer taken out of the table, to tell its target.
struct Taken {
    id: TimerId,
    target: Arc<dyn Expires>,
    a: usize,
    b: u64,
}

impl Taken {
    fn tell(self) {
        let told = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.target.expired(self.id, self.a, self.b)
        }));
        if told.is_err() {
            PANICS.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// The timers of the process.
struct Timers {
    /// A binary heap by deadline, the earliest at 0. `TimerSlot::pos` of each timer's
    /// slot is its index here.
    heap: Vec<Due>,
    slots: Vec<TimerSlot>,
    free: Vec<u32>,
    /// How many timers were ever set.
    seq: u64,
    /// The deadline the poller thread sleeps until: the earliest it saw when it last
    /// looked, `NEVER` when it saw none. A timer set with an earlier one wakes the thread.
    armed: u64,
}

/// Above this many slots, a table that holds no timer gives its memory back.
const KEPT_SLOTS: usize = 1024;

static TIMERS: Mutex<Timers> = Mutex::new(Timers {
    heap: Vec::new(),
    slots: Vec::new(),
    free: Vec::new(),
    seq: 0,
    armed: NEVER,
});

fn timers() -> MutexGuard<'static, Timers> {
    TIMERS.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Timers {
    /// Moves the timer at `i` towards the root until the heap's order holds.
    fn sift_up(&mut self, mut i: usize) {
        let moved = self.heap[i];
        while i > 0 {
            let parent = (i - 1) / 2;
            if self.heap[parent].at <= moved.at {
                break;
            }
            self.place(i, self.heap[parent]);
            i = parent;
        }
        self.place(i, moved);
    }

    /// Moves the timer at `i` towards the leaves until the heap's order holds.
    fn sift_down(&mut self, mut i: usize) {
        let moved = self.heap[i];
        loop {
            let mut child = 2 * i + 1;
            if child >= self.heap.len() {
                break;
            }
            if child + 1 < self.heap.len() && self.heap[child + 1].at < self.heap[child].at {
                child += 1;
            }
            if moved.at <= self.heap[child].at {
                break;
            }
            self.place(i, self.heap[child]);
            i = child;
        }
        self.place(i, moved);
    }

    /// Writes `due` at index `i` of the heap and tells its slot.
    fn place(&mut self, i: usize, due: Due) {
        self.heap[i] = due;
        self.slots[due.slot as usize].pos = i as u32;
    }

    fn insert(
        &mut self,
        at: u64,
        owner: usize,
        target: Arc<dyn Expires>,
        a: usize,
        b: u64,
    ) -> TimerId {
        self.seq += 1;
        let seq = self.seq;
        let slot = TimerSlot {
            seq,
            pos: self.heap.len() as u32,
            owner,
            target: Some(target),
            a,
            b,
        };
        let index = match self.free.pop() {
            Some(i) => {
                self.slots[i as usize] = slot;
                i
            }
            None => {
                self.slots.push(slot);
                (self.slots.len() - 1) as u32
            }
        };
        self.heap.push(Due { at, slot: index });
        self.sift_up(self.heap.len() - 1);
        TimerId { slot: index, seq }
    }

    /// The slot of timer `id`, if the timer is still set.
    fn find(&self, id: TimerId) -> Option<&TimerSlot> {
        (self.slots.get(id.slot as usize)).filter(|s| s.seq == id.seq && s.target.is_some())
    }

    /// Takes the timer at index `pos` of the heap out of the table.
    fn take(&mut self, pos: usize) -> Taken {
        let due = self.heap[pos];
        let last = self.heap.pop().expect("the heap holds the timer");
        if pos < self.heap.len() {
            self.place(pos, last);
            self.sift_down(pos);
            self.sift_up(self.slots[last.slot as usize].pos as usize);
        }
        let slot = &mut self.slots[due.slot as usize];
        let target = slot
            .target
            .take()
            .expect("a timer of the heap has a target");
        let taken = Taken {
            id: TimerId {
                slot: due.slot,
                seq: slot.seq,
            },
            target,
            a: slot.a,
            b: slot.b,
        };
        self.free.push(due.slot);
        if self.heap.is_empty() && self.slots.len() > KEPT_SLOTS {
            self.heap = Vec::new();
            self.slots = Vec::new();
            self.free = Vec::new();
        }
        taken
    }

    /// Takes every timer of the run `owner` out of the table. A timer taken out moves the
    /// last one of the heap into its place, and from there towards the root, to an index
    /// already looked at: so after each take the search starts again from the root.
    fn take_owned(&mut self, owner: usize) -> Vec<Taken> {
        let mut taken = Vec::new();
        while let Some(i) =
            (self.heap.iter()).position(|d| self.slots[d.slot as usize].owner == owner)
        {
            taken.push(self.take(i));
        }
        taken
    }
}

/// For a test: how many of the next calls of `set` fail, as when the poller thread
/// cannot start. 0 outside tests; one load per timer set.
static FAIL_SETS: AtomicU64 = AtomicU64::new(0);

/// For a test: makes the next `n` calls of `set` fail (`FAIL_SETS`).
#[doc(hidden)]
pub fn fail_sets(n: u64) {
    FAIL_SETS.store(n, Ordering::SeqCst);
}

/// Sets a timer for `at` on the clock of `now`, for the run `owner` (a number that names
/// it, for `expire_owned`): when the time comes, `target.expired(id, a, b)` is called once,
/// unless `cancel` took the timer out first. Starts the poller thread unless it runs.
pub fn set(
    at: u64,
    owner: usize,
    target: Arc<dyn Expires>,
    a: usize,
    b: u64,
) -> Result<TimerId, String> {
    let p = poller()?;
    let mut fail = FAIL_SETS.load(Ordering::SeqCst);
    while fail > 0 {
        match FAIL_SETS.compare_exchange_weak(fail, fail - 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return Err("cannot set a timer: a test made this call fail".into()),
            Err(next) => fail = next,
        }
    }
    let mut t = timers();
    let id = t.insert(at, owner, target, a, b);
    let earlier = at < t.armed;
    if earlier {
        t.armed = at;
    }
    drop(t);
    if earlier {
        sys::wake(p.fd, p.wake);
    }
    Ok(id)
}

/// Takes timer `id` out of the table: true when it was still set, and its target is not
/// told. False when its time came first (the target was told, or is being told now), or
/// it was cancelled before.
pub fn cancel(id: TimerId) -> bool {
    let mut t = timers();
    let Some(pos) = t.find(id).map(|s| s.pos as usize) else {
        return false;
    };
    let taken = t.take(pos);
    drop(t);
    // The target is given up with the table's lock let go: it may be the last reference.
    drop(taken);
    true
}

/// Whether timer `id` is still set: its time has not come, and nothing cancelled it. A
/// target reads it under its own lock before it parks a task for the timer: a timer that
/// is gone will not wake the task.
pub fn is_set(id: TimerId) -> bool {
    timers().find(id).is_some()
}

/// How many timers are set, for tests.
pub fn timers_set() -> usize {
    timers().heap.len()
}

/// How many slots the table of timers holds, set or free, for tests: the memory of the
/// table.
pub fn timer_slots() -> usize {
    timers().slots.len()
}

/// How many timers this process ever set, for tests: a replay sets none.
pub fn timers_ever_set() -> u64 {
    timers().seq
}

/// The run `owner` stops: every timer it set is taken out and its target told now, as
/// when its time came.
pub fn expire_owned(owner: usize) {
    if POLLER.get().is_none() {
        return;
    }
    let due = timers().take_owned(owner);
    for timer in due {
        timer.tell();
    }
}

/// How long the poller thread may wait for descriptors: until the earliest deadline, in
/// nanoseconds from now, or `None` with no timer set. Notes that deadline in `armed`.
fn sleep_for() -> Option<u64> {
    let mut t = timers();
    t.armed = t.heap.first().map_or(NEVER, |d| d.at);
    match t.armed {
        NEVER => None,
        at => Some(at.saturating_sub(now())),
    }
}

/// Takes every timer whose deadline has passed out of the table, into `due`.
fn take_due(due: &mut Vec<Taken>) {
    let mut t = timers();
    if t.heap.is_empty() {
        return;
    }
    let now = now();
    while t.heap.first().is_some_and(|d| d.at <= now) {
        due.push(t.take(0));
    }
}

#[cfg(any(target_os = "macos", target_os = "freebsd"))]
mod sys {
    use crate::net::Dir;

    /// The `kqueue`, twice: it is also what wakes the thread (`wake`), through a user
    /// event with ident 0 and token 0, which no socket has.
    pub fn create() -> Result<(i32, i32), String> {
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
        if let Err(e) = user_event(fd, libc::EV_ADD | libc::EV_CLEAR, 0) {
            // SAFETY: `fd` is the descriptor made above, which nothing else uses.
            unsafe { libc::close(fd) };
            return Err(e);
        }
        Ok((fd, fd))
    }

    /// Changes the user event of `kq`: adds it (`flags`), or triggers it (`fflags`).
    fn user_event(kq: i32, flags: u16, fflags: u32) -> Result<(), String> {
        // SAFETY: as in `watch`.
        let mut change: libc::kevent = unsafe { std::mem::zeroed() };
        change.filter = libc::EVFILT_USER;
        change.flags = flags;
        change.fflags = fflags;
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

    /// Makes the poller thread return from `wait` now, or at once when it next waits.
    pub fn wake(kq: i32, _wake: i32) {
        // A failure leaves the thread asleep until its timeout; the system refuses a
        // trigger of an event that exists only when the descriptor is gone.
        let _ = user_event(kq, 0, libc::NOTE_TRIGGER);
    }

    /// The poller thread saw the wake: nothing to read from a `kqueue`.
    pub fn woken(_wake: i32) {}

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

        /// The token of event `i` and the direction it tells of; token 0 for the wake.
        pub fn get(&self, i: usize) -> (u64, [Option<Dir>; 2]) {
            let e = &self.0[i];
            let dir = match e.filter {
                libc::EVFILT_READ => Dir::Read,
                libc::EVFILT_USER => return (0, [None, None]),
                _ => Dir::Write,
            };
            (e.udata as usize as u64, [Some(dir), None])
        }
    }

    /// Waits for events, for at most `timeout` nanoseconds: how many `events` holds. An
    /// interrupted wait returns with none, and the caller looks at the timers again.
    pub fn wait(kq: i32, events: &mut Events, timeout: Option<u64>) -> usize {
        let limit = timeout.map(|ns| {
            let ns = ns.min(super::LONGEST_WAIT_NS);
            libc::timespec {
                tv_sec: (ns / 1_000_000_000) as libc::time_t,
                tv_nsec: (ns % 1_000_000_000) as libc::c_long,
            }
        });
        let limit = limit.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
        // SAFETY: `events` has room for `BATCH` events; no change is passed; `limit` is
        // null or a `timespec` that lives for the call.
        let n = unsafe {
            libc::kevent(
                kq,
                std::ptr::null(),
                0,
                events.0.as_mut_ptr(),
                BATCH as i32,
                limit,
            )
        };
        n.max(0) as usize
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod sys {
    use crate::net::Dir;

    /// The `epoll`, and an `eventfd` it watches with token 0, which no socket has: a
    /// write to it wakes the thread (`wake`).
    pub fn create() -> Result<(i32, i32), String> {
        let failed = || {
            format!(
                "cannot wait for the network: {}",
                std::io::Error::last_os_error()
            )
        };
        // SAFETY: `epoll_create1` has no memory precondition.
        let fd = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if fd < 0 {
            return Err(failed());
        }
        // SAFETY: `eventfd` has no memory precondition.
        let wake = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        let mut event = libc::epoll_event {
            events: libc::EPOLLIN as u32,
            u64: 0,
        };
        // SAFETY: `event` lives for the call.
        if wake < 0 || unsafe { libc::epoll_ctl(fd, libc::EPOLL_CTL_ADD, wake, &mut event) } < 0 {
            let e = failed();
            // SAFETY: the descriptors made above, which nothing else uses.
            unsafe {
                if wake >= 0 {
                    libc::close(wake);
                }
                libc::close(fd);
            }
            return Err(e);
        }
        Ok((fd, wake))
    }

    /// Makes the poller thread return from `wait` now, or at once when it next waits.
    pub fn wake(_ep: i32, wake: i32) {
        let one: u64 = 1;
        // SAFETY: `one` is 8 bytes that live for the call. A failure means the counter is
        // full: the thread is woken already.
        unsafe { libc::write(wake, (&raw const one).cast(), 8) };
    }

    /// The poller thread saw the wake: empties the counter of the `eventfd`.
    pub fn woken(wake: i32) {
        let mut count: u64 = 0;
        // SAFETY: `count` is 8 bytes that live for the call.
        unsafe { libc::read(wake, (&raw mut count).cast(), 8) };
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

    /// Waits for events, for at most `timeout` nanoseconds, rounded up to a millisecond:
    /// how many `events` holds. An interrupted wait returns with none, and the caller
    /// looks at the timers again.
    /// Waits until `epoll` has an event or `ns` passed. `epoll_wait` counts milliseconds.
    fn wait_below_a_millisecond(ep: i32, ns: u64) {
        let mut fd = libc::pollfd {
            fd: ep,
            events: libc::POLLIN,
            revents: 0,
        };
        let limit = libc::timespec {
            tv_sec: 0,
            tv_nsec: ns as libc::c_long,
        };
        // SAFETY: `fd` and `limit` live for the call, and no signal mask is passed.
        unsafe { libc::ppoll(&raw mut fd, 1, &raw const limit, std::ptr::null()) };
    }

    pub fn wait(ep: i32, events: &mut Events, timeout: Option<u64>) -> usize {
        let ms = match timeout {
            Some(ns @ 1..1_000_000) => {
                wait_below_a_millisecond(ep, ns);
                0
            }
            Some(ns) => ns.min(super::LONGEST_WAIT_NS).div_ceil(1_000_000) as i32,
            None => -1,
        };
        // SAFETY: `events` has room for `BATCH` events.
        let n = unsafe { libc::epoll_wait(ep, events.0.as_mut_ptr(), BATCH as i32, ms) };
        n.max(0) as usize
    }
}

#[cfg(windows)]
mod sys {
    use std::io::{Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::os::windows::io::AsRawSocket;
    use std::sync::{Mutex, OnceLock, PoisonError};

    use crate::net::Dir;

    pub const POLLRDNORM: i16 = 0x0100;
    pub const POLLWRNORM: i16 = 0x0010;
    pub const POLLERR: i16 = 0x0001;
    pub const POLLHUP: i16 = 0x0002;
    pub const POLLNVAL: i16 = 0x0004;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct WsaPollFd {
        pub fd: usize,
        pub events: i16,
        pub revents: i16,
    }

    #[link(name = "ws2_32")]
    unsafe extern "system" {
        pub fn WSAPoll(fd_array: *mut WsaPollFd, fds: u32, timeout: i32) -> i32;
    }

    struct WakePair {
        reader: Mutex<TcpStream>,
        writer: Mutex<TcpStream>,
        read_raw: usize,
    }

    static WAKE: OnceLock<WakePair> = OnceLock::new();
    /// Watched sockets: `(raw_socket, token, read_armed, write_armed)`.
    static WATCHED: Mutex<Vec<(usize, u64, bool, bool)>> = Mutex::new(Vec::new());

    fn watched() -> std::sync::MutexGuard<'static, Vec<(usize, u64, bool, bool)>> {
        WATCHED.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn create() -> Result<(i32, i32), String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("cannot create poller wake socket: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("cannot read poller wake address: {e}"))?;
        let writer = TcpStream::connect(addr)
            .map_err(|e| format!("cannot connect poller wake socket: {e}"))?;
        let (reader, _) = listener
            .accept()
            .map_err(|e| format!("cannot accept poller wake socket: {e}"))?;
        let _ = reader.set_nonblocking(true);
        let _ = writer.set_nonblocking(true);
        let read_raw = reader.as_raw_socket() as usize;
        let _ = WAKE.set(WakePair {
            reader: Mutex::new(reader),
            writer: Mutex::new(writer),
            read_raw,
        });
        Ok((0, 0))
    }

    pub fn wake(_fd: i32, _wake: i32) {
        if let Some(pair) = WAKE.get() {
            let mut w = pair.writer.lock().unwrap_or_else(PoisonError::into_inner);
            let _ = w.write(&[1u8]);
        }
    }

    pub fn woken(_wake: i32) {
        if let Some(pair) = WAKE.get() {
            let mut r = pair.reader.lock().unwrap_or_else(PoisonError::into_inner);
            let mut buf = [0u8; 64];
            while r.read(&mut buf).is_ok_and(|n| n > 0) {}
        }
    }

    pub fn watch(_ep: i32, fd: usize, token: u64, dir: Dir) -> Result<(), String> {
        let mut list = watched();
        if let Some(entry) = list.iter_mut().find(|e| e.1 == token) {
            entry.0 = fd;
            match dir {
                Dir::Read => entry.2 = true,
                Dir::Write => entry.3 = true,
            }
        } else {
            list.push((fd, token, dir == Dir::Read, dir == Dir::Write));
        }
        drop(list);
        wake(0, 0);
        Ok(())
    }

    pub fn forget_token(token: u64) {
        watched().retain(|e| e.1 != token);
    }

    pub struct Events(Vec<(u64, [Option<Dir>; 2])>);

    impl Events {
        pub fn new() -> Events {
            Events(Vec::with_capacity(64))
        }

        pub fn get(&self, i: usize) -> (u64, [Option<Dir>; 2]) {
            self.0[i]
        }
    }

    pub fn wait(_ep: i32, events: &mut Events, timeout: Option<u64>) -> usize {
        events.0.clear();
        let Some(pair) = WAKE.get() else {
            return 0;
        };
        let mut pollfds: Vec<WsaPollFd> = Vec::new();
        let mut tokens: Vec<u64> = Vec::new();
        pollfds.push(WsaPollFd {
            fd: pair.read_raw,
            events: POLLRDNORM,
            revents: 0,
        });
        tokens.push(0);
        {
            let list = watched();
            for &(fd, tok, r, w) in list.iter() {
                let mut ev = 0i16;
                if r {
                    ev |= POLLRDNORM;
                }
                if w {
                    ev |= POLLWRNORM;
                }
                if ev != 0 {
                    pollfds.push(WsaPollFd {
                        fd,
                        events: ev,
                        revents: 0,
                    });
                    tokens.push(tok);
                }
            }
        }
        let ms = timeout.map_or(-1, |ns| {
            ns.min(super::LONGEST_WAIT_NS).div_ceil(1_000_000) as i32
        });
        // SAFETY: `pollfds` holds `pollfds.len()` valid `WsaPollFd` entries.
        let n = unsafe { WSAPoll(pollfds.as_mut_ptr(), pollfds.len() as u32, ms) };
        if n <= 0 {
            return 0;
        }
        let mut drop_nval = Vec::new();
        for (p, tok) in pollfds.iter().zip(tokens) {
            if p.revents == 0 {
                continue;
            }
            if tok == 0 {
                events.0.push((0, [None, None]));
                continue;
            }
            if p.revents & POLLNVAL != 0 {
                drop_nval.push(tok);
                continue;
            }
            let end = p.revents & (POLLERR | POLLHUP) != 0;
            let read = end || p.revents & POLLRDNORM != 0;
            let write = end || p.revents & POLLWRNORM != 0;
            events.0.push((
                tok,
                [read.then_some(Dir::Read), write.then_some(Dir::Write)],
            ));
        }
        if !drop_nval.is_empty() {
            watched().retain(|e| !drop_nval.contains(&e.1));
        }
        events.0.len()
    }

    pub fn poll_ready(items: &[(usize, Dir)], timeout_ms: i32) -> Vec<bool> {
        let mut fds: Vec<WsaPollFd> = items
            .iter()
            .map(|&(fd, dir)| WsaPollFd {
                fd,
                events: match dir {
                    Dir::Read => POLLRDNORM,
                    Dir::Write => POLLWRNORM,
                },
                revents: 0,
            })
            .collect();
        // SAFETY: `fds` holds `fds.len()` valid `WsaPollFd` entries.
        let n = unsafe { WSAPoll(fds.as_mut_ptr(), fds.len() as u32, timeout_ms) };
        if n > 0 {
            fds.into_iter().map(|p| p.revents != 0).collect()
        } else {
            vec![false; items.len()]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    /// A target that keeps what its timers told, in order, and when the last one did.
    #[derive(Default)]
    struct Told {
        got: Mutex<Vec<(usize, u64)>>,
        last: AtomicU64,
        count: AtomicUsize,
    }

    impl Expires for Told {
        fn expired(&self, _: TimerId, a: usize, b: u64) {
            self.got.lock().unwrap().push((a, b));
            self.last.store(now(), Ordering::SeqCst);
            self.count.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Waits until `told` was told `n` times; a hang here fails the test after a minute.
    fn told_times(told: &Told, n: usize) {
        let start = Instant::now();
        while told.count.load(Ordering::SeqCst) < n {
            assert!(start.elapsed() < Duration::from_secs(60), "the timers hang");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A number no other test of the process uses as the owner of its timers.
    fn owner() -> usize {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        NEXT.fetch_add(1, Ordering::SeqCst)
    }

    #[test]
    fn timers_tell_their_targets_in_the_order_of_their_deadlines_and_never_early() {
        let told = Arc::new(Told::default());
        let me = owner();
        let start = now();
        // Set in an order that is not the order of the deadlines.
        let ms = [400u64, 50, 250, 100, 300, 10, 200, 350, 150];
        for &d in &ms {
            let at = start + d * 1_000_000;
            set(at, me, told.clone(), d as usize, at).unwrap();
        }
        told_times(&told, ms.len());
        let end = now();
        let got = told.got.lock().unwrap().clone();
        let mut sorted = ms.to_vec();
        sorted.sort_unstable();
        assert_eq!(
            got.iter().map(|g| g.0 as u64).collect::<Vec<_>>(),
            sorted,
            "the order of the deadlines"
        );
        assert!(end >= start + 400_000_000, "the last timer came early");
    }

    #[test]
    fn a_cancelled_timer_tells_nothing_and_its_id_names_no_later_timer() {
        let told = Arc::new(Told::default());
        let me = owner();
        let far = deadline(600_000);
        let a = set(far, me, told.clone(), 1, 0).unwrap();
        let b = set(far, me, told.clone(), 2, 0).unwrap();
        assert!(is_set(a) && is_set(b));
        assert!(cancel(a), "the timer was set");
        assert!(!cancel(a), "a second cancel finds none");
        assert!(!is_set(a));
        // The next timer may take the slot of `a`: the old id does not name it.
        let c = set(far, me, told.clone(), 3, 0).unwrap();
        assert!(!is_set(a) && !cancel(a));
        assert!(cancel(b) && cancel(c));
        assert_eq!(told.count.load(Ordering::SeqCst), 0);
        assert_eq!(
            Arc::strong_count(&told),
            1,
            "a cancelled timer keeps no target"
        );
    }

    #[test]
    fn a_stop_tells_every_timer_of_its_run_now_and_leaves_the_others() {
        let (mine, other) = (Arc::new(Told::default()), Arc::new(Told::default()));
        let (me, them) = (owner(), owner());
        let far = deadline(600_000);
        for i in 0..100 {
            set(far, me, mine.clone(), i, 0).unwrap();
        }
        let kept: Vec<TimerId> = (0..100)
            .map(|i| set(far, them, other.clone(), i, 0).unwrap())
            .collect();
        expire_owned(me);
        assert_eq!(mine.count.load(Ordering::SeqCst), 100);
        let mut got: Vec<usize> = mine.got.lock().unwrap().iter().map(|g| g.0).collect();
        got.sort_unstable();
        assert_eq!(got, (0..100).collect::<Vec<_>>());
        assert_eq!(other.count.load(Ordering::SeqCst), 0);
        assert!(kept.iter().all(|&id| cancel(id)));
        assert_eq!(Arc::strong_count(&mine), 1);
    }

    /// A table of its own with timers of (deadline, owner), set in that order.
    fn table(timers: &[(u64, usize)]) -> Timers {
        let mut t = Timers {
            heap: Vec::new(),
            slots: Vec::new(),
            free: Vec::new(),
            seq: 0,
            armed: NEVER,
        };
        let told: Arc<dyn Expires> = Arc::new(Told::default());
        for &(at, owner) in timers {
            t.insert(at, owner, told.clone(), at as usize, 0);
        }
        t
    }

    /// The deadlines left in the heap of `t`, sorted, after a check of the heap's order.
    fn left(t: &Timers) -> Vec<u64> {
        for (i, d) in t.heap.iter().enumerate() {
            assert!(i == 0 || t.heap[(i - 1) / 2].at <= d.at, "the heap's order");
            assert_eq!(t.slots[d.slot as usize].pos as usize, i);
        }
        let mut at: Vec<u64> = t.heap.iter().map(|d| d.at).collect();
        at.sort_unstable();
        at
    }

    #[test]
    fn a_stop_takes_every_timer_of_its_run_out_of_a_heap_that_other_runs_share() {
        // Taking 11 at index 3 moves 4, the last, there and then up to index 1, which a
        // search that only went on from index 3 had passed: 4 stayed set.
        let (mine, other) = (7, 8);
        let mut t = table(&[
            (1, other),
            (10, other),
            (2, other),
            (11, mine),
            (12, other),
            (3, other),
            (4, mine),
        ]);
        let heap: Vec<u64> = t.heap.iter().map(|d| d.at).collect();
        assert_eq!(heap, [1, 10, 2, 11, 12, 3, 4], "the heap of the example");
        let mut taken: Vec<usize> = t.take_owned(mine).iter().map(|x| x.a).collect();
        taken.sort_unstable();
        assert_eq!(taken, [4, 11]);
        assert_eq!(left(&t), [1, 2, 3, 10, 12]);
        // Mixed owners and deadlines, by a fixed generator.
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for round in 0..200 {
            let n = 1 + next() % 60;
            let timers: Vec<(u64, usize)> = (0..n)
                .map(|_| (next() % 1000, (next() % 3) as usize))
                .collect();
            let mut t = table(&timers);
            let owner = (next() % 3) as usize;
            let mut taken: Vec<u64> = (t.take_owned(owner).iter()).map(|x| x.a as u64).collect();
            taken.sort_unstable();
            let split = |keep: bool| {
                let mut v: Vec<u64> = (timers.iter())
                    .filter(|x| (x.1 == owner) == keep)
                    .map(|x| x.0)
                    .collect();
                v.sort_unstable();
                v
            };
            assert_eq!(taken, split(true), "round {round}: the timers of the run");
            assert_eq!(left(&t), split(false), "round {round}: the others");
        }
    }

    #[test]
    fn a_deadline_does_not_overflow_for_any_number_of_milliseconds() {
        assert_eq!(deadline(0), 0);
        assert_eq!(deadline(-1), 0);
        assert_eq!(deadline(i64::MIN), 0);
        assert_eq!(deadline(i64::MAX), NEVER);
        // 292 years fit the clock; 584 do not.
        assert!(deadline(i64::MAX / 1_000_000) < NEVER);
        assert_eq!(deadline(i64::MAX / 250_000), NEVER);
        let before = now();
        let soon = deadline(1);
        assert!(soon >= before + 1_000_000 && soon <= now() + 1_000_000);
    }

    #[test]
    fn timers_set_and_cancelled_from_several_threads_are_each_told_once_or_not_at_all() {
        // The heap keeps its order while timers are taken from the middle: each thread
        // sets timers with mixed deadlines and cancels half of them, and the rest come
        // due.
        let told = Arc::new(Told::default());
        let me = owner();
        let due = std::thread::scope(|s| {
            let threads: Vec<_> = (0..4u64)
                .map(|t| {
                    let told = told.clone();
                    s.spawn(move || {
                        let mut due = 0;
                        for i in 0..2_000u64 {
                            let at = now() + ((i * 7919 + t * 13) % 20) * 1_000_000;
                            let id = set(at, me, told.clone(), 0, at).unwrap();
                            match i % 2 {
                                0 => due += usize::from(!cancel(id)),
                                _ => due += 1,
                            }
                        }
                        due
                    })
                })
                .collect();
            threads
                .into_iter()
                .map(|t| t.join().unwrap())
                .sum::<usize>()
        });
        told_times(&told, due);
        // The poller gives up its last reference after it told the target.
        let start = Instant::now();
        while Arc::strong_count(&told) > 1 {
            assert!(start.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(1));
        }
        let got = told.got.lock().unwrap();
        assert_eq!(got.len(), due, "each timer was told once");
        assert!(
            got.iter().all(|&(_, at)| at <= now()),
            "no timer was told early"
        );
    }

    /// Plan 094 asked for both designs measured for 100,000 timers. Run with
    /// `cargo test --release --lib the_cost_of_100_000_timers -- --ignored --nocapture`.
    ///
    /// The heap is this module's table, through `set` and `cancel`. The other design is
    /// one `EVFILT_TIMER` event per timer in a `kqueue` of its own: a `kevent` call to
    /// set one, a `kevent` call with `EV_DELETE` to cancel one, and the events read 256
    /// at a time when they come due.
    ///
    /// Measured on 2026-11-15 on a 28-core arm64 Mac, load averages 3.61 3.43 3.48, least
    /// of 5 rounds, nanoseconds per timer:
    ///
    /// | step                                   | heap | timer events |
    /// |----------------------------------------|------|--------------|
    /// | set (60 s away)                        | 12   | 15,086       |
    /// | cancel                                 | 46   | 14,723       |
    /// | tell all, from the deadline to the last | 71   | 70           |
    ///
    /// The heap is kept.
    #[cfg(any(target_os = "macos", target_os = "freebsd"))]
    #[test]
    #[ignore = "a measurement, not a check"]
    fn the_cost_of_100_000_timers_in_a_heap_and_as_timer_events_of_the_system() {
        const N: usize = 100_000;
        let per = |d: Duration| d.as_nanos() as u64 / N as u64;
        let mut heap = [u64::MAX; 3];
        let mut system = [u64::MAX; 3];
        for _ in 0..5 {
            // The heap.
            let told = Arc::new(Told::default());
            let me = owner();
            let far = deadline(60_000);
            let start = Instant::now();
            let ids: Vec<TimerId> = (0..N)
                .map(|i| set(far + i as u64, me, told.clone(), i, 0).unwrap())
                .collect();
            heap[0] = heap[0].min(per(start.elapsed()));
            let start = Instant::now();
            for id in ids {
                assert!(cancel(id));
            }
            heap[1] = heap[1].min(per(start.elapsed()));
            // From the deadline of all to the time the last was told.
            let at = deadline(300);
            for i in 0..N {
                set(at, me, told.clone(), i, 0).unwrap();
            }
            told_times(&told, N);
            let last = told.last.load(Ordering::SeqCst);
            heap[2] = heap[2].min((last - at) / N as u64);

            // One timer event of the system per timer.
            // SAFETY: `kqueue` has no memory precondition.
            let kq = unsafe { libc::kqueue() };
            assert!(kq >= 0);
            let change = |ident: usize, flags: u16, ms: isize| {
                // SAFETY: `kevent` is a C struct for which all zeros is a value.
                let mut c: libc::kevent = unsafe { std::mem::zeroed() };
                c.ident = ident;
                c.filter = libc::EVFILT_TIMER;
                c.flags = flags;
                c.data = ms;
                // SAFETY: one change, no events asked for.
                let r =
                    unsafe { libc::kevent(kq, &c, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
                assert_eq!(r, 0, "{}", std::io::Error::last_os_error());
            };
            let start = Instant::now();
            for i in 0..N {
                change(i, libc::EV_ADD | libc::EV_ONESHOT, 60_000);
            }
            system[0] = system[0].min(per(start.elapsed()));
            let start = Instant::now();
            for i in 0..N {
                change(i, libc::EV_DELETE, 0);
            }
            system[1] = system[1].min(per(start.elapsed()));
            // Each timer is due 3 s after it was set, and setting all takes less: from the
            // time the last was set plus 3 s to the time the last event was read.
            for i in 0..N {
                change(i, libc::EV_ADD | libc::EV_ONESHOT, 3_000);
            }
            let start = Instant::now() + Duration::from_secs(3);
            // SAFETY: as above.
            let mut events: Vec<libc::kevent> = vec![unsafe { std::mem::zeroed() }; 256];
            let mut got = 0;
            while got < N {
                // SAFETY: `events` has room for 256 events.
                let n = unsafe {
                    libc::kevent(
                        kq,
                        std::ptr::null(),
                        0,
                        events.as_mut_ptr(),
                        256,
                        std::ptr::null(),
                    )
                };
                assert!(n >= 0);
                got += n as usize;
            }
            system[2] = system[2].min(per(Instant::now().saturating_duration_since(start)));
            // SAFETY: the descriptor made above.
            unsafe { libc::close(kq) };
        }
        println!("nanoseconds per timer, least of 5 rounds of {N}:");
        println!("step    heap  timer events");
        for (i, step) in ["set", "cancel", "tell"].iter().enumerate() {
            println!("{step:<7} {:>4}  {:>4}", heap[i], system[i]);
        }
    }
}

//! Threads for the system calls of slow effects (plan 085).
//!
//! A task that makes a slow effect (`host::SLOW`) on a run that can overlap leaves its
//! thread (`tasks::Here::effect`), and the call goes here: to a thread of this process
//! that does nothing else, never one of a run's pool, so the `--tasks N` threads stay
//! free for tasks. The threads belong to the process, not to a run: a call that a stop
//! left behind (a read of standard input that never returns) keeps its thread and owns
//! everything it uses, and the run that made it ends without it.
//!
//! The threads are made when a call finds none free, kept `KEEP` after their last call
//! for the next, and at most `MOST` live at once. A call submitted while `MOST` threads
//! are busy waits on the queue, first in first out, for the first thread that is free.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The most threads for blocking calls that live at once.
pub const MOST: usize = 64;

/// How long a thread with no call waits for one before it ends.
pub const KEEP: Duration = Duration::from_secs(1);

/// The name of each thread, which tests count.
pub const NAME: &str = "rift-effect";

/// The stack of each thread: a call runs a system call and builds its result.
const STACK: usize = 256 << 10;

/// A call: what a slow effect waits for, and the hand-over of its result.
pub type Call = Box<dyn FnOnce() + Send>;

/// How many threads look for a call at once before they wait (`spin`).
const SPINNERS: usize = 2;

/// How long a thread that ended a call looks for the next before it waits: a task whose
/// effects follow each other submits its next call within this, and a thread that is
/// looking takes it with no wakeup, which costs some microseconds each way.
const SPIN: Duration = Duration::from_micros(50);

struct State {
    calls: VecDeque<Call>,
    /// The threads that live.
    threads: usize,
    /// Of those, the threads that wait for a call.
    idle: usize,
    /// And the threads that look for one (`spin`).
    spinning: usize,
}

static STATE: Mutex<State> = Mutex::new(State {
    calls: VecDeque::new(),
    threads: 0,
    idle: 0,
    spinning: 0,
});

/// How many calls are on the queue, for a thread that looks for one without the lock;
/// set under it.
static QUEUED: AtomicUsize = AtomicUsize::new(0);

/// Looks for a call for `SPIN`, without the lock.
fn spin() {
    let start = Instant::now();
    loop {
        for _ in 0..64 {
            if QUEUED.load(Ordering::Relaxed) > 0 {
                return;
            }
            std::hint::spin_loop();
        }
        if start.elapsed() >= SPIN {
            return;
        }
    }
}

/// A call came, for a thread that waits.
static WORK: Condvar = Condvar::new();

/// The most threads that lived at once, and the calls submitted, for tests.
static PEAK: AtomicUsize = AtomicUsize::new(0);
static SUBMITTED: AtomicU64 = AtomicU64::new(0);
static PANICS: AtomicU64 = AtomicU64::new(0);
static RUNNING: AtomicUsize = AtomicUsize::new(0);

fn lock() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `call` on a thread for blocking calls: a free one, a new one when none is free
/// and fewer than `MOST` live, or the first that becomes free. When the system gives no
/// thread and none lives, the call runs on this thread.
pub fn submit(call: Call) {
    SUBMITTED.fetch_add(1, Ordering::Relaxed);
    let mut s = lock();
    s.calls.push_back(call);
    QUEUED.store(s.calls.len(), Ordering::Relaxed);
    // A thread that spins takes a call without being woken (and wakes a waiting thread
    // for the calls left, `serve`); each thread that waits takes one when it is woken.
    if s.calls.len() <= s.spinning {
        return;
    }
    if s.calls.len() <= s.spinning + s.idle {
        WORK.notify_one();
        return;
    }
    if s.threads == MOST {
        return;
    }
    s.threads += 1;
    PEAK.fetch_max(s.threads, Ordering::Relaxed);
    drop(s);
    let made = std::thread::Builder::new()
        .name(NAME.into())
        .stack_size(STACK)
        .spawn(serve);
    if made.is_ok() {
        return;
    }
    let mut s = lock();
    s.threads -= 1;
    // No thread will take the calls: this one runs them, as a slow effect ran before
    // there were threads for it.
    while s.threads == 0
        && let Some(call) = s.calls.pop_front()
    {
        QUEUED.store(s.calls.len(), Ordering::Relaxed);
        RUNNING.fetch_add(1, Ordering::SeqCst);
        drop(s);
        run_call(call);
        s = lock();
    }
}

/// The loop of a thread for blocking calls: takes calls until none comes for `KEEP`.
fn serve() {
    let mut s = lock();
    // Whether the thread looked for a call since its last one.
    let mut spun = false;
    loop {
        if let Some(call) = s.calls.pop_front() {
            spun = false;
            QUEUED.store(s.calls.len(), Ordering::Relaxed);
            // Counted before the lock goes, so a call is always queued or running.
            RUNNING.fetch_add(1, Ordering::SeqCst);
            // Calls left that no spinning thread will take wake a thread that waits.
            if s.calls.len() > s.spinning && s.idle > 0 {
                WORK.notify_one();
            }
            drop(s);
            run_call(call);
            s = lock();
            continue;
        }
        if !spun && s.spinning < SPINNERS {
            spun = true;
            s.spinning += 1;
            drop(s);
            spin();
            s = lock();
            s.spinning -= 1;
            continue;
        }
        s.idle += 1;
        let (g, waited) = WORK
            .wait_timeout(s, KEEP)
            .unwrap_or_else(PoisonError::into_inner);
        s = g;
        s.idle -= 1;
        if waited.timed_out() && s.calls.is_empty() {
            s.threads -= 1;
            return;
        }
    }
}

/// How many threads for blocking calls live.
pub fn threads() -> usize {
    lock().threads
}

/// The most threads for blocking calls that lived at once in this process.
pub fn peak() -> usize {
    PEAK.load(Ordering::Relaxed)
}

/// How many calls this process submitted.
pub fn submitted() -> u64 {
    SUBMITTED.load(Ordering::Relaxed)
}

/// Runs `call`. A call hands the panics of the system call over to its task
/// (`tasks::Flight::perform`), so a panic that reaches here is a bug of the runtime: it is
/// counted (`panics`), the default hook has printed it, and the thread goes on serving
/// calls, still counted in `State::threads`.
/// The caller counted the call in `RUNNING`.
fn run_call(call: Call) {
    if catch_unwind(AssertUnwindSafe(call)).is_err() {
        PANICS.fetch_add(1, Ordering::Relaxed);
    }
    // The drop of the call's arguments can have left loans on this thread, which is no
    // run's and can wait long for its next call.
    crate::loan::settle();
    RUNNING.fetch_sub(1, Ordering::SeqCst);
}

/// Runs `call` on this thread as a thread for blocking calls runs one.
#[cfg(test)]
pub(crate) fn run_here(call: Call) {
    RUNNING.fetch_add(1, Ordering::SeqCst);
    run_call(call);
}

/// How many calls are submitted and have not ended: those on the queue and those that run,
/// also the calls a stop left behind, for tests.
pub fn unfinished() -> usize {
    QUEUED.load(Ordering::SeqCst) + RUNNING.load(Ordering::SeqCst)
}

/// How many panics reached a thread for blocking calls in this process: 0 unless the
/// runtime has a bug. The tests assert it.
pub fn panics() -> u64 {
    PANICS.load(Ordering::Relaxed)
}

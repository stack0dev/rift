//! A lock for data held a short time (plan 083): a channel's state, which an operation
//! holds for a few dozen instructions. A thread that finds it taken tries again for a
//! bounded number of rounds (`SPINS`) before it sleeps, since sleeping in the kernel and
//! being woken costs far more than the wait. Then it sleeps until an unlock wakes it: no
//! thread spins without bound, as the machine may have fewer cores free than threads.
//!
//! The state is one word: `LOCKED` while a thread holds the lock, `QUEUED` while the
//! queue of sleeping threads is not empty, `WAKING` while a thread an unlock woke has not
//! yet taken the lock or slept again, and `QUEUE_LOCKED` while a thread changes the queue.
//! Taking a free lock is one compare and swap (`0` to `LOCKED`), and so is giving up a
//! lock no thread sleeps for (`LOCKED` to `0`). The queue is a list of the nodes of the
//! sleeping threads, first in first out, linked through the nodes, each on the stack of
//! its thread, which sleeps with `thread::park`. A thread holds `QUEUE_LOCKED` for a few
//! instructions, to link or unlink a node, so a thread that finds it set spins (and
//! yields its core after a while) rather than sleep. An unlock wakes one thread at most
//! while none is `WAKING`, so threads are not woken in a crowd to find the lock taken.
//!
//! Why a wakeup is not lost: a thread that goes to sleep sets `QUEUED` and links its node
//! while it holds `QUEUE_LOCKED`, with one compare and swap that also finds `LOCKED` set
//! (when it finds the lock free it takes it and does not sleep). While `QUEUED` is set,
//! an unlock cannot take the one-instruction path. When `WAKING` is clear it takes
//! `QUEUE_LOCKED`, after the sleeper linked its node and let the bit go, and wakes the
//! first node; when `WAKING` is set it gives the lock up only, and the thread that is
//! waking takes the lock (and wakes the next at its own unlock) or sleeps again while
//! another thread holds it (which wakes the next at its unlock). While no thread holds
//! `QUEUE_LOCKED`, `QUEUED` is set exactly when the queue is not empty: only a holder of
//! `QUEUE_LOCKED` sets it, links, unlinks, or clears it, and every other change of the
//! word keeps the bit. A node is woken by setting its `woken` flag and then `unpark`; the
//! sleeper parks until it sees the flag, so an `unpark` that comes before the `park` is
//! not lost either (`park` returns at once for a thread already unparked, and a spurious
//! return finds the flag clear).
//!
//! Why no thread waits for good: an unlock that wakes a node gives the lock up, and the
//! woken thread tries to take it, as do threads that arrive meanwhile. When it fails, it
//! goes back first in the queue as a thread that starves (`Node::starving`); the next
//! unlock that finds a starving node first (with `WAKING` clear, which the starving thread
//! cleared as it slept again) hands the lock to it (the word keeps `LOCKED`, so no other
//! thread takes it) instead of giving it up. Each node gets first in the queue after the
//! nodes before it, so a thread that sleeps gets the lock within two wakeups once its node
//! is first, and the nodes before it each get it the same way.

use std::cell::UnsafeCell;
use std::ops::{Deref, DerefMut};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::thread::Thread;

/// A thread holds the lock.
const LOCKED: u32 = 1;
/// The queue of sleeping threads is not empty.
const QUEUED: u32 = 2;
/// An unlock woke a sleeping thread, which has not yet taken the lock or slept again.
const WAKING: u32 = 4;
/// A thread links or unlinks a node of the queue.
const QUEUE_LOCKED: u32 = 8;

/// How many times a thread that finds the lock taken tries again before it sleeps: some
/// hundreds of nanoseconds, more than a channel operation holds the lock and less than a
/// thread takes to sleep and be woken.
const SPINS: u32 = 64;

/// How many times a thread that finds `QUEUE_LOCKED` set tries again before it yields its
/// core to the thread that holds it, which may have been stopped by the system.
const QUEUE_SPINS: u32 = 16;

/// The node of a sleeping thread, on its stack while it sleeps.
struct Node {
    thread: Thread,
    /// The next node of the queue.
    next: AtomicPtr<Node>,
    /// Set once the node is out of the queue: the thread may go on.
    woken: AtomicBool,
    /// Set with `woken` when the unlock handed the lock to this thread.
    handed: AtomicBool,
    /// The thread was woken before and found the lock taken: the next unlock hands the
    /// lock to it.
    starving: AtomicBool,
}

/// A lock around a `T`, for data held a short time (see the module's comment).
pub struct Lock<T> {
    state: AtomicU32,
    /// The first and the last node of the queue, read and written by the holder of
    /// `QUEUE_LOCKED`.
    head: AtomicPtr<Node>,
    tail: AtomicPtr<Node>,
    value: UnsafeCell<T>,
}

// SAFETY: the lock gives one thread at a time access to the value, so `T: Send` is enough,
// as for `Mutex`; the queue holds nodes only while their threads sleep for them.
unsafe impl<T: Send> Sync for Lock<T> {}
// SAFETY: as for `Mutex`.
unsafe impl<T: Send> Send for Lock<T> {}

// A panic while a thread holds the lock gives the lock up as the guard drops, and does not
// mark the value, as a `Mutex` would: a user keeps each change of the value whole between
// calls that can panic (`channel.rs` does), so the value is whole after a panic too.
impl<T> std::panic::UnwindSafe for Lock<T> {}
impl<T> std::panic::RefUnwindSafe for Lock<T> {}

/// The lock held: access to the value until it is dropped.
pub struct Guard<'a, T> {
    lock: &'a Lock<T>,
}

impl<T> Lock<T> {
    pub fn new(value: T) -> Lock<T> {
        Lock {
            state: AtomicU32::new(0),
            head: AtomicPtr::new(ptr::null_mut()),
            tail: AtomicPtr::new(ptr::null_mut()),
            value: UnsafeCell::new(value),
        }
    }

    /// Takes the lock, waiting while another thread holds it.
    #[inline]
    pub fn lock(&self) -> Guard<'_, T> {
        if self
            .state
            .compare_exchange_weak(0, LOCKED, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            self.lock_slow();
        }
        Guard { lock: self }
    }

    pub fn into_inner(self) -> T {
        self.value.into_inner()
    }

    /// Takes the lock if it is free: true when it did.
    fn try_take(&self) -> bool {
        let mut s = self.state.load(Ordering::Relaxed);
        while s & LOCKED == 0 {
            match self.state.compare_exchange_weak(
                s,
                s | LOCKED,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(now) => s = now,
            }
        }
        false
    }

    /// Not inlined: `thread::current` reads a thread-local, and a frame of a stack run
    /// must not keep its address across a switch (`tasks::Leave::suspend`).
    #[cold]
    #[inline(never)]
    fn lock_slow(&self) {
        for _ in 0..SPINS {
            if self.try_take() {
                return;
            }
            std::hint::spin_loop();
        }
        let node = Node {
            thread: std::thread::current(),
            next: AtomicPtr::new(ptr::null_mut()),
            woken: AtomicBool::new(false),
            handed: AtomicBool::new(false),
            starving: AtomicBool::new(false),
        };
        // Woken, and the lock was given up for any thread to take: this thread takes it,
        // or sleeps again as one that starves. Either way it clears `WAKING`, in `sleep`.
        while !self.sleep(&node) {
            node.starving.store(true, Ordering::Relaxed);
            node.woken.store(false, Ordering::Relaxed);
        }
    }

    /// Sets `QUEUE_LOCKED` in the word, which is `s` or changes from it: the word then.
    fn lock_queue(&self, mut s: u32) -> u32 {
        let mut spins = 0;
        loop {
            if s & QUEUE_LOCKED == 0 {
                match self.state.compare_exchange_weak(
                    s,
                    s | QUEUE_LOCKED,
                    Ordering::Acquire,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => return s | QUEUE_LOCKED,
                    Err(now) => {
                        s = now;
                        continue;
                    }
                }
            }
            spins += 1;
            match spins < QUEUE_SPINS {
                true => std::hint::spin_loop(),
                false => std::thread::yield_now(),
            }
            s = self.state.load(Ordering::Relaxed);
        }
    }

    /// Takes the lock, or links `node` in the queue and sleeps until an unlock wakes it:
    /// true when this thread holds the lock then, false when it must try again. A node
    /// that was woken before (`starving`) clears `WAKING` with the same change.
    fn sleep(&self, node: &Node) -> bool {
        let starving = node.starving.load(Ordering::Relaxed);
        let clear = match starving {
            true => !WAKING,
            false => !0,
        };
        let mut s = self.state.load(Ordering::Relaxed);
        loop {
            // A free lock is taken without the queue.
            if s & LOCKED == 0 {
                match self.state.compare_exchange_weak(
                    s,
                    (s | LOCKED) & clear,
                    Ordering::Acquire,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => return true,
                    Err(now) => {
                        s = now;
                        continue;
                    }
                }
            }
            s = self.lock_queue(s);
            // With `QUEUE_LOCKED` held: `QUEUED` with the lock still taken, or the lock
            // if it was given up meanwhile; and `QUEUE_LOCKED` let go in the same change
            // when the lock is taken.
            let to = match s & LOCKED {
                0 => (s | LOCKED) & clear & !QUEUE_LOCKED,
                _ => (s | QUEUED) & clear,
            };
            match self
                .state
                .compare_exchange(s, to, Ordering::Acquire, Ordering::Relaxed)
            {
                Ok(_) if s & LOCKED == 0 => return true,
                Ok(_) => break,
                Err(now) => {
                    // Only the lock or `WAKING` changed; `QUEUE_LOCKED` is this thread's.
                    self.state.fetch_and(!QUEUE_LOCKED, Ordering::Release);
                    s = now & !QUEUE_LOCKED;
                }
            }
        }
        // A thread that starves goes first, before the threads that came after it.
        let me = node as *const Node as *mut Node;
        let head = self.head.load(Ordering::Relaxed);
        if starving || head.is_null() {
            node.next.store(head, Ordering::Relaxed);
            self.head.store(me, Ordering::Relaxed);
            if head.is_null() {
                self.tail.store(me, Ordering::Relaxed);
            }
        } else {
            node.next.store(ptr::null_mut(), Ordering::Relaxed);
            let tail = self.tail.load(Ordering::Relaxed);
            // SAFETY: `tail` is a node of the queue, whose thread sleeps until it is
            // woken, and this thread holds `QUEUE_LOCKED`.
            unsafe { (*tail).next.store(me, Ordering::Relaxed) };
            self.tail.store(me, Ordering::Relaxed);
        }
        self.state.fetch_and(!QUEUE_LOCKED, Ordering::Release);
        while !node.woken.load(Ordering::Acquire) {
            std::thread::park();
        }
        node.handed.load(Ordering::Relaxed)
    }

    /// Gives the lock up.
    #[inline]
    fn unlock(&self) {
        if self
            .state
            .compare_exchange(LOCKED, 0, Ordering::Release, Ordering::Relaxed)
            .is_err()
        {
            self.unlock_slow();
        }
    }

    /// Gives the lock up while a woken thread is on its way (`WAKING`), else hands it to
    /// the first sleeping thread when that one starves, or gives it up and wakes that
    /// thread.
    #[cold]
    fn unlock_slow(&self) {
        let mut s = self.state.load(Ordering::Relaxed);
        while s & WAKING != 0 || s & QUEUED == 0 {
            match self.state.compare_exchange_weak(
                s,
                s & !LOCKED,
                Ordering::Release,
                Ordering::Relaxed,
            ) {
                Ok(_) => return,
                Err(now) => s = now,
            }
        }
        // `QUEUED` is set and `WAKING` clear, and so they stay: `WAKING` is set only
        // here by the holder of the lock, and `QUEUED` is cleared only here.
        s = self.lock_queue(s);
        let first = self.head.load(Ordering::Relaxed);
        // SAFETY: `QUEUED` is set and this thread holds `QUEUE_LOCKED`, so `first` is the
        // first node of the queue, whose thread waits in `sleep` until `woken` is set
        // below.
        let node = unsafe { &*first };
        let next = node.next.load(Ordering::Relaxed);
        self.head.store(next, Ordering::Relaxed);
        if next.is_null() {
            self.tail.store(ptr::null_mut(), Ordering::Relaxed);
        }
        let queued = if next.is_null() { 0 } else { QUEUED };
        let hand = node.starving.load(Ordering::Relaxed);
        let to = match hand {
            true => LOCKED | queued,
            false => WAKING | queued,
        };
        // Only `LOCKED`, `QUEUED`, and `QUEUE_LOCKED` are set, and while this thread holds
        // the last two no other thread changes the word: a thread that spins finds the
        // lock taken, and one that sleeps finds the queue taken.
        debug_assert_eq!(s, LOCKED | QUEUED | QUEUE_LOCKED);
        self.state.store(to, Ordering::Release);
        let thread = node.thread.clone();
        node.handed.store(hand, Ordering::Relaxed);
        // After this store the node may be gone: its thread may return from `sleep`.
        node.woken.store(true, Ordering::Release);
        thread.unpark();
    }
}

impl<T> Deref for Guard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the guard holds the lock, so no other thread reaches the value.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as in `deref`, and the guard is borrowed mutably.
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for Guard<'_, T> {
    #[inline]
    fn drop(&mut self) {
        self.lock.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_gives_its_value_and_takes_it_back() {
        let l = Lock::new(vec![1]);
        l.lock().push(2);
        assert_eq!(*l.lock(), [1, 2]);
        assert_eq!(l.into_inner(), [1, 2]);
    }

    #[test]
    fn many_threads_that_count_under_the_lock_lose_no_count() {
        let (threads, each) = if cfg!(miri) { (4, 50) } else { (16, 20_000) };
        let l = Lock::new(0u64);
        std::thread::scope(|s| {
            for _ in 0..threads {
                let l = &l;
                s.spawn(move || {
                    for _ in 0..each {
                        let mut g = l.lock();
                        // A read and a write apart, so that two holders at once would lose
                        // a count.
                        let n = *g;
                        std::hint::spin_loop();
                        *g = n + 1;
                    }
                });
            }
        });
        assert_eq!(*l.lock(), threads * each);
        assert_eq!(l.state.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_thread_that_sleeps_for_the_lock_is_woken_by_the_unlock() {
        let l = Lock::new(0);
        let g = l.lock();
        std::thread::scope(|s| {
            let waiter = s.spawn(|| *l.lock() + 1);
            // The waiter spins, then sleeps: it sets `QUEUED` only once it sleeps.
            while l.state.load(Ordering::Relaxed) & QUEUED == 0 {
                std::thread::yield_now();
            }
            drop(g);
            assert_eq!(waiter.join().unwrap(), 1);
        });
        assert_eq!(l.state.load(Ordering::Relaxed), 0);
    }

    /// Whether the first node of the queue starves, once a node is linked and no thread
    /// changes the queue.
    fn first_starves(l: &Lock<Vec<&str>>) -> Option<bool> {
        let s = l.state.load(Ordering::Acquire);
        if s & QUEUED == 0 || s & QUEUE_LOCKED != 0 {
            return None;
        }
        let first = l.head.load(Ordering::Relaxed);
        // SAFETY: the test holds the lock, so the node stays in the queue: only an unlock
        // takes it out.
        Some(unsafe { (*first).starving.load(Ordering::Relaxed) })
    }

    #[test]
    fn a_woken_thread_that_finds_the_lock_taken_gets_it_handed_at_the_next_unlock() {
        let l = Lock::new(Vec::new());
        let g = l.lock();
        std::thread::scope(|s| {
            let waiter = s.spawn(|| l.lock().push("waiter"));
            while l.state.load(Ordering::Relaxed) & QUEUED == 0 {
                std::thread::yield_now();
            }
            // Wakes the waiter and takes the lock again at once, as a thread that keeps
            // taking it would. Unless the waiter took it first, it finds it taken and
            // sleeps again, first in the queue, as a thread that starves.
            drop(g);
            let mut g = l.lock();
            if g.is_empty() {
                while first_starves(&l) != Some(true) {
                    std::thread::yield_now();
                }
                g.push("holder");
                // This unlock hands the lock to the waiter: a lock taken at once after it
                // waits until the waiter gave it up.
                drop(g);
                l.lock().push("after");
                assert_eq!(*l.lock(), ["holder", "waiter", "after"]);
            } else {
                assert_eq!(*g, ["waiter"]);
                drop(g);
            }
            waiter.join().unwrap();
        });
        assert_eq!(l.state.load(Ordering::Relaxed), 0);
    }
}

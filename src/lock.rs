//! A lock for data held a short time (plans 083 and 084): a channel's state, which an
//! operation holds for a few dozen instructions, and a thread's queue of ready stack runs.
//! Taking a free lock is one compare and swap, and so is giving up a lock no thread waits
//! for. A thread that finds it taken tries again a few times (`SPINS`), then a few more
//! times after it gave its core to the system (`YIELDS`), then links itself in the lock's
//! queue of waiters and sleeps (`std::thread::park`) until an unlock wakes it: no thread
//! spins without bound, as the machine may have fewer cores free than threads.
//!
//! The spin is short on purpose. Plan 083 measured the channels benchmark with 8
//! producers and 8 consumers on one channel: with 16 or more rounds, the threads that
//! wait keep getting the lock in turn, the channel's memory moves between cores at each
//! operation, and 2 threads took 1.3 to 1.9 seconds; with 4 rounds a thread that finds
//! the lock taken soon sleeps, the thread that holds it goes on alone at the speed of one
//! thread, and 2 threads took 0.49 seconds. Plan 084 measured the yields: with none, 8
//! threads took 1.2 seconds and 28 threads 1.8; with 4 yields, 0.9 and 1.1, as a thread
//! that yields lets the holder's thread run and then often takes the lock without the
//! cost of a sleep and a wake. 2 yields gave 0.95 and 1.2, 8 gave 0.9 and 1.1 with more
//! CPU time, and 16 busy rounds were slower than 4 on 2 threads (0.8 seconds against 0.4).
//!
//! The state is one word: `LOCKED` while a thread holds the lock, `CONTENDED` while the
//! next unlock must wake a waiter, `QUEUE` while a thread reads or writes the queue of
//! waiters, and `HEIR` while the first waiter starves and the next unlock hands the lock to
//! it. The queue is a list of `Waiter`s, each on the stack of the thread that waits, from
//! `head`, which only the thread that set `QUEUE` reads or writes. A thread sets `QUEUE`
//! for a few instructions, and one that finds it set spins (`relax`). An unlock takes no
//! other lock: it sets `QUEUE` as it gives the lock up, unlinks the first waiter, clears
//! `QUEUE`, and unparks the waiter's thread, which `park` does with one semaphore on macOS
//! and a futex on Linux. Plan 083's lock slept on a `Mutex` and a `Condvar`: an unlock
//! took that `Mutex` to notify while the threads about to sleep held it, and on 8 threads
//! most of the run was spent in the kernel's wait for that `Mutex`.
//!
//! An unlock wakes one waiter and clears `CONTENDED`, so the unlocks after it take the fast
//! path while the woken thread wakes up; the woken thread sets `CONTENDED` again when it
//! takes the lock or links itself again, as other threads may still wait, so the unlock
//! after that wakes the next. The thread that holds the lock thus goes on at the speed of
//! one thread while the others sleep, and no unlock waits for the kernel but the one that
//! wakes a thread.
//!
//! Why a wakeup is not lost: a waiter links itself only while `LOCKED` is set, and no
//! unlock gives the lock up while `QUEUE` is set (it waits for `QUEUE` to clear), so the
//! word does not change while the waiter links itself, and the holder's unlock comes after
//! the link and sees the `CONTENDED` the waiter set. `CONTENDED` is cleared only by an
//! unlock that wakes a waiter (or finds the queue empty), and that waiter sets it again in
//! the change of the word that takes the lock or links it again: from then on the next
//! unlock wakes the next waiter. An unlock writes in the waiter's node that it was woken
//! (`Waiter::woken`) before it unparks the thread, and the waiter parks again while the
//! node says it was not, so a return of `park` for another reason only makes it look again.
//!
//! Why no thread waits for good: a waiter that was woken and finds the lock taken links
//! itself first, not last, as a goroutine woken from Go's mutex does. One that has waited
//! longer than `STARVE` since it was first woken sets `HEIR` as it links itself first: the
//! next unlock keeps `LOCKED`, hands the lock to it (`HANDED`), and clears `HEIR`, and no
//! other thread can take the lock between. One heir at a time: a waiter that starves while
//! another is the heir links itself second and becomes the heir after it. Handing the lock
//! over leaves it unused until the heir runs, so it is kept for a thread that waited long:
//! before that, a thread that arrives takes a free lock at once, which is faster.

use std::cell::{Cell, UnsafeCell};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::Thread;
use std::time::{Duration, Instant};

/// A thread holds the lock.
const LOCKED: u32 = 1;
/// A thread waits for the lock: the next unlock wakes one.
const CONTENDED: u32 = 2;
/// The first waiter starves: the next unlock hands the lock to it.
const HEIR: u32 = 4;
/// A thread reads or writes the queue of waiters.
const QUEUE: u32 = 8;

/// How many times a thread that finds the lock taken tries again before it yields, and
/// how many times it yields its core and tries again before it sleeps (see the module's
/// comment for why so few).
const SPINS: u32 = 4;
const YIELDS: u32 = 4;

/// How long a thread waits for the lock, from when it is first woken, before it becomes
/// the heir, as Go's mutex does.
const STARVE: Duration = Duration::from_millis(1);

/// What a waiter's node says (`Waiter::woken`): it sleeps, an unlock unlinked it and woke
/// it, or an unlock unlinked it and handed it the lock.
const ASLEEP: u32 = 0;
const WOKEN: u32 = 1;
const HANDED: u32 = 2;

/// A lock around a `T`, for data held a short time (see the module's comment).
pub struct Lock<T> {
    state: AtomicU32,
    /// The first waiter of the queue, or null. Only the thread that set `QUEUE` reads or
    /// writes it.
    head: UnsafeCell<*const Waiter>,
    value: UnsafeCell<T>,
}

// SAFETY: the lock gives one thread at a time access to the value, so `T: Send` is enough,
// as for `Mutex`; `head` and the waiters are read and written only under `QUEUE`.
unsafe impl<T: Send> Sync for Lock<T> {}
// SAFETY: as for `Mutex`; no waiter is linked while the lock can be moved.
unsafe impl<T: Send> Send for Lock<T> {}

// A panic while a thread holds the lock gives the lock up as the guard drops, and does not
// mark the value, as a `Mutex` would: a user keeps each change of the value whole between
// calls that can panic (`channel.rs` does), so the value is whole after a panic too.
impl<T> std::panic::UnwindSafe for Lock<T> {}
impl<T> std::panic::RefUnwindSafe for Lock<T> {}

/// A thread that waits for the lock: a node on its own stack, linked in the queue from
/// `Lock::head` while it sleeps.
struct Waiter {
    thread: Thread,
    /// The next waiter, or null; under `QUEUE`.
    next: Cell<*const Waiter>,
    /// In the first waiter: the last one; under `QUEUE`.
    last: Cell<*const Waiter>,
    /// `ASLEEP` while it is linked; `WOKEN` or `HANDED` once an unlock unlinked it.
    woken: AtomicU32,
}

/// The lock held: access to the value until it is dropped.
pub struct Guard<'a, T> {
    lock: &'a Lock<T>,
}

/// Waits a moment for a thread that set `QUEUE` to clear it: it does within a few
/// instructions unless it was descheduled, so after some rounds this thread yields.
fn relax(turns: &mut u32) {
    if *turns < 32 {
        std::hint::spin_loop();
    } else {
        std::thread::yield_now();
    }
    *turns += 1;
}

impl<T> Lock<T> {
    pub fn new(value: T) -> Lock<T> {
        Lock {
            state: AtomicU32::new(0),
            head: UnsafeCell::new(std::ptr::null()),
            value: UnsafeCell::new(value),
        }
    }

    /// Takes the lock, waiting while another thread holds it.
    #[inline]
    pub fn lock(&self) -> Guard<'_, T> {
        self.lock_with(|| {})
    }

    /// Run `on_busy` once after a failed first attempt, before waiting.
    #[inline]
    pub(crate) fn lock_with(&self, on_busy: impl FnOnce()) -> Guard<'_, T> {
        if self
            .state
            .compare_exchange(0, LOCKED, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            on_busy();
            self.lock_slow();
        }
        Guard { lock: self }
    }

    /// Takes the lock immediately when uncontended and unqueued, or returns `None`.
    #[inline]
    pub fn try_lock(&self) -> Option<Guard<'_, T>> {
        self.state
            .compare_exchange(0, LOCKED, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| Guard { lock: self })
    }

    pub fn into_inner(self) -> T {
        self.value.into_inner()
    }

    /// Changes the word from `s` to `to`, which sets `LOCKED`: true when it was `s`.
    fn take(&self, s: u32, to: u32) -> bool {
        self.state
            .compare_exchange_weak(s, to, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    #[cold]
    fn lock_slow(&self) {
        // Each round reads the word before it tries to change it, so a thread that waits
        // does not take the word's cache line from the holder for nothing.
        for i in 0..SPINS + YIELDS {
            let s = self.state.load(Ordering::Relaxed);
            if s & LOCKED == 0 && self.take(s, s | LOCKED) {
                return;
            }
            match i < SPINS {
                true => std::hint::spin_loop(),
                false => std::thread::yield_now(),
            }
        }
        let me = Waiter {
            thread: std::thread::current(),
            next: Cell::new(std::ptr::null()),
            last: Cell::new(std::ptr::null()),
            woken: AtomicU32::new(ASLEEP),
        };
        // When this thread was first woken: from then on it sets `CONTENDED` when it takes
        // the lock, and links itself first.
        let mut since: Option<Instant> = None;
        let mut turns = 0;
        loop {
            let s = self.state.load(Ordering::Relaxed);
            if s & LOCKED == 0 {
                let to = match since {
                    Some(_) => s | LOCKED | CONTENDED,
                    None => s | LOCKED,
                };
                if self.take(s, to) {
                    return;
                }
                continue;
            }
            if s & QUEUE != 0 {
                relax(&mut turns);
                continue;
            }
            if self
                .state
                .compare_exchange_weak(s, s | QUEUE, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
            {
                continue;
            }
            let starving = since.is_some_and(|t| t.elapsed() >= STARVE);
            me.woken.store(ASLEEP, Ordering::Relaxed);
            // SAFETY: this thread set `QUEUE`, and `me` stays on this frame until an unlock
            // unlinked it and said so in `woken`, read below.
            let heir = unsafe { self.link(&me, s, since.is_some(), starving) };
            // No other thread changes the word while this one links itself (see the
            // module's comment): it is `s | QUEUE`.
            let add = match heir {
                true => CONTENDED | HEIR,
                false => CONTENDED,
            };
            self.state.store(s | add, Ordering::Release);
            loop {
                match me.woken.load(Ordering::Acquire) {
                    ASLEEP => std::thread::park(),
                    HANDED => return,
                    _ => break,
                }
            }
            since.get_or_insert_with(Instant::now);
        }
    }

    /// Links `me` in the queue: last, or first when it was woken before (`again`), or
    /// second when it was woken before and the first waiter is the heir. `s` is the word
    /// as this thread set `QUEUE` in it. True when `me` is the heir: it starves and is
    /// first.
    ///
    /// # Safety
    ///
    /// This thread set `QUEUE`, and `me` is in no list and stays alive until an unlock
    /// unlinks it.
    unsafe fn link(&self, me: &Waiter, s: u32, again: bool, starving: bool) -> bool {
        let me_ptr: *const Waiter = me;
        // SAFETY: as the caller guarantees: this thread alone reads and writes `head` and
        // the waiters linked from it.
        unsafe {
            let head = *self.head.get();
            me.next.set(std::ptr::null());
            if head.is_null() {
                me.last.set(me_ptr);
                *self.head.get() = me_ptr;
                return starving;
            }
            let first = &*head;
            if !again {
                (*first.last.get()).next.set(me_ptr);
                first.last.set(me_ptr);
                return false;
            }
            if s & HEIR == 0 {
                me.next.set(head);
                me.last.set(first.last.get());
                *self.head.get() = me_ptr;
                return starving;
            }
            me.next.set(first.next.get());
            if first.next.get().is_null() {
                first.last.set(me_ptr);
            }
            first.next.set(me_ptr);
            false
        }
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

    /// Gives the lock up and wakes the first waiter, or hands the lock to it when it is the
    /// heir.
    #[cold]
    fn unlock_slow(&self) {
        let mut turns = 0;
        let mut s = self.state.load(Ordering::Relaxed);
        loop {
            if s & QUEUE != 0 {
                relax(&mut turns);
                s = self.state.load(Ordering::Relaxed);
                continue;
            }
            let to = match (s & CONTENDED, s & HEIR) {
                (0, _) => s & !LOCKED,
                // The lock is given up as the queue is taken, so that another thread can
                // take it while this one wakes a waiter.
                (_, 0) => (s & !(LOCKED | CONTENDED)) | QUEUE,
                // The lock stays held for the heir.
                _ => s | QUEUE,
            };
            match self
                .state
                .compare_exchange_weak(s, to, Ordering::AcqRel, Ordering::Relaxed)
            {
                Ok(_) => break,
                Err(now) => s = now,
            }
        }
        if s & CONTENDED == 0 {
            return;
        }
        let handed = s & HEIR != 0;
        // SAFETY: this thread set `QUEUE`, so it alone reads and writes `head` and the
        // waiters.
        let first = unsafe { *self.head.get() };
        if first.is_null() {
            // A woken thread set `CONTENDED` again, and no thread waits; `HEIR` is set
            // only with a waiter.
            self.state.fetch_and(!QUEUE, Ordering::Release);
            return;
        }
        // SAFETY: as above; a waiter stays alive until its `woken` is written, below.
        let (thread, empty) = unsafe {
            let next = (*first).next.get();
            if !next.is_null() {
                (*next).last.set((*first).last.get());
            }
            *self.head.get() = next;
            ((*first).thread.clone(), next.is_null())
        };
        let woken = match handed {
            true => {
                // This thread still holds the lock, so no other thread changes the word,
                // which is `s | QUEUE`. The heir holds the lock from here, and the next
                // unlock wakes the next waiter.
                let to = match empty {
                    true => s & !(HEIR | CONTENDED),
                    false => s & !HEIR,
                };
                self.state.store(to, Ordering::Release);
                HANDED
            }
            false => {
                // Another thread may have taken the lock meanwhile.
                self.state.fetch_and(!QUEUE, Ordering::Release);
                WOKEN
            }
        };
        // SAFETY: the waiter waits until this store, and only reads its node after it.
        unsafe { (*first).woken.store(woken, Ordering::Release) };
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
    fn the_backoff_runs_once_on_a_miss_before_the_lock_joins_the_queue() {
        let l = Lock::new(0);
        let mut owner = l.lock_with(|| panic!("a free lock needs no backoff"));
        *owner = 42;
        let next = l.lock_with(|| {
            assert_eq!(l.state.load(Ordering::Relaxed), LOCKED);
            drop(owner);
        });
        assert_eq!(*next, 42);
        drop(next);
        assert_eq!(l.state.load(Ordering::Relaxed), 0);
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
        assert_eq!(l.state.load(Ordering::Relaxed) & !CONTENDED, 0);
    }

    #[test]
    fn a_thread_that_sleeps_for_the_lock_is_woken_by_the_unlock() {
        let l = Lock::new(0);
        let g = l.lock();
        std::thread::scope(|s| {
            let waiter = s.spawn(|| *l.lock() + 1);
            // The waiter spins, then sets `CONTENDED` before it sleeps.
            while l.state.load(Ordering::Relaxed) & CONTENDED == 0 {
                std::thread::yield_now();
            }
            drop(g);
            assert_eq!(waiter.join().unwrap(), 1);
        });
    }

    #[test]
    fn a_thread_that_starves_gets_the_lock_handed_before_a_thread_that_takes_it_again() {
        let l = Lock::new(Vec::new());
        let mut g = l.lock();
        std::thread::scope(|s| {
            let waiter = s.spawn(|| l.lock().push("waiter"));
            // This thread keeps taking the lock again at once after it gives it up, as a
            // thread in a loop would, until the waiter, woken each time and finding the
            // lock taken, waited `STARVE` and became the heir.
            loop {
                while l.state.load(Ordering::Relaxed) & CONTENDED == 0 {
                    std::thread::yield_now();
                }
                if l.state.load(Ordering::Relaxed) & HEIR != 0 {
                    break;
                }
                std::thread::sleep(STARVE);
                drop(g);
                g = l.lock();
                if !g.is_empty() {
                    // The waiter took the lock first this time.
                    assert_eq!(*g, ["waiter"]);
                    drop(g);
                    waiter.join().unwrap();
                    return;
                }
            }
            g.push("holder");
            // This unlock hands the lock to the heir: a lock taken at once after it waits
            // until the heir gave it up.
            drop(g);
            l.lock().push("after");
            assert_eq!(*l.lock(), ["holder", "waiter", "after"]);
            waiter.join().unwrap();
        });
    }

    /// A count under the lock, as the tests above keep it: a read and a write apart, so
    /// that two holders at once would lose a count.
    fn count(l: &Lock<u64>) {
        let mut g = l.lock();
        let n = *g;
        std::hint::spin_loop();
        *g = n + 1;
    }

    #[test]
    fn twenty_eight_threads_that_count_under_the_lock_for_two_seconds_lose_no_count() {
        let (threads, run) = match cfg!(miri) {
            true => (4, Duration::ZERO),
            false => (28, Duration::from_secs(2)),
        };
        let l = Lock::new(0u64);
        let start = Instant::now();
        let counted: u64 = std::thread::scope(|s| {
            let counters: Vec<_> = (0..threads)
                .map(|_| {
                    s.spawn(|| {
                        let mut mine = 0;
                        while mine < 20 || start.elapsed() < run {
                            count(&l);
                            mine += 1;
                        }
                        mine
                    })
                })
                .collect();
            counters.into_iter().map(|t| t.join().unwrap()).sum()
        });
        assert_eq!(*l.lock(), counted);
        assert_eq!(l.state.load(Ordering::Relaxed) & !CONTENDED, 0);
    }

    #[test]
    fn more_threads_than_cores_that_take_the_lock_all_end() {
        // 56 threads on a machine with fewer cores: a thread that waits sleeps, so the
        // holder's thread gets a core and the test ends.
        let (threads, each) = match cfg!(miri) {
            true => (6, 20),
            false => (56, 5_000),
        };
        let l = Lock::new(0u64);
        std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| {
                    for _ in 0..each {
                        count(&l);
                    }
                });
            }
        });
        assert_eq!(*l.lock(), threads * each);
    }

    #[test]
    fn a_waiter_gets_the_lock_within_a_bound_while_eight_threads_take_it_in_a_loop() {
        let (threads, takes) = match cfg!(miri) {
            true => (2, 3),
            false => (8, 20),
        };
        let l = Lock::new(0u64);
        let done = std::sync::atomic::AtomicBool::new(false);
        let longest = std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        count(&l);
                    }
                });
            }
            let waiter = s.spawn(|| {
                (0..takes)
                    .map(|_| {
                        let t = Instant::now();
                        count(&l);
                        let waited = t.elapsed();
                        std::thread::sleep(Duration::from_millis(1));
                        waited
                    })
                    .max()
            });
            let longest = waiter.join().unwrap();
            done.store(true, Ordering::Relaxed);
            longest
        });
        // The heir gets the lock about `STARVE` after it was first woken; the bound leaves
        // room for a busy machine.
        if !cfg!(miri) {
            let longest = longest.unwrap();
            assert!(longest < Duration::from_millis(500), "waited {longest:?}");
        }
    }
}

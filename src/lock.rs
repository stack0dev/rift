//! A lock for data held a short time (plan 083): a channel's state, which an operation
//! holds for a few dozen instructions. Taking a free lock is one compare and swap, and
//! so is giving up a lock no thread sleeps for. A thread that finds it taken tries again
//! a few times (`SPINS`), then sleeps until an unlock wakes it: no thread spins without
//! bound, as the machine may have fewer cores free than threads.
//!
//! The spin is short on purpose. Plan 083 measured the channels benchmark with 8
//! producers and 8 consumers on one channel: with 16 or more rounds, the threads that
//! wait keep getting the lock in turn, the channel's memory moves between cores at each
//! operation, and 2 threads took 1.3 to 1.9 seconds; with 4 rounds a thread that finds
//! the lock taken soon sleeps, the thread that holds it goes on alone at the speed of one
//! thread, and 2 threads took 0.49 seconds.
//!
//! The state is one word: `LOCKED` while a thread holds the lock, `CONTENDED` while a
//! thread may sleep for it, `HEIR` while a thread that waited long (`STARVE`) waits for
//! the lock to be handed to it, and `HANDED` once an unlock did. Threads sleep on a
//! condition variable (`woken`, with the mutex `sleep`), as the threads of a `Mutex` do in
//! the kernel; the mutex only orders a sleeper's last look at the word against the
//! unlock's notification.
//!
//! Why a wakeup is not lost: a thread sleeps only after it set `CONTENDED` in the word,
//! and only while the word, read under `sleep` after it counted itself in `sleepers`, is
//! the value it saw with `CONTENDED` set. An unlock that finds `CONTENDED` changes the word
//! first (it clears `LOCKED` and `CONTENDED`, or sets `HANDED`), then reads `sleepers`,
//! with a fence between, as the sleeper has between its count and its read: of the two,
//! one sees the other. When the unlock reads 0, the sleeper reads the changed word and
//! does not sleep; else the unlock takes `sleep` and notifies, and either the sleeper read
//! the word after the change, or it was waiting, with `sleep` let go, when the unlock took
//! it, and is woken. A thread that takes the lock after it slept
//! sets `CONTENDED` again, as other threads may still sleep, so its unlock wakes the next.
//! A spurious wakeup only makes a thread look at the word again.
//!
//! Why no thread waits for good: a woken thread that finds the lock taken again and has
//! waited longer than `STARVE` since it was first woken becomes the heir: it sets `HEIR`
//! while the lock is held, and from then on no other thread takes the lock (a free lock
//! is one without `LOCKED` and `HEIR`). The next unlock keeps `LOCKED`, sets `HANDED`, and
//! wakes every sleeper; the heir takes the lock, and the others sleep again. One heir at a
//! time: a thread that starves while another is the heir becomes the heir after it.
//! Handing the lock over leaves it unused until the heir runs, so it is kept for a thread
//! that waited long: before that, a thread that arrives takes a free lock at once, which
//! is faster.

use std::cell::UnsafeCell;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU32, Ordering, fence};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// A thread holds the lock.
const LOCKED: u32 = 1;
/// A thread may sleep for the lock: an unlock wakes one.
const CONTENDED: u32 = 2;
/// A thread that starves waits for the next unlock to hand it the lock.
const HEIR: u32 = 4;
/// An unlock handed the lock to the heir, which holds it from then on.
const HANDED: u32 = 8;

/// How many times a thread that finds the lock taken tries again before it sleeps (see
/// the module's comment for why so few).
const SPINS: u32 = 4;

/// How long a thread waits for the lock, from when it is first woken, before it becomes
/// the heir, as Go's mutex does.
const STARVE: Duration = Duration::from_millis(1);

/// A lock around a `T`, for data held a short time (see the module's comment).
pub struct Lock<T> {
    state: AtomicU32,
    /// How many threads wait in `woken`, counted under `sleep`.
    sleepers: AtomicU32,
    sleep: Mutex<()>,
    woken: Condvar,
    value: UnsafeCell<T>,
}

// SAFETY: the lock gives one thread at a time access to the value, so `T: Send` is enough,
// as for `Mutex`.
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
            sleepers: AtomicU32::new(0),
            sleep: Mutex::new(()),
            woken: Condvar::new(),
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

    /// Changes the word from `s` to `to`: true when it was `s`.
    fn change(&self, s: u32, to: u32) -> bool {
        self.state
            .compare_exchange(s, to, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    #[cold]
    fn lock_slow(&self) {
        // Each round reads the word before it tries to change it, so a thread that waits
        // does not take the word's cache line from the holder for nothing.
        for _ in 0..SPINS {
            if self.state.load(Ordering::Relaxed) == 0 && self.change(0, LOCKED) {
                return;
            }
            std::hint::spin_loop();
        }
        let mut heir = false;
        let mut since: Option<Instant> = None;
        loop {
            let s = self.state.load(Ordering::Relaxed);
            if heir && s & HANDED != 0 {
                // The unlock kept `LOCKED` for this thread.
                if self.change(s, (s & !(HEIR | HANDED)) | CONTENDED) {
                    return;
                }
                continue;
            }
            if s & (LOCKED | HEIR) == 0 {
                // Other threads may sleep: this thread's unlock wakes one.
                if self.change(s, s | LOCKED | CONTENDED) {
                    return;
                }
                continue;
            }
            if !heir
                && s & (LOCKED | HEIR) == LOCKED
                && since.is_some_and(|t| t.elapsed() >= STARVE)
            {
                heir = self.change(s, s | HEIR | CONTENDED);
                continue;
            }
            if s & CONTENDED == 0 && !self.change(s, s | CONTENDED) {
                continue;
            }
            let seen = s | CONTENDED;
            let mut g = self.sleep();
            // Counted before the word is read, with a fence on both sides: of this thread
            // and an unlock that changes the word, one sees the other (`unlock_slow`).
            self.sleepers.fetch_add(1, Ordering::SeqCst);
            fence(Ordering::SeqCst);
            while self.state.load(Ordering::Relaxed) == seen {
                g = self.woken.wait(g).unwrap_or_else(PoisonError::into_inner);
            }
            self.sleepers.fetch_sub(1, Ordering::Relaxed);
            drop(g);
            since.get_or_insert_with(Instant::now);
        }
    }

    fn sleep(&self) -> MutexGuard<'_, ()> {
        // It guards nothing: a panic leaves nothing half done.
        self.sleep.lock().unwrap_or_else(PoisonError::into_inner)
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

    /// Gives the lock up and wakes a sleeping thread, or hands the lock to the heir and
    /// wakes every sleeping thread, so that the heir is among them.
    #[cold]
    fn unlock_slow(&self) {
        let mut s = self.state.load(Ordering::Relaxed);
        loop {
            let to = match s & HEIR {
                0 => s & !(LOCKED | CONTENDED),
                _ => s | HANDED,
            };
            match self
                .state
                .compare_exchange_weak(s, to, Ordering::Release, Ordering::Relaxed)
            {
                Ok(_) => break,
                Err(now) => s = now,
            }
        }
        // A thread that sleeps counted itself before it looked at the word: one that did
        // not count itself yet sees the word changed and does not sleep.
        fence(Ordering::SeqCst);
        if self.sleepers.load(Ordering::SeqCst) == 0 {
            return;
        }
        drop(self.sleep());
        match s & HEIR {
            0 => self.woken.notify_one(),
            _ => self.woken.notify_all(),
        }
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
}

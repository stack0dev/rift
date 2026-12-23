//! An allocator that counts, per thread, the allocations not freed yet, the allocations
//! made, the bytes allocated, and the allocations of `BIG` bytes or more, and in the
//! whole process the allocations not freed yet, their bytes, and the bytes allocated. A test binary that uses it
//! declares it with `#[path = "common/counting.rs"] mod counting;`; it cannot be part of
//! `common`, because a binary has one global allocator and some binaries declare their
//! own.
//!
//! Tests that a list, a map, or a record changes in place read `allocated`: a copy on
//! each pass allocates the whole value again, so the bytes grow with the square of the
//! passes, or by the size of the value on every pass, on every machine.

#![allow(dead_code)]

use rift::pool::Pool;
use std::alloc::{GlobalAlloc, Layout};
use std::cell::Cell;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

thread_local! {
    /// Allocations made on this thread and not freed yet. Memory freed on another thread
    /// counts there.
    static LIVE: Cell<i64> = const { Cell::new(0) };
    /// Bytes allocated on this thread: the size of each allocation, and the new size of
    /// each reallocation.
    static BYTES: Cell<u64> = const { Cell::new(0) };
    /// Allocations and reallocations of at least `BIG` bytes made on this thread.
    static BIGS: Cell<u64> = const { Cell::new(0) };
    /// Allocations made on this thread, not counting reallocations.
    static MADE: Cell<u64> = const { Cell::new(0) };
}

/// Allocations made in the process and not freed yet, on any thread: tests of runs that
/// use more than one thread read these.
static ALL_LIVE: AtomicI64 = AtomicI64::new(0);
/// Bytes allocated in the process, as `BYTES` counts them.
static ALL_BYTES: AtomicU64 = AtomicU64::new(0);
/// The bytes of the allocations made in the process and not freed yet, at the sizes
/// asked for.
static ALL_LIVE_BYTES: AtomicI64 = AtomicI64::new(0);

/// The size from which an allocation counts in `bigs`.
pub const BIG: usize = 1 << 20;

fn count(change: i64) {
    ALL_LIVE.fetch_add(change, Ordering::Relaxed);
    // During the thread's teardown the counters are gone; nothing is measured then.
    let _ = LIVE.try_with(|live| live.set(live.get() + change));
    if change > 0 {
        let _ = MADE.try_with(|made| made.set(made.get() + 1));
    }
}

/// An allocation of `size` bytes takes the place of one of `old` bytes: 0 for a new one.
fn count_size(size: usize, old: usize) {
    ALL_LIVE_BYTES.fetch_add(size as i64 - old as i64, Ordering::Relaxed);
    ALL_BYTES.fetch_add(size as u64, Ordering::Relaxed);
    let _ = BYTES.try_with(|bytes| bytes.set(bytes.get() + size as u64));
    if size >= BIG {
        let _ = BIGS.try_with(|big| big.set(big.get() + 1));
    }
}

/// The allocator of the `rift` program, with the counts of this module.
pub struct Counting;

// SAFETY: every method passes its arguments to `Pool` unchanged and returns its result,
// so `Pool`'s guarantees hold; the counts are thread-local `Cell`s and atomics that
// need no allocation.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller keeps `GlobalAlloc::alloc`'s contract, which is `Pool`'s.
        let p = unsafe { Pool.alloc(layout) };
        if !p.is_null() {
            count(1);
            count_size(layout.size(), 0);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as in `alloc`.
        let p = unsafe { Pool.alloc_zeroed(layout) };
        if !p.is_null() {
            count(1);
            count_size(layout.size(), 0);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller passes memory this allocator gave, which `Pool` gave.
        unsafe { Pool.dealloc(ptr, layout) };
        count(-1);
        ALL_LIVE_BYTES.fetch_sub(layout.size() as i64, Ordering::Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: as in `dealloc`; a reallocation keeps the count of live allocations.
        let p = unsafe { Pool.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            count_size(new_size, layout.size());
        }
        p
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Allocations made on this thread and not freed yet.
pub fn live() -> i64 {
    LIVE.with(Cell::get)
}

/// Bytes allocated on this thread so far.
pub fn allocated() -> u64 {
    BYTES.with(Cell::get)
}

/// Allocations of at least `BIG` bytes made on this thread so far.
pub fn bigs() -> u64 {
    BIGS.with(Cell::get)
}

/// Allocations made on this thread so far, not counting reallocations.
pub fn made() -> u64 {
    MADE.with(Cell::get)
}

/// Runs `f` and returns its result and the allocations it made on this thread, not
/// counting reallocations.
pub fn made_by<R>(f: impl FnOnce() -> R) -> (R, u64) {
    let before = made();
    let r = f();
    (r, made() - before)
}

/// Runs `f` and returns its result and the bytes it allocated on this thread.
pub fn allocated_by<R>(f: impl FnOnce() -> R) -> (R, u64) {
    let before = allocated();
    let r = f();
    (r, allocated() - before)
}

/// Allocations made in the process and not freed yet, on every thread.
pub fn all_live() -> i64 {
    ALL_LIVE.load(Ordering::Relaxed)
}

/// Bytes allocated in the process so far, on every thread.
pub fn all_allocated() -> u64 {
    ALL_BYTES.load(Ordering::Relaxed)
}

/// The bytes of the allocations made in the process and not freed yet, on every thread.
pub fn all_live_bytes() -> i64 {
    ALL_LIVE_BYTES.load(Ordering::Relaxed)
}

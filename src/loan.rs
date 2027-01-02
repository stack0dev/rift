//! Reference counts of values that several threads use at once.
//!
//! Two threads that change one count take turns at its cache line: with 8 tasks, a copy of
//! a shared record took 60 times as long as a copy of a record of the task's own. So a
//! thread that finds another thread changing a count borrows `BATCH` references with one
//! addition and keeps them in a table of its own (a loan). While it has the loan, its
//! clones and drops of that value change only the table.
//!
//! # The rule
//!
//! The count of an allocation is the number of its handles plus the references that loans
//! hold, and a loan holds at least one. What follows from it:
//!
//! - The count reaches 0 only when no handle and no loan names the allocation. So an
//!   allocation a loan names is alive, and its address is not used for another.
//! - A count of 1 is the caller's own handle, as before: the tests for a value that may
//!   change in place need nothing new. A value with a loan is copied before a change.
//! - Code that adds and subtracts one with a plain atomic operation is right beside loans,
//!   and only slower where threads collide. Machine code without the test for loans, and
//!   every count while no run has a second thread, do that.
//! - The cycle collector (`crate::cycle`) frees a value only when its count is the number
//!   of references it found, so it leaves a value with a loan for a later pass.
//!
//! # When a loan ends
//!
//! A value can be freed late, never early: when its last handle is gone, the last loan of
//! it frees it. A thread gives back all its loans (`settle`) at each chunk of steps
//! (`Here::take_steps`), when it finds no work (`Run::next_work`), before it waits without
//! leaving its thread (`Run::release`), before a slow effect or a C function, and when its
//! part of a run ends (`finish`). The threads of no run do after each call (`blocking`) and
//! each pass (`poller`). A thread that ends gives back what is left (the drop of `Table`).
//!
//! No function here that reads a thread's variable is inlined: its caller may go on on
//! another thread after a switch of stacks (`tasks::StackRun`).

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// How many references a loan starts with, and more than a value has handles: 2^40 would
/// need 16 TB of slots. So a count of `BATCH` or more says that a thread has a loan. A
/// count above `isize::MAX` stops the process, which leaves room for 2^23 loans of one
/// value, one for each thread.
pub const BATCH: usize = 1 << BATCH_SHIFT;

/// `BATCH` as a shift: machine code tests a count for a loan with it.
pub const BATCH_SHIFT: u32 = 40;

/// The places of a thread's table. With 64, tasks that filter a list of 64 shared records
/// took 5 times as long as with 1,024.
const SLOTS: usize = 1024;

/// Gives back `n` references of the allocation at an address, and frees it when they were
/// the last.
///
/// # Safety
///
/// The address is the `at` that `add` or `sub` got with this function. The caller holds the
/// `n` references and gives them up.
pub type GiveBack = unsafe fn(*const AtomicUsize, usize);

struct Loan {
    /// The count, at the start of the allocation, valid for all of it.
    count: *const AtomicUsize,
    /// At least 1.
    left: usize,
    back: GiveBack,
}

/// The loans of a thread.
#[derive(Default)]
struct Table {
    /// By `place` of the address; empty until the thread's first loan.
    slots: Vec<Option<Loan>>,
    /// The places in use.
    used: Vec<u16>,
    /// Loans that hold every reference of their allocation and lost their place:
    /// `settle` frees them. `borrowed` frees nothing, because it runs at any depth of a
    /// drop.
    due: Vec<Loan>,
}

impl Table {
    fn pop(&mut self) -> Option<Loan> {
        if let Some(loan) = self.due.pop() {
            return Some(loan);
        }
        let place = self.used.pop()?;
        self.slots[place as usize].take()
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        while let Some(loan) = self.pop() {
            // SAFETY: the loan held these references, and no table names it now.
            unsafe { (loan.back)(loan.count, loan.left) };
        }
    }
}

thread_local! {
    static LOANS: RefCell<Table> = const {
        RefCell::new(Table { slots: Vec::new(), used: Vec::new(), due: Vec::new() })
    };
    /// Whether `LOANS` has a loan.
    static ANY: Cell<bool> = const { Cell::new(false) };
}

/// How many runs of the process have more than one thread now. While it is 0 no thread
/// takes a loan. A thread that reads an old number counts the slower or the faster way, and
/// both are right.
static THREADED: AtomicUsize = AtomicUsize::new(0);

/// Held by a run: from `start` to its drop, the run has more than one thread.
#[derive(Default)]
pub struct Threaded(AtomicBool);

impl Threaded {
    pub fn start(&self) {
        if !self.0.swap(true, Ordering::Relaxed) {
            THREADED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Drop for Threaded {
    fn drop(&mut self) {
        if *self.0.get_mut() {
            THREADED.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// Whether a thread that finds a contended count may take a loan.
#[inline(always)]
pub fn threaded() -> bool {
    THREADED.load(Ordering::Relaxed) != 0
}

// The functions take the count as a pointer, not a reference: a loan keeps it and `back`
// gets the whole allocation from it, which a reference to the count alone may not reach.

/// Adds a reference to an allocation of which the caller holds one.
///
/// # Safety
///
/// `at` is the pointer to a live allocation whose first word is its count, valid for all of
/// the allocation. The caller holds a reference, and `back` is the function that gives back
/// references of this allocation.
#[inline(always)]
pub unsafe fn add(at: *const AtomicUsize, back: GiveBack) {
    if threaded() {
        // SAFETY: the caller's contract.
        return unsafe { add_threaded(at, back) };
    }
    // SAFETY: the caller's contract.
    add_one(unsafe { &*at });
}

/// `add` while a run has more than one thread. Out of line, so that a clone stays small
/// where it is inlined.
///
/// # Safety
///
/// As for `add`.
#[inline(never)]
unsafe fn add_threaded(at: *const AtomicUsize, back: GiveBack) {
    // SAFETY: the caller's contract.
    let count = unsafe { &*at };
    if count.load(Ordering::Relaxed) >= BATCH {
        // SAFETY: the caller's contract.
        unsafe { add_borrowed(at, back) };
        return;
    }
    add_one(count);
}

#[inline(always)]
fn add_one(count: &AtomicUsize) {
    // Relaxed is enough to add a reference, as in `Arc::clone`.
    if count.fetch_add(1, Ordering::Relaxed) > isize::MAX as usize {
        // Wrapping the count would free memory still in use.
        std::process::abort();
    }
}

/// After `sub`, `sub_plain` or `back` said that a reference was the last: every use that
/// another handle made of the allocation happens before what the caller does next, which is
/// to free it. The load reads the count that the last of the `Release` subtractions left, or
/// one made from it, so it pairs with each of them. An `Acquire` fence would do too, and on
/// arm64 it waits for every load before it, not for this one.
#[inline(always)]
pub fn acquire(count: &AtomicUsize) {
    count.load(Ordering::Acquire);
}

/// Gives up a reference that the caller holds. Whether it was the last: then the caller
/// calls `acquire` and frees the allocation. The count may still be 1 then.
///
/// # Safety
///
/// As for `add`.
#[inline(always)]
pub unsafe fn sub(at: *const AtomicUsize, back: GiveBack) -> bool {
    // SAFETY: the caller's contract.
    if unsafe { &*at }.load(Ordering::Relaxed) == 1 {
        // As in `sub_threaded`, and most values have one holder.
        return true;
    }
    if threaded() {
        // SAFETY: the caller's contract.
        return unsafe { sub_threaded(at, back) };
    }
    // SAFETY: the caller's contract.
    unsafe { sub_plain(at) }
}

/// `sub` when `threaded` said that no run has a second thread.
///
/// # Safety
///
/// As for `add`.
#[inline(always)]
pub unsafe fn sub_plain(at: *const AtomicUsize) -> bool {
    // SAFETY: the caller's contract.
    let count = unsafe { &*at };
    // As in `sub_threaded`. A load costs less than the subtraction.
    count.load(Ordering::Relaxed) == 1 || count.fetch_sub(1, Ordering::Release) == 1
}

/// `sub` while a run has more than one thread. Out of line, so that a drop stays small
/// where it is inlined.
///
/// # Safety
///
/// As for `add`.
#[inline(never)]
unsafe fn sub_threaded(at: *const AtomicUsize, back: GiveBack) -> bool {
    // SAFETY: the caller's contract.
    let count = unsafe { &*at };
    let n = count.load(Ordering::Relaxed);
    // The caller's reference is the only one, so no other thread can add one. The `acquire`
    // after this pairs with the `Release` of the handle or the loan that left it alone.
    if n == 1 {
        return true;
    }
    if n < BATCH
        && count
            .compare_exchange(n, n - 1, Ordering::Release, Ordering::Relaxed)
            .is_ok()
    {
        return false;
    }
    // SAFETY: the caller's contract; its reference is not given up yet.
    unsafe { sub_borrowed(at, back) }
}

/// `add` to a value that some thread has a loan of.
///
/// # Safety
///
/// As for `add`.
#[cold]
#[inline(never)]
pub(crate) unsafe fn add_borrowed(at: *const AtomicUsize, back: GiveBack) {
    // SAFETY: the caller's contract.
    let count = unsafe { &*at };
    let change = |loan: &mut Loan| {
        if loan.left == 1 {
            // The loan keeps one, so that it names a live allocation.
            borrow(count);
            loan.left += BATCH;
        }
        loan.left -= 1;
    };
    // SAFETY: the caller's contract.
    if !unsafe { with_loan(at, back, change) } {
        add_one(count);
    }
}

/// `sub` of a value that some thread has a loan of, or that another thread changed just
/// now. Whether it was the last reference.
///
/// # Safety
///
/// As for `add`.
#[cold]
#[inline(never)]
unsafe fn sub_borrowed(at: *const AtomicUsize, back: GiveBack) -> bool {
    // SAFETY: the caller's contract.
    let done = unsafe { with_loan(at, back, |loan| loan.left += 1) };
    // SAFETY: when the loan did not take the reference, the caller still holds it.
    !done && unsafe { &*at }.fetch_sub(1, Ordering::Release) == 1
}

fn borrow(count: &AtomicUsize) {
    if count.fetch_add(BATCH, Ordering::Relaxed) > isize::MAX as usize {
        std::process::abort();
    }
}

fn place(count: *const AtomicUsize) -> usize {
    // Allocations are 16 bytes apart or more. The top bits of the product depend on every
    // bit of the address.
    let mixed = (count.addr() as u64 >> 4).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    (mixed >> (u64::BITS - SLOTS.ilog2())) as usize
}

/// Changes this thread's loan of the allocation at `count`, taking one when it has none.
/// False with nothing done when the thread is ending and its table is gone.
///
/// # Safety
///
/// As for `add`.
#[inline(always)]
unsafe fn with_loan(
    count: *const AtomicUsize,
    back: GiveBack,
    change: impl FnOnce(&mut Loan),
) -> bool {
    LOANS
        .try_with(|loans| {
            let Table { slots, used, due } = &mut *loans.borrow_mut();
            if slots.is_empty() {
                slots.resize_with(SLOTS, || None);
                used.reserve(SLOTS);
            }
            let at = place(count);
            let slot = &mut slots[at];
            if !slot.as_ref().is_some_and(|l| std::ptr::eq(l.count, count)) {
                // SAFETY: the caller holds a reference, so the allocation is alive.
                borrow(unsafe { &*count });
                let new = Loan {
                    count,
                    left: BATCH,
                    back,
                };
                match slot.replace(new) {
                    None => {
                        used.push(at as u16);
                        ANY.set(true);
                    }
                    Some(old) => due.extend(lose(old)),
                }
            }
            change(slot.as_mut().expect("the loan was found or taken"));
        })
        .is_ok()
}

/// Gives back a loan that is not the last of its allocation, or returns it.
fn lose(loan: Loan) -> Option<Loan> {
    // SAFETY: the loan holds a reference, so the allocation is alive.
    let count = unsafe { &*loan.count };
    let mut n = count.load(Ordering::Relaxed);
    // While other references are left. No other thread can add one when none is.
    while n != loan.left {
        let less = n - loan.left;
        match count.compare_exchange_weak(n, less, Ordering::Release, Ordering::Relaxed) {
            Ok(_) => return None,
            Err(now) => n = now,
        }
    }
    Some(loan)
}

/// Gives back this thread's loans, and frees the values that have no reference left.
#[inline(never)]
pub fn settle() {
    if ANY.get() {
        settle_all();
    }
}

#[cold]
fn settle_all() {
    // A value that is freed drops the values in it, which can take a loan again.
    while let Some(loan) = LOANS.with_borrow_mut(Table::pop) {
        // SAFETY: the loan held these references, and no table names it now.
        unsafe { (loan.back)(loan.count, loan.left) };
    }
    ANY.set(false);
}

/// `settle` at the end of this thread's part of a run, which frees the table too.
#[inline(never)]
pub fn finish() {
    settle();
    LOANS.with_borrow_mut(|t| *t = Table::default());
}

/// Subtracts `n` references that the caller holds. Whether they were the last: then the
/// caller calls `acquire` and frees the allocation.
pub fn back(count: &AtomicUsize, n: usize) -> bool {
    count.fetch_sub(n, Ordering::Release) == n
}

/// How many loans this thread has, for the tests.
#[cfg(test)]
pub(crate) fn held() -> usize {
    LOANS.with_borrow(|t| t.used.len() + t.due.len())
}

#[cfg(test)]
mod tests;

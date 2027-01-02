//! Run-time values.
//!
//! Memory is reference counted (copy-on-write: a list, bytes, map, or record changes in
//! place only when nothing else refers to it). Plain data values are acyclic; cycles can
//! only arise through handles (`Channel`, `Task`) and are reclaimed automatically by the
//! handle-scoped cycle collector (`crate::cycle::Cycles`) both mid-run and at run end.
//! Sockets in a cycle are also closed when a run ends (`Run::close_sockets`).

use std::cell::UnsafeCell;
use std::mem::{ManuallyDrop, MaybeUninit};
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

use crate::handle::{Handle, Held};
use crate::items::View as Elements;
pub use crate::items::{Bytes, Items};
pub use crate::map::MapData;
use crate::thin::{Fill, Grow, Last, One, Thin};

#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) mod spares;

/// The values inside a record or variant.
///
/// Dropping a deeply nested value with the default destructor recurses once per level
/// and can overflow the Rust stack (a list of 300,000 links, for example). `Fields`
/// frees nested values to `DROP_DEPTH` levels by recursion and the rest from a work list
/// (`Below`), so dropping uses bounded stack.
///
/// The handle is in a `ManuallyDrop` because `Fields`' own `drop` gives it up (with
/// `Thin::release_each`), so that one atomic subtraction decides whether this drop frees
/// the values. `ManuallyDrop` does not change the layout.
#[derive(Clone)]
pub struct Fields(ManuallyDrop<Thin<Value>>);

impl std::fmt::Debug for Fields {
    /// `Fields([..])`, as when the handle was not in a `ManuallyDrop`: tests and traces
    /// compare this text.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Fields").field(&&**self).finish()
    }
}

impl Deref for Fields {
    type Target = [Value];

    fn deref(&self) -> &[Value] {
        self.0.as_slice()
    }
}

impl<const N: usize> From<[Value; N]> for Fields {
    #[inline]
    fn from(values: [Value; N]) -> Fields {
        Fields(ManuallyDrop::new(Thin::from_array(false, values)))
    }
}

impl Fields {
    /// The values in one allocation, from an iterator that knows its length, such as a
    /// drain of the interpreter's stack.
    pub fn from_exact<I>(values: I) -> Fields
    where
        I: IntoIterator<Item = Value>,
        I::IntoIter: ExactSizeIterator,
    {
        Fields(ManuallyDrop::new(Thin::new(false, values)))
    }

    /// Gives up this reference. When it was the last, moves each value out into `each`
    /// and frees the allocation.
    #[inline]
    fn release_each(self, each: impl FnMut(Value)) {
        let mut this = ManuallyDrop::new(self);
        // SAFETY: `this` is never dropped, so `Fields::drop` does not run for it, and its
        // handle is taken once here and not used again.
        let thin = unsafe { ManuallyDrop::take(&mut this.0) };
        thin.release_each(each);
    }

    /// Whether both are the same allocation, so one was cloned from the other.
    pub fn same_allocation(&self, other: &Fields) -> bool {
        Thin::ptr_eq(&self.0, &other.0)
    }

    /// The values to change in place, when nothing else refers to them.
    pub fn get_mut(&mut self) -> Option<&mut [Value]> {
        self.0.get_mut()
    }

    /// The address of the allocation (`layout::THIN_*`).
    pub fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    /// The reference count. Another thread can change it right after the load.
    pub fn count(&self) -> usize {
        self.0.count()
    }

    /// The reference count loaded with `Acquire` ordering, for cycle collection.
    pub(crate) fn count_acquire(&self) -> usize {
        self.0.count_acquire()
    }
}

impl From<Vec<Value>> for Fields {
    fn from(values: Vec<Value>) -> Fields {
        Fields::from_exact(values)
    }
}

impl PartialEq for Fields {
    /// Compares the values even when both are the same allocation: a NaN field is not
    /// equal to itself.
    fn eq(&self, other: &Fields) -> bool {
        **self == **other
    }
}

/// A text value: its bytes, and whether every character is ASCII, so character
/// positions are byte positions. One allocation, behind a one-word pointer.
#[derive(Clone)]
pub struct Text(Thin<u8>);

/// Writes the parts of a new text, in order (`Text::build`). It takes only `&str`, so
/// the bytes it writes are UTF-8.
pub struct TextFill<'a, 'b>(&'a mut Fill<'b, u8>);

impl TextFill<'_, '_> {
    /// Writes `s` after the parts already written. Panics when it does not fit in the
    /// length the text was made with.
    #[inline]
    pub fn push(&mut self, s: &str) {
        self.0.push(s.as_bytes());
    }
}

impl Text {
    /// A copy of `s`, in one allocation.
    #[inline]
    pub fn new(s: &str, ascii: bool) -> Text {
        debug_assert_eq!(ascii, s.is_ascii());
        Text(Thin::from_slice(ascii, s.as_bytes()))
    }

    /// Validate the whole input once. A character can span two reads.
    pub(crate) fn from_utf8(bytes: Grow) -> Option<Text> {
        let ascii = bytes.as_slice().is_ascii();
        if !ascii {
            std::str::from_utf8(bytes.as_slice()).ok()?;
        }
        Some(Text(bytes.finish(ascii)))
    }

    /// The text of `len` bytes that `write` writes with `TextFill::push`, in one
    /// allocation. `ascii` is whether every part is ASCII. Panics unless `write` writes
    /// exactly `len` bytes.
    #[inline]
    pub fn build(len: usize, ascii: bool, write: impl FnOnce(&mut TextFill<'_, '_>)) -> Text {
        let text = Text(Thin::from_slices(ascii, len, |fill| {
            write(&mut TextFill(fill))
        }));
        debug_assert_eq!(ascii, text.as_str().is_ascii());
        text
    }

    /// `s` with its ASCII letters in capitals, or in small letters when `upper` is false,
    /// in one allocation. Other characters are unchanged.
    pub fn ascii_case(s: &str, upper: bool) -> Text {
        let mut bytes = Thin::from_slice(s.is_ascii(), s.as_bytes());
        let b = bytes.get_mut().expect("a new array has one reference");
        // Changing ASCII letters leaves every other byte as it was, so the bytes stay UTF-8.
        if upper {
            b.make_ascii_uppercase();
        } else {
            b.make_ascii_lowercase();
        }
        Text(bytes)
    }

    /// `a` followed by `b`, in one allocation.
    #[inline]
    pub fn concat(a: &Text, b: &Text) -> Text {
        let (x, y) = (a.as_str(), b.as_str());
        // A text is valid UTF-8, so both are ASCII exactly when the whole is.
        Text::build(x.len() + y.len(), a.ascii() && b.ascii(), |fill| {
            fill.push(x);
            fill.push(y);
        })
    }

    /// This text followed by `b`, in its own allocation when nothing else holds it.
    pub fn append(self, b: &Text) -> Text {
        // As in `concat`.
        let ascii = self.ascii() && b.ascii();
        Text(self.0.append(b.as_str().as_bytes(), ascii))
    }

    pub fn as_str(&self) -> &str {
        // SAFETY: a Text is built from strings or bytes checked by from_utf8.
        unsafe { std::str::from_utf8_unchecked(self.0.as_slice()) }
    }

    pub fn ascii(&self) -> bool {
        self.0.flag()
    }

    /// The address of the allocation (`layout::THIN_*`).
    pub fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    /// The reference count. Another thread can change it right after the load.
    pub fn count(&self) -> usize {
        self.0.count()
    }
}

/// Writes a new text whose length is not known first, part by part, into the text's own
/// allocation, which grows as needed (`thin::Grow`). It takes only `&str`, so the bytes
/// it writes are UTF-8.
pub struct TextGrow(Grow);

impl TextGrow {
    /// A text with room for `cap` bytes, empty so far.
    pub fn new(cap: usize) -> TextGrow {
        TextGrow(Grow::new(cap))
    }

    /// Writes `s` after the parts already written.
    #[inline]
    pub fn push(&mut self, s: &str) {
        self.0.push(s.as_bytes());
    }

    /// The text written. `ascii` is whether every part is ASCII.
    pub fn finish(self, ascii: bool) -> Text {
        let text = Text(self.0.finish(ascii));
        debug_assert_eq!(ascii, text.as_str().is_ascii());
        text
    }
}

impl crate::json::Sink for TextGrow {}

impl std::fmt::Write for TextGrow {
    #[inline]
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.push(s);
        Ok(())
    }
}

impl PartialEq for Text {
    fn eq(&self, other: &Text) -> bool {
        Thin::ptr_eq(&self.0, &other.0) || self.as_str() == other.as_str()
    }
}

impl std::fmt::Debug for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self.as_str(), f)
    }
}

/// A map key: a `Bool`, an integer, a `Text`, or a `Bytes`. The checker allows no other
/// key types.
#[derive(Clone, Debug)]
pub struct Key(pub Value);

impl PartialEq for Key {
    fn eq(&self, other: &Key) -> bool {
        self.0 == other.0
    }
}

impl Eq for Key {}

impl Key {
    /// Whether `v` can be a key. Used for values from outside the program, like traces.
    pub fn allowed(v: &Value) -> bool {
        matches!(
            v,
            Value::Bool(_) | Value::Int(_) | Value::Text(_) | Value::Bytes(_)
        )
    }
}

/// A map value. Like a list, it cannot change once built, but a function that holds the
/// only reference can change it in place.
///
/// The handle is in a `ManuallyDrop` because `Map`'s own `drop` gives it up with
/// `One::into_inner`, as `Fields` does with its handle.
#[derive(Clone, Default, PartialEq)]
pub struct Map(ManuallyDrop<One<MapData>>);

impl std::fmt::Debug for Map {
    /// `Map(MapData { .. })`, as when the handle was not in a `ManuallyDrop`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Map").field(&**self.0).finish()
    }
}

impl Deref for Map {
    type Target = MapData;

    fn deref(&self) -> &MapData {
        &self.0
    }
}

impl Map {
    /// An empty map with room for `n` entries.
    pub fn with_capacity(n: usize) -> Map {
        Self::from_data(MapData::with_capacity(n))
    }

    pub(crate) fn from_data(data: MapData) -> Map {
        Map(ManuallyDrop::new(One::new(data)))
    }

    /// The map to change: this one, if this is the only reference, or a copy.
    pub fn make_mut(&mut self) -> &mut MapData {
        self.0.make_mut()
    }

    pub(crate) fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    pub(crate) fn count(&self) -> usize {
        self.0.count()
    }

    /// The reference count loaded with `Acquire` ordering, for cycle collection.
    pub(crate) fn count_acquire(&self) -> usize {
        self.0.count_acquire()
    }

    /// Removes `key`. A missing key leaves the map as it is, without a copy.
    pub fn remove(&mut self, key: &Key) {
        self.remove_value(&key.0);
    }

    pub(crate) fn remove_value(&mut self, key: &Value) {
        match self.0.get_mut() {
            Some(data) => data.remove_value(key),
            None => {
                if self.value_of(key).is_some() {
                    self.make_mut().remove_value(key);
                }
            }
        }
    }
}

impl Map {
    /// Gives up this reference. When it was the last, moves each value out into `each`,
    /// in insertion order, and frees the map. Keys are never containers; they are
    /// dropped here.
    fn release_each(self, mut each: impl FnMut(Value)) {
        let mut this = ManuallyDrop::new(self);
        // SAFETY: `this` is never dropped, so `Map::drop` does not run for it, and its
        // handle is taken once here and not used again.
        let one = unsafe { ManuallyDrop::take(&mut this.0) };
        if let Some(data) = one.into_inner() {
            for v in data.into_values() {
                each(v);
            }
        }
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        // SAFETY: `drop` runs once, and `self.0` is not used after it.
        let one = unsafe { ManuallyDrop::take(&mut self.0) };
        let this = Map(ManuallyDrop::new(one));
        drop_contents(|below| this.release_each(|v| below.drop(v)));
    }
}

/// Every handle counts as a container, so that the test reads only the tag: a task and a
/// channel hold values, and `free` gives up a socket, which holds none, at once.
#[inline]
pub(crate) fn is_container(v: &Value) -> bool {
    matches!(
        v,
        Value::Record(_)
            | Value::Variant(_, Some(_))
            | Value::List(_)
            | Value::Map(_)
            | Value::Func(_)
            | Value::Handle(_)
    )
}

/// What a function value runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Callee {
    /// A named function, which may be a prelude function.
    Named(u32),
    /// Function value `index` written inside definition `owner`.
    Lambda { owner: u32, index: u32 },
}

#[derive(Debug)]
pub struct FuncData {
    pub callee: Callee,
    /// The enclosing constants the body reads, copied when the value was created.
    pub captures: Vec<Value>,
}

/// A function value. A closure can only capture values that existed before it, and
/// values never change, so function values cannot form a cycle.
///
/// The handle is in a `ManuallyDrop` because `Func`'s own `drop` gives it up with
/// `One::into_inner`, as `Fields` does with its handle.
#[derive(Clone)]
pub struct Func(pub ManuallyDrop<One<FuncData>>);

impl std::fmt::Debug for Func {
    /// `Func(FuncData { .. })`, as when the handle was not in a `ManuallyDrop`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Func").field(&**self.0).finish()
    }
}

impl Func {
    pub fn new(callee: Callee, captures: Vec<Value>) -> Func {
        Func(ManuallyDrop::new(One::new(FuncData { callee, captures })))
    }

    pub(crate) fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    pub(crate) fn count(&self) -> usize {
        self.0.count()
    }

    /// The reference count loaded with `Acquire` ordering, for cycle collection.
    pub(crate) fn count_acquire(&self) -> usize {
        self.0.count_acquire()
    }

    /// Gives up this reference. When it was the last, moves each capture out into
    /// `each`, in order, and frees the function value.
    fn release_each(self, mut each: impl FnMut(Value)) {
        let mut this = ManuallyDrop::new(self);
        // SAFETY: `this` is never dropped, so `Func::drop` does not run for it, and its
        // handle is taken once here and not used again.
        let one = unsafe { ManuallyDrop::take(&mut this.0) };
        if let Some(data) = one.into_inner() {
            for v in data.captures {
                each(v);
            }
        }
    }
}

impl Drop for Func {
    fn drop(&mut self) {
        // SAFETY: `drop` runs once, and `self.0` is not used after it.
        let one = unsafe { ManuallyDrop::take(&mut self.0) };
        let this = Func(ManuallyDrop::new(one));
        drop_func_contents(|below| this.release_each(|v| below.drop(v)));
    }
}

/// How the call of a task ended: its result, or the run-time error that stopped it, with
/// the call stack from the innermost frame to the line of the `spawn`.
#[derive(Debug)]
pub enum Outcome {
    Done(Value),
    Failed(Box<crate::vm::Trap>),
    /// The task was stopped by `cancel`.
    Cancelled,
}

impl Outcome {
    /// Clones an outcome for `cancel<T>` without consuming it, so calling `cancel` twice
    /// on the same task returns the same answer twice.
    pub(crate) fn clone_for_cancel(&self) -> Outcome {
        match self {
            Outcome::Done(v) => Outcome::Done(v.clone()),
            Outcome::Failed(trap) => Outcome::Failed(trap.clone()),
            Outcome::Cancelled => Outcome::Cancelled,
        }
    }
}

/// What a task holds: its outcome, set once when its call ends. Until then the task is
/// not finished. A task starts with its call's job (`tasks::Job`), which the first thread
/// that takes it runs; a task made finished (`Task::done`, `Task::failed`) has none.
///
/// The outcome is stored in the task, and `state` says whether it is there, so a task
/// costs no lock to make, finish, or free. The job is boxed so that a task stays small.
/// On a run with one thread, no other thread reaches a task, and `Task::take_job_alone`
/// and `Task::finish_alone` do with plain loads and stores what `take_job` and `finish`
/// do with read-modify-writes.
///
/// One word, `slot`, holds the job until a thread takes it, then the list of the stack
/// runs that wait for the task (`tasks::StackRun`, plan 080), until `finish` closes the
/// list. A stack run waits only for a task whose job a thread took, so the two never
/// share the word. The values of `slot`:
///
/// - the address of the boxed job with `JOB` set: the job has not started;
/// - 0: no job, and no stack run waits;
/// - the address of a `WaitNode`: the first of the stack runs that wait, each linked to
///   the next (a node is 8-byte aligned, so its address has neither `JOB` nor `CLOSED`);
/// - `CLOSED`: the task finished, and `finish` took every waiter.
pub struct TaskData {
    /// `SETTING`, `SET`, `COLLECTING`, and active `OutcomeGuard` reader count.
    state: AtomicU32,
    outcome: UnsafeCell<MaybeUninit<Outcome>>,
    /// The job, the list of waiters, or `CLOSED` (see above), as a pointer, so that the
    /// job's and the nodes' addresses keep their provenance. One atomic operation takes
    /// the job, pushes a waiter, or takes the list.
    slot: AtomicPtr<u8>,
    /// Parent task in the spawn tree (`None` for direct children of `main`/root and
    /// synthetic/carrier tasks). Stored inline here so `spawn` makes zero extra
    /// allocations.
    parent: Option<Task>,
    /// 1-based spawn index under `parent` (0 for synthetic/carrier tasks).
    k: u32,
    /// Active tasks in this subtree: 1 while this task has not finished, plus 1 for each
    /// direct child whose `live > 0`.
    live: AtomicUsize,
    /// Set when `cancel` is invoked on this task.
    cancelled: AtomicBool,
}

/// The `slot` of a task that finished: an address no allocation has.
fn closed() -> *mut u8 {
    std::ptr::without_provenance_mut(CLOSED)
}

/// A thread writes `TaskData::outcome`.
const SETTING: u32 = 1 << 0;
/// `TaskData::outcome` holds the outcome, which no thread writes again (until a proven-dead
/// cyclic task is cleared by `crate::cycle::Cycles`).
const SET: u32 = 1 << 1;
/// `crate::cycle::Cycles` temporarily froze reads of `outcome` while checking reachability.
const COLLECTING: u32 = 1 << 2;
/// Reader count increment per live `OutcomeGuard`.
const READER_INC: u32 = 1 << 3;
/// The bit of `TaskData::slot` that marks the address of a job.
const JOB: usize = 1;
/// `TaskData::slot` of a task that finished: no waiter may join the list.
const CLOSED: usize = 2;

/// A borrow of a finished task's `Outcome`. While held, `READER_INC` is non-zero so the
/// cycle collector skips this task and cannot freeze or reclaim `outcome`.
pub struct OutcomeGuard<'a>(&'a TaskData);

impl Deref for OutcomeGuard<'_> {
    type Target = Outcome;

    #[inline]
    fn deref(&self) -> &Outcome {
        // SAFETY: `OutcomeGuard` is only constructed after observing `SET` with `Acquire`
        // while `COLLECTING == 0`, and our `READER_INC` prevents any collector from
        // acquiring `TaskCycleGuard` or taking `outcome`.
        unsafe { (*self.0.outcome.get()).assume_init_ref() }
    }
}

impl std::fmt::Debug for OutcomeGuard<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&**self, f)
    }
}

impl Drop for OutcomeGuard<'_> {
    #[inline]
    fn drop(&mut self) {
        self.0.state.fetch_sub(READER_INC, Ordering::Release);
    }
}

/// Exclusive cycle-collector guard over a finished `TaskData` (`COLLECTING` set, zero
/// readers). Prevents external threads from reading `outcome` during reachability checks.
pub(crate) struct TaskCycleGuard<'a> {
    data: &'a TaskData,
    taken: bool,
}

impl TaskCycleGuard<'_> {
    pub(crate) fn outcome(&self) -> &Outcome {
        debug_assert!(!self.taken);
        // SAFETY: `try_lock_for_cycle` observed `SETTING | SET` with `Acquire` and set
        // `COLLECTING` with zero active readers, so `outcome` is initialized and immutable
        // until `take_dead_outcome` consumes it.
        unsafe { (*self.data.outcome.get()).assume_init_ref() }
    }

    /// Moves the outcome out of a proven-dead cyclic `Task`, clearing `state` to 0 so
    /// `Drop` will not double-drop it.
    ///
    /// # Safety
    ///
    /// No other thread holds a strong or weak reference to this `TaskData`, so no thread
    /// can access `outcome` or spin on `COLLECTING`.
    pub(crate) unsafe fn take_dead_outcome(&mut self) -> Option<Outcome> {
        if self.taken {
            return None;
        }
        self.taken = true;
        let prev = self.data.state.swap(0, Ordering::AcqRel);
        if prev & SET != 0 {
            // SAFETY: `SET` was set and held exclusively by this guard with zero readers
            // and zero external references; clearing `state` to 0 ensures `TaskData::take_all`
            // will not read or drop `outcome` again.
            Some(unsafe { (*self.data.outcome.get()).assume_init_read() })
        } else {
            None
        }
    }
}

impl Drop for TaskCycleGuard<'_> {
    fn drop(&mut self) {
        if !self.taken {
            self.data.state.fetch_and(!COLLECTING, Ordering::Release);
        }
    }
}

/// A node of the list of the stack runs that wait for a task: the first field of a stack
/// run (`tasks::StackRun`). A stack run waits for one task at a time, so a wait allocates
/// nothing. Many threads push to a list, one node at a time, and a list is taken whole
/// (`TaskData::finish`, `Task::take_waiters`); a node is never popped alone, so a node
/// pushed again cannot be mistaken for the one taken before (no ABA).
///
/// A node with `arm` set is not a stack run's: it is the first field of an arm of a
/// `select` that waits (`tasks::ArmNode`, plan 095), which stands in the list for the
/// stack run of the task that selects. Whoever takes such a node out of a list claims the
/// select through it (`tasks::claim_arm`) and puts no stack run on a queue for the node
/// itself.
#[repr(C)]
pub struct WaitNode {
    next: *mut WaitNode,
    arm: bool,
    /// An ordinary live channel wait. The waiting task
    /// installs its operation before linking. Its peer exchanges a send
    /// and a receive under the channel lock before waking this node.
    pub(crate) exchange: Option<crate::channel::Op>,
}

impl Default for WaitNode {
    fn default() -> WaitNode {
        WaitNode {
            next: std::ptr::null_mut(),
            arm: false,
            exchange: None,
        }
    }
}

impl WaitNode {
    /// The node of an arm of a `select` (`tasks::ArmNode`).
    pub(crate) fn of_arm() -> WaitNode {
        WaitNode {
            next: std::ptr::null_mut(),
            arm: true,
            exchange: None,
        }
    }

    /// Whether `node` is the node of an arm of a `select`, not a stack run's. It is set
    /// when the node is made and never changes.
    ///
    /// # Safety
    ///
    /// `node` is alive: it is in a list whose lock this thread holds, or in a list this
    /// thread took.
    #[inline(always)]
    pub unsafe fn is_arm(node: *mut WaitNode) -> bool {
        // SAFETY: as the caller guarantees; `arm` is not written after the node is made.
        unsafe { (*node).arm }
    }

    /// The node after `node` in the list it was taken with, or null after the last.
    ///
    /// # Safety
    ///
    /// `node` came from a list that `Task::finish` or `Task::take_waiters` gave this
    /// thread, and its stack run is not back on the run queue yet: no other thread reads
    /// or writes the node.
    pub unsafe fn next(node: *mut WaitNode) -> *mut WaitNode {
        // SAFETY: as the caller guarantees; the push that linked `node` wrote `next`
        // before its release, and the take that gave it to this thread acquired it.
        unsafe { (*node).next }
    }

    /// Links `node` to `next`, in a list of a channel's waiters (`channel.rs`), or after
    /// the last node of a list taken whole.
    ///
    /// # Safety
    ///
    /// No other thread reads or writes `node` meanwhile: the caller holds the lock of the
    /// channel whose list holds it, or took the list it is in.
    pub unsafe fn set_next(node: *mut WaitNode, next: *mut WaitNode) {
        // SAFETY: as the caller guarantees.
        unsafe { (*node).next = next }
    }
}

// SAFETY: the outcome is written once, by the thread that set `SETTING`, and read only
// after `SET`, which that thread stores with release order after the write; readers load
// it with acquire order. `Outcome` is `Send` and `Sync`. The job is owned through `slot`
// and given to one thread by a compare-and-swap. The nodes of the list belong to the
// stack runs that wait; the data reads and writes none of them.
unsafe impl Sync for TaskData {}
// SAFETY: a `TaskData` owns its job and outcome, which are `Send`.
unsafe impl Send for TaskData {}
// A panic leaves `state` true to what is written: each change of it is one atomic write,
// before or after the write it records.
impl std::panic::RefUnwindSafe for TaskData {}
impl std::panic::UnwindSafe for TaskData {}

impl TaskData {
    #[inline]
    fn new(
        job: Option<crate::tasks::Job>,
        outcome: Option<Outcome>,
        parent: Option<Task>,
        k: u32,
        live: usize,
    ) -> TaskData {
        let state = outcome.is_some() as u32 * (SETTING | SET);
        let slot = job.map_or(std::ptr::null_mut(), |j| {
            (Box::into_raw(Box::new(j)) as *mut u8).map_addr(|a| a | JOB)
        });
        TaskData {
            state: AtomicU32::new(state),
            outcome: UnsafeCell::new(outcome.map_or(MaybeUninit::uninit(), MaybeUninit::new)),
            slot: AtomicPtr::new(slot),
            parent,
            k,
            live: AtomicUsize::new(live),
            cancelled: AtomicBool::new(false),
        }
    }

    #[inline]
    fn is_finished(&self) -> bool {
        self.state.load(Ordering::Acquire) & SET != 0
    }

    #[inline]
    fn outcome(&self) -> Option<OutcomeGuard<'_>> {
        if self.state.load(Ordering::Acquire) & SET == 0 {
            return None;
        }
        loop {
            let prev = self.state.fetch_add(READER_INC, Ordering::Acquire);
            if prev & SET == 0 {
                self.state.fetch_sub(READER_INC, Ordering::Release);
                return None;
            }
            if prev & COLLECTING == 0 {
                return Some(OutcomeGuard(self));
            }
            self.state.fetch_sub(READER_INC, Ordering::Release);
            std::thread::yield_now();
        }
    }

    fn try_lock_for_cycle(&self) -> Option<TaskCycleGuard<'_>> {
        self.state
            .compare_exchange(
                SETTING | SET,
                SETTING | SET | COLLECTING,
                Ordering::Acquire,
                Ordering::Relaxed,
            )
            .ok()
            .map(|_| TaskCycleGuard {
                data: self,
                taken: false,
            })
    }

    /// Whether the task still has its job. Once false, it stays false: a job is only
    /// taken.
    fn has_job(&self) -> bool {
        self.slot.load(Ordering::Acquire).addr() & JOB != 0
    }

    /// Takes the job: of two threads that take at once, one gets it.
    #[inline]
    fn take_job(&self) -> Option<crate::tasks::Job> {
        // A task made finished never has a job: one load, no atomic write.
        let p = self.slot.load(Ordering::Acquire);
        if p.addr() & JOB == 0 {
            return None;
        }
        // A compare-and-swap, not a swap: once the job is taken, the word holds the list
        // of waiters, which a second taker must leave as it is.
        let taken = (self.slot).compare_exchange(
            p,
            std::ptr::null_mut(),
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        // SAFETY: a word with `JOB` set came from `Box::into_raw` in `new`, and the
        // compare-and-swap gives it to one thread only, which takes the box back once.
        taken.ok().map(|p| *unsafe {
            Box::from_raw(p.map_addr(|a| a & !JOB).cast::<crate::tasks::Job>())
        })
    }

    /// `take_job` with a plain load and store.
    ///
    /// # Safety
    ///
    /// No other thread reads or writes this task while the call runs.
    #[inline]
    unsafe fn take_job_alone(&self) -> Option<crate::tasks::Job> {
        let p = self.slot.load(Ordering::Relaxed);
        if p.addr() & JOB == 0 {
            return None;
        }
        self.slot.store(std::ptr::null_mut(), Ordering::Relaxed);
        // SAFETY: a word with `JOB` set came from `Box::into_raw` in `new`. No other
        // thread takes it (the caller guarantees it), and the store above leaves no job for
        // this thread to take again.
        Some(*unsafe { Box::from_raw(p.map_addr(|a| a & !JOB).cast::<crate::tasks::Job>()) })
    }

    /// `finish` with plain loads and stores, for a task no stack run waits for: on one
    /// thread no stack run exists.
    ///
    /// # Safety
    ///
    /// No other thread reads or writes this task while the call runs.
    #[inline]
    unsafe fn finish_alone(&self, outcome: Outcome) {
        let was = self.state.load(Ordering::Relaxed);
        assert!(was & SETTING == 0, "a task finished twice");
        // SAFETY: `SETTING` is clear, so the outcome was never written and no reference to
        // it exists; no other thread reads it (the caller guarantees it), and this thread
        // reads it only after `SET` below.
        unsafe { (*self.outcome.get()).write(outcome) };
        self.state.store(SETTING | SET, Ordering::Relaxed);
        debug_assert!(
            self.slot.load(Ordering::Relaxed).is_null(),
            "a task finished whose job did not start, or that a stack run waits for"
        );
        self.slot.store(closed(), Ordering::Relaxed);
    }

    /// Sets the outcome, then closes the list of waiters and returns its first node, or
    /// null when none waits.
    ///
    /// The orderings, with `push_waiter`: the outcome is written, then `SET` is stored with
    /// release order, then `slot` is swapped for `CLOSED` with acquire and release order.
    /// Each push and the swap are read-modify-writes of the one word `slot`, so they
    /// happen in one order: a push before the swap is in the list the swap takes, and the
    /// caller queues its stack run; a push after the swap finds `CLOSED` and fails, and
    /// its thread queues the stack run. So no waiter is lost and none is queued twice. The
    /// swap acquires the release of each push, so the caller reads each node's `next` and
    /// the stack run behind it; a push that finds `CLOSED` acquires the swap's release, so
    /// the stack run its thread queues sees the outcome.
    #[must_use = "the stack runs that waited go back on the run queue"]
    fn finish(&self, outcome: Outcome) -> *mut WaitNode {
        let was = self.state.fetch_or(SETTING, Ordering::AcqRel);
        assert!(was & SETTING == 0, "a task finished twice");
        // SAFETY: this thread set `SETTING`, so no other thread writes the outcome, and
        // none reads it before `SET` below.
        unsafe { (*self.outcome.get()).write(outcome) };
        self.state.fetch_or(SET, Ordering::Release);
        let head = self.slot.swap(closed(), Ordering::AcqRel);
        debug_assert!(
            head.addr() & JOB == 0,
            "a task finished whose job did not start"
        );
        debug_assert!(head.addr() != CLOSED, "a task's list closed twice");
        head.cast()
    }

    /// Pushes `node` on the list of waiters. False when the list is closed: the task
    /// finished, and the caller queues the stack run itself. See `finish` for the
    /// orderings: the load and the compare-and-swap acquire, so a push that finds
    /// `CLOSED` sees the outcome, and the compare-and-swap releases the node's `next`
    /// and the stack run to the thread that takes the list.
    ///
    /// # Safety
    ///
    /// `node` is the node of a stack run that is suspended, waits for this task, and is in
    /// no list, or the node of an arm of a `select` that is in no list
    /// (`tasks::ArmNode`); it stays alive until the list is taken.
    ///
    /// The exchange compares addresses, and the node gets the head read before it as its
    /// `next`. So a node that was ever the head of a task's list must not be freed while
    /// a push may still hold that pointer, or a new node at its address would be linked
    /// through a pointer to freed memory. A stack run lives until its run ends, and the
    /// node of a `wait` arm of a `select` is the run's, never freed before the run
    /// (`tasks::WatchNodes`).
    unsafe fn push_waiter(&self, node: *mut WaitNode) -> bool {
        debug_assert!(
            node.addr() & (JOB | CLOSED) == 0,
            "a node is 8-byte aligned"
        );
        let mut head = self.slot.load(Ordering::Acquire);
        loop {
            if head.addr() == CLOSED {
                return false;
            }
            debug_assert!(
                head.addr() & JOB == 0,
                "a stack run waits for a task whose job did not start"
            );
            // SAFETY: the caller owns `node`, which no list holds, so no other thread
            // reads `next` until the push below publishes it with release order.
            unsafe { (*node).next = head.cast() };
            #[cfg(test)]
            push_hook::run();
            match self.slot.compare_exchange_weak(
                head,
                node.cast(),
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(now) => head = now,
            }
        }
    }

    /// Takes every waiter and leaves the list open and empty, for a run that stops while
    /// the task has not finished. Null when none waits or the list is closed. A swap of
    /// the whole list, as `finish` makes, so each node is taken once, by this or by
    /// `finish`.
    fn take_waiters(&self) -> *mut WaitNode {
        let mut head = self.slot.load(Ordering::Acquire);
        loop {
            if head.is_null() || head.addr() == CLOSED || head.addr() & JOB != 0 {
                return std::ptr::null_mut();
            }
            let empty = std::ptr::null_mut();
            match (self.slot).compare_exchange_weak(
                head,
                empty,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                // The pointer the list held, which the exchange gives, not the one read
                // before it: they are equal as addresses.
                Ok(taken) => return taken.cast(),
                Err(now) => head = now,
            }
        }
    }

    /// Moves the outcome and the job out of data that no other thread can reach.
    #[inline]
    fn take_all(&mut self) -> (Option<Outcome>, Option<crate::tasks::Job>) {
        let state = std::mem::replace(self.state.get_mut(), 0);
        // SAFETY: `state` says whether the outcome is written; with it cleared, the outcome
        // is not read or dropped again.
        let outcome =
            (state & SET != 0).then(|| unsafe { self.outcome.get_mut().assume_init_read() });
        let slot = std::mem::replace(self.slot.get_mut(), std::ptr::null_mut());
        // A stack run that waits holds the task, so no waiter is left when it is freed.
        debug_assert!(
            slot.is_null() || slot.addr() == CLOSED || slot.addr() & JOB != 0,
            "a task is freed while stack runs wait for it"
        );
        // SAFETY: as in `take_job`; no other thread holds the data.
        let job = (slot.addr() & JOB != 0).then(|| *unsafe {
            Box::from_raw(slot.map_addr(|a| a & !JOB).cast::<crate::tasks::Job>())
        });
        (outcome, job)
    }
}

impl Drop for TaskData {
    fn drop(&mut self) {
        drop(self.take_all());
    }
}

impl std::fmt::Debug for TaskData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (f.debug_struct("TaskData"))
            .field("outcome", &self.outcome())
            .field("has_job", &self.has_job())
            .finish()
    }
}

/// A task (`spawn`): a shared handle to its `TaskData`. Cloning it adds a reference; the
/// outcome is never copied.
///
/// The handle is in a `ManuallyDrop` because `Task`'s own `drop` gives it up with
/// `Arc::into_inner`, as `Fields` does with its handle, so a deep result drops within the
/// bound of `DROP_DEPTH`.
#[derive(Clone)]
pub struct Task(ManuallyDrop<Arc<TaskData>>);

impl std::fmt::Debug for Task {
    /// `Task(TaskData { .. })`, as when the handle was not in a `ManuallyDrop`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Task").field(&**self.0).finish()
    }
}

/// A weak reference to a task's `TaskData`, held inside `JobId` so a pending job never
/// creates a strong reference cycle with its own `Task`.
#[derive(Clone)]
pub struct WeakTask(Weak<TaskData>);

impl std::fmt::Debug for WeakTask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WeakTask({:p})", self.0.as_ptr())
    }
}

impl WeakTask {
    pub fn upgrade(&self) -> Option<Task> {
        self.0.upgrade().map(|arc| Task(ManuallyDrop::new(arc)))
    }

    pub fn strong_count(&self) -> usize {
        self.0.strong_count()
    }

    pub fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr().cast()
    }
}

impl Task {
    /// A task whose call returned `v`.
    pub fn done(v: Value) -> Task {
        Task::finished(Outcome::Done(v))
    }

    /// A task whose call stopped with `trap`.
    pub fn failed(trap: crate::vm::Trap) -> Task {
        Task::finished(Outcome::Failed(Box::new(trap)))
    }

    #[inline]
    fn finished(outcome: Outcome) -> Task {
        Task(ManuallyDrop::new(Arc::new(TaskData {
            state: AtomicU32::new(SETTING | SET),
            outcome: UnsafeCell::new(MaybeUninit::new(outcome)),
            slot: AtomicPtr::new(closed()),
            parent: None,
            k: 0,
            live: AtomicUsize::new(0),
            cancelled: AtomicBool::new(false),
        })))
    }

    /// A task that was already cancelled before starting.
    pub fn cancelled() -> Task {
        Task(ManuallyDrop::new(Arc::new(TaskData {
            state: AtomicU32::new(SETTING | SET),
            outcome: UnsafeCell::new(MaybeUninit::new(Outcome::Cancelled)),
            slot: AtomicPtr::new(closed()),
            parent: None,
            k: 0,
            live: AtomicUsize::new(0),
            cancelled: AtomicBool::new(true),
        })))
    }

    /// A carrier or test task whose call has not started (not tracked in the spawn tree).
    pub fn pending(job: crate::tasks::Job) -> Task {
        Task(ManuallyDrop::new(Arc::new(TaskData::new(
            Some(job),
            None,
            None,
            0,
            0,
        ))))
    }

    /// A spawned task tracked in the runtime subtree under `parent` at 1-based index `k`.
    /// Increments `parent`'s `live` count and stores a `WeakTask` back-reference inside
    /// `job.id.tree` with zero extra heap allocations.
    pub fn pending_in_tree(mut job: crate::tasks::Job, parent: Option<Task>, k: u32) -> Task {
        if let Some(p) = &parent {
            p.inc_live();
        }
        let arc = Arc::new_cyclic(|weak| {
            job.id.tree = Some(WeakTask(weak.clone()));
            TaskData::new(Some(job), None, parent, k, 1)
        });
        Task(ManuallyDrop::new(arc))
    }

    #[inline]
    pub fn ptr_eq(&self, other: &Task) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    #[inline]
    pub fn is_spawned(&self) -> bool {
        self.0.k != 0
    }

    #[inline]
    pub fn task_parent(&self) -> Option<&Task> {
        self.0.parent.as_ref()
    }

    #[inline]
    pub fn task_k(&self) -> u32 {
        self.0.k
    }

    #[inline]
    pub fn inc_live(&self) {
        self.0.live.fetch_add(1, Ordering::AcqRel);
    }

    #[inline]
    pub fn mark_cancelled(&self) {
        self.0.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        let mut cur = Some(self);
        while let Some(t) = cur {
            if t.0.cancelled.load(Ordering::Acquire) {
                return true;
            }
            cur = t.0.parent.as_ref();
        }
        false
    }

    #[inline]
    pub fn live(&self) -> usize {
        self.0.live.load(Ordering::Acquire)
    }

    pub fn contains(&self, other: &Task) -> bool {
        let mut cur = Some(other);
        while let Some(t) = cur {
            if Arc::ptr_eq(&t.0, &self.0) {
                return true;
            }
            cur = t.0.parent.as_ref();
        }
        false
    }

    /// Decrements `live` and cascades up to ancestors whose subtree count reaches 0.
    pub fn release_live(&self) -> Vec<Task> {
        let mut ended = Vec::new();
        let mut cur = Some(self);
        while let Some(t) = cur {
            if t.0.k == 0 {
                break;
            }
            let prev = t.0.live.fetch_sub(1, Ordering::AcqRel);
            if prev == 1 {
                ended.push(t.clone());
                cur = t.0.parent.as_ref();
            } else {
                break;
            }
        }
        ended
    }

    /// Like `release_live`, without allocating a list of ended subtrees (1-thread fast path).
    pub fn release_live_quiet(&self) {
        let mut cur = Some(self);
        while let Some(t) = cur {
            if t.0.k == 0 {
                break;
            }
            let prev = t.0.live.fetch_sub(1, Ordering::AcqRel);
            if prev == 1 {
                cur = t.0.parent.as_ref();
            } else {
                break;
            }
        }
    }

    /// The task's id reconstructed lazily from its spawn-tree chain, or `None` if synthetic.
    pub fn task_id(&self) -> Option<crate::tasks::TaskId> {
        if self.0.k == 0 {
            return None;
        }
        Some(crate::tasks::TaskTree::of(self.clone()).id())
    }

    /// Whether the task has finished and recorded its outcome (single load, no reader RMW).
    #[inline]
    pub fn is_finished(&self) -> bool {
        self.0.is_finished()
    }

    /// How the task's call ended, or `None` while it runs or has not started.
    pub fn outcome(&self) -> Option<OutcomeGuard<'_>> {
        self.0.outcome()
    }

    /// Whether no thread took the task's job yet.
    pub(crate) fn has_job(&self) -> bool {
        self.0.has_job()
    }

    /// The task's job, for the thread that runs it, or `None` when it was taken.
    pub fn take_job(&self) -> Option<crate::tasks::Job> {
        self.0.take_job()
    }

    /// `take_job` for a run on one thread, with no read-modify-write.
    ///
    /// # Safety
    ///
    /// No other thread reads or writes this task while the call runs.
    pub unsafe fn take_job_alone(&self) -> Option<crate::tasks::Job> {
        // SAFETY: as the caller guarantees.
        unsafe { self.0.take_job_alone() }
    }

    /// `finish` for a run on one thread, where no stack run waits, with no
    /// read-modify-write.
    ///
    /// # Safety
    ///
    /// No other thread reads or writes this task while the call runs.
    pub unsafe fn finish_alone(&self, outcome: Outcome) {
        // SAFETY: as the caller guarantees.
        unsafe { self.0.finish_alone(outcome) }
    }

    /// Sets how the task's call ended, once, and closes its list of waiters: the first
    /// node of the list, or null. `tasks::Run::finish` puts each on the run queue.
    #[must_use = "the stack runs that waited go back on the run queue"]
    pub fn finish(&self, outcome: Outcome) -> *mut WaitNode {
        self.0.finish(outcome)
    }

    /// Pushes `node` on the task's list of waiters; false when the task finished and the
    /// list is closed (`TaskData::finish`).
    ///
    /// # Safety
    ///
    /// As for `TaskData::push_waiter`.
    pub unsafe fn push_waiter(&self, node: *mut WaitNode) -> bool {
        // SAFETY: as the caller guarantees.
        unsafe { self.0.push_waiter(node) }
    }

    /// Takes every waiter of a task that has not finished, for a run that stops: the
    /// first node, or null.
    pub fn take_waiters(&self) -> *mut WaitNode {
        self.0.take_waiters()
    }

    /// The address of the task's allocation.
    pub fn as_ptr(&self) -> *const u8 {
        Arc::as_ptr(&self.0).cast()
    }

    /// How many handles the task has, for the tests that count references.
    pub fn count(&self) -> usize {
        Arc::strong_count(&self.0)
    }

    pub fn downgrade(&self) -> WeakTask {
        WeakTask(Arc::downgrade(&self.0))
    }

    pub fn weak_count(&self) -> usize {
        Arc::weak_count(&self.0)
    }

    /// Whether the task's waiter list is closed (finished and all waiters taken).
    pub(crate) fn is_slot_closed(&self) -> bool {
        self.0.slot.load(Ordering::Acquire).addr() == CLOSED
    }

    /// Tries to freeze reads of a finished task's outcome for cycle collection without
    /// blocking. Returns `None` if the task is not finished or a reader is active.
    pub(crate) fn try_lock_for_cycle(&self) -> Option<TaskCycleGuard<'_>> {
        self.0.try_lock_for_cycle()
    }

    /// Gives up this reference. When it was the last, moves the result of a task that
    /// finished with one, or the arguments of a job that never ran, out into `each`, and
    /// frees the task.
    fn release_each(self, mut each: impl FnMut(Value)) {
        let mut this = ManuallyDrop::new(self);
        // SAFETY: `this` is never dropped, so `Task::drop` does not run for it, and its
        // handle is taken once here and not used again.
        let arc = unsafe { ManuallyDrop::take(&mut this.0) };
        let Some(mut data) = Arc::into_inner(arc) else {
            return;
        };
        let parent = data.parent.take();
        let (outcome, job) = data.take_all();
        if let Some(Outcome::Done(v)) = outcome {
            each(v);
        }
        if let Some(job) = job {
            release_job(job, &mut each);
        }
        if let Some(parent) = parent {
            each(Value::handle(parent));
        }
    }
}

// SAFETY: `into_raw` gives up the task's reference as the data pointer of its `Arc`, aligned
// to 8 (`TaskData` holds an `AtomicPtr`), and `from_raw` takes that reference back.
unsafe impl crate::handle::Opaque for Task {
    const KIND: usize = crate::handle::KIND_TASK;
    #[inline(always)]
    fn into_raw(self) -> *const () {
        let p = Arc::as_ptr(&self.0).cast();
        std::mem::forget(self);
        p
    }
    #[inline(always)]
    unsafe fn from_raw(p: *const ()) -> Task {
        // SAFETY: `p` came from `into_raw`, which kept the reference.
        Task(ManuallyDrop::new(unsafe { Arc::from_raw(p.cast()) }))
    }
}

/// For a test: what happens on this thread between the load of a task's list and the
/// exchange of `TaskData::push_waiter`, once: what other threads could do there.
#[cfg(test)]
pub(crate) mod push_hook {
    use std::cell::RefCell;

    thread_local! {
        static HOOK: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }

    pub(crate) fn set(hook: Box<dyn FnOnce()>) {
        HOOK.with(|h| *h.borrow_mut() = Some(hook));
    }

    pub(super) fn run() {
        let hook = HOOK.with(|h| h.borrow_mut().take());
        if let Some(hook) = hook {
            hook();
        }
    }
}

/// Moves the arguments of a job that never ran into `each`: the run stopped first.
#[cold]
fn release_job(job: crate::tasks::Job, each: impl FnMut(Value)) {
    job.args.into_iter().for_each(each);
}

impl Drop for Task {
    fn drop(&mut self) {
        // SAFETY: `drop` runs once, and `self.0` is not used after it.
        let arc = unsafe { ManuallyDrop::take(&mut self.0) };
        let this = Task(ManuallyDrop::new(arc));
        drop_contents(|below| this.release_each(|v| below.drop(v)));
    }
}

impl Drop for Fields {
    #[inline]
    fn drop(&mut self) {
        // SAFETY: `drop` runs once, and `self.0` is not used after it.
        let thin = unsafe { ManuallyDrop::take(&mut self.0) };
        match thin.give_up_unthreaded() {
            // Most drops give up one reference of several, and need no work list.
            Ok(None) => {}
            Ok(Some(last)) => free_fields(last),
            Err(thin) => drop_threaded_fields(thin),
        }
    }
}

/// The drop of fields while a run has more than one thread. Out of line for the reason
/// given at `Thin::give_up_unthreaded`.
#[inline(never)]
fn drop_threaded_fields(thin: Thin<Value>) {
    if let Some(last) = thin.give_up() {
        free_fields(last);
    }
}

/// Frees fields whose last reference `Fields::drop` gave up.
#[inline(never)]
fn free_fields(last: Last<Value>) {
    drop_contents(|below| last.free_each(|v| below.drop(v)));
}

/// How many containers deep a drop frees by recursion. A record, a case with values, a
/// list, a map, a function value, and a task are containers. The container a drop starts at is
/// at depth 1; one at `DROP_DEPTH + 1` goes on the drop's work list, which allocates
/// only then, and each container taken from the list starts at depth 1 again. So a tree
/// of any shape `DROP_DEPTH` deep drops without an allocation, and the stack a drop uses
/// is bounded by `DROP_DEPTH` levels for a value of any depth.
///
/// The bound: each level below the first is at most `DROP_FRAME` bytes of stack (the
/// test `a_drop_at_the_depth_limit_uses_at_most_drop_frame_bytes_a_level` measures it),
/// so a drop uses at most `DROP_DEPTH * DROP_FRAME` bytes more than a drop of one
/// container: 40 KB in a release build and 60 KB in a debug build, whose frames are
/// larger. The smallest stack a drop runs on is 128 KB, the thread of
/// `review_deep_shared_values_drop_on_small_stack` in `tests/review_thin.rs`; the tests
/// that drop chains five million deep use 256 KB. Machine code leaves 8 MB on its stack
/// for the runtime functions (`RUNTIME_ROOM` in `native::typed`), both interpreters keep
/// their frames on the heap and drop on the caller's thread, the daemon's and the
/// checker's threads have 16 MB (`par::STACK_BYTES`), a main thread has 8 MB, and a test
/// thread 2 MB. Both bounds are less than half of 128 KB. A balanced tree 64 deep has
/// more nodes than memory can hold, and one 20 deep has a million, so in either build
/// only a chain, a lopsided tree, or (in a debug build) a balanced tree of more than a
/// million nodes reaches the work list.
pub const DROP_DEPTH: u32 = if cfg!(debug_assertions) { 20 } else { 64 };

/// The most stack, in bytes, that one level of a drop's recursion uses (`DROP_DEPTH`).
/// Measured in test builds on arm64 on 2026-11-11 at 4cb10d7: in a release build a
/// level of records and cases takes 256 bytes, and of maps, the largest, 480; in a debug
/// build a level of records and cases, the largest, takes 2,528, of lists 976, and of
/// maps 816. Windows MSVC x64 reserves shadow space and extra saves (up to 784 bytes).
pub const DROP_FRAME: usize = if cfg!(debug_assertions) {
    3072
} else if cfg!(windows) {
    1024
} else {
    640
};

/// The values of a container a drop frees, at `depth` (`DROP_DEPTH`), go to `drop`.
/// Containers past the limit `L` go on `work`. `L` is `DROP_DEPTH` except in a unit test
/// that lowers it.
pub(crate) struct Below<'a, const L: u32 = DROP_DEPTH> {
    depth: u32,
    work: &'a mut Vec<Value>,
}

impl<const L: u32> Below<'_, L> {
    /// Drops `v`, a value of a container this drop frees: a container by recursion
    /// while the depth is below `L`, then on the work list; any other value right away,
    /// since dropping it frees no container.
    #[inline(always)]
    pub(crate) fn drop(&mut self, v: Value) {
        if !is_container(&v) {
            // The drop of a value is a call, and one that owns no memory needs none.
            if matches!(
                v,
                Value::Unit
                    | Value::Bool(_)
                    | Value::Int(_)
                    | Value::F64(_)
                    | Value::Variant(_, None)
            ) {
                std::mem::forget(v);
            }
            return;
        }
        if self.depth < L {
            free::<L>(v, self.depth + 1, self.work);
        } else {
            self.later(v);
        }
    }

    #[cold]
    #[inline(never)]
    fn later(&mut self, v: Value) {
        self.work.push(v);
    }
}

/// Gives up `v`, a container at `depth`. When this was its last reference, its values go
/// to `Below::drop` at that depth. The count (`Thin::release_each`, `Items::release_each`,
/// `One::into_inner`, `Arc::into_inner`) decides whether this drop frees it, so of
/// two threads that give up the last two references at once, exactly one frees it.
#[inline(always)]
fn free<const L: u32>(v: Value, depth: u32, work: &mut Vec<Value>) {
    match v {
        Value::Record(f) | Value::Variant(_, Some(f)) => free_nested::<L>(f, depth, work),
        other => free_other::<L>(other, depth, work),
    }
}

/// `free` of a record or a case, which most containers in a container are.
#[inline(never)]
fn free_nested<const L: u32>(f: Fields, depth: u32, work: &mut Vec<Value>) {
    #[cfg(test)]
    tests::note_stack();
    f.release_each(|c| Below::<L> { depth, work }.drop(c));
}

/// `free` of any other container.
#[inline(never)]
fn free_other<const L: u32>(v: Value, depth: u32, work: &mut Vec<Value>) {
    #[cfg(test)]
    tests::note_stack();
    match v {
        Value::List(l) => free_list::<L>(l, depth, work),
        Value::Map(m) => free_map::<L>(m, depth, work),
        Value::Func(f) => free_func::<L>(f, depth, work),
        Value::Handle(h) => match h.into_held() {
            Held::Task(t) => free_task::<L>(t, depth, work),
            Held::Channel(c) => free_channel::<L>(c, depth, work),
            Held::Socket(_) => {}
        },
        _ => {}
    }
}

// `free` of a list, a map, a function value, and a task, each out of line, so that each level
// of a drop takes the frame of `free` and of the one function of its kind, and the frame
// of `free`, which each level of a tree of records and cases takes, stays small.

#[inline(never)]
fn free_list<const L: u32>(l: Items, depth: u32, work: &mut Vec<Value>) {
    l.release_each(|c| Below::<L> { depth, work }.drop(c));
}

#[inline(never)]
fn free_map<const L: u32>(m: Map, depth: u32, work: &mut Vec<Value>) {
    m.release_each(|c| Below::<L> { depth, work }.drop(c));
}

#[inline(never)]
fn free_func<const L: u32>(f: Func, depth: u32, work: &mut Vec<Value>) {
    f.release_each(|c| Below::<L> { depth, work }.drop(c));
}

#[inline(never)]
fn free_task<const L: u32>(t: Task, depth: u32, work: &mut Vec<Value>) {
    t.release_each(|c| Below::<L> { depth, work }.drop(c));
}

#[inline(never)]
fn free_channel<const L: u32>(c: crate::channel::Channel, depth: u32, work: &mut Vec<Value>) {
    c.release_each(|v| Below::<L> { depth, work }.drop(v));
}

/// Frees the values of a container whose last reference a `Drop` impl gave up: `free`
/// moves each of them into `Below::drop` at depth 1. Then frees what went on the work
/// list, each from depth 1 again. `Fields`, `Items`, `Map`, and `Task` call it, and
/// `Func` calls `drop_func_contents`.
#[inline]
pub(crate) fn drop_contents(free: impl FnOnce(&mut Below<'_>)) {
    let mut work = Vec::new();
    free(&mut Below {
        depth: 1,
        work: &mut work,
    });
    if !work.is_empty() {
        drain::<DROP_DEPTH>(work);
    }
}

/// `drop_contents`, always inlined, for the drop of a function value: a value entry of
/// machine code drops the function value it calls (`typed_rt::rt_captures`), so a call
/// more costs every such call. The drops of the other containers keep the frames of a
/// deep drop small (`a_task_whose_result_is_deep_drops_within_the_bound_of_a_drop`).
#[inline(always)]
fn drop_func_contents(free: impl FnOnce(&mut Below<'_>)) {
    let mut work = Vec::new();
    free(&mut Below {
        depth: 1,
        work: &mut work,
    });
    if !work.is_empty() {
        drain::<DROP_DEPTH>(work);
    }
}

/// Frees the containers on `work`, last first, each from depth 1, until none is left.
#[cold]
#[inline(never)]
fn drain<const L: u32>(mut work: Vec<Value>) {
    while let Some(v) = work.pop() {
        free::<L>(v, 1, &mut work);
    }
}

/// The layout is fixed with `repr(u8)`, so native code can read and write values
/// directly. See `layout` for the offsets.
#[derive(Debug)]
#[repr(u8)]
pub enum Value {
    Unit = 0,
    Bool(bool) = 1,
    /// Every integer type. A `U64` above `i64::MAX` is stored as its bit pattern.
    Int(i64) = 2,
    F64(f64) = 3,
    /// Build text with `Value::text` or `Value::text_of`, which set its ASCII flag.
    Text(Text) = 4,
    /// Fields in declaration order.
    Record(Fields) = 5,
    /// A union variant, `Option`, or `Result` case: the tag and its values.
    Variant(u16, Option<Fields>) = 6,
    List(Items) = 7,
    Map(Map) = 8,
    Func(Func) = 9,
    /// A task, a channel, a listener, or a connection (`crate::handle`). Every opaque kind
    /// goes here, not in a variant of its own (the check of `TAG_LAST` after `layout`).
    Handle(Handle) = 10,
    /// A sequence of bytes, laid out as a list (`layout::LIST_*`, `layout::KIND_BYTES`).
    Bytes(Bytes) = 11,
}

/// Byte offsets inside a `Value`, which is `SIZE` bytes with 8-byte alignment.
///
/// Byte `TAG` holds the variant number (`TAG_*`). `Bool` keeps its `bool` at `BOOL`.
/// `Variant` keeps its `u16` tag at `VARIANT_TAG`. At `PAYLOAD` there is the `i64` of
/// `Int`, the `f64` of `F64`, or the one-word pointer of `Text`, `Record`, `List`,
/// `Map`, `Func`, `Bytes`, and the word of `Handle`, which holds its kind in its low
/// bits (`crate::handle`). For `Variant` the word at `PAYLOAD` is the pointer to the
/// fields, or zero when there are none. Bytes that a variant does not use are padding.
///
/// A change to the variants or their order changes these constants and the tests
/// `the_layout_of_*` in the same commit.
pub mod layout {
    pub const SIZE: usize = 16;
    pub const TAG: usize = 0;
    pub const TAG_UNIT: u8 = 0;
    pub const TAG_BOOL: u8 = 1;
    pub const TAG_INT: u8 = 2;
    pub const TAG_F64: u8 = 3;
    pub const TAG_TEXT: u8 = 4;
    pub const TAG_RECORD: u8 = 5;
    pub const TAG_VARIANT: u8 = 6;
    pub const TAG_LIST: u8 = 7;
    pub const TAG_MAP: u8 = 8;
    pub const TAG_FUNC: u8 = 9;
    pub const TAG_HANDLE: u8 = 10;
    pub const TAG_BYTES: u8 = 11;
    /// The highest tag.
    pub const TAG_LAST: u8 = TAG_BYTES;
    pub const BOOL: usize = 1;
    pub const VARIANT_TAG: usize = 2;
    pub const PAYLOAD: usize = 8;

    // The allocation a `List`'s pointer points at (`crate::items`): the reference count
    // at `LIST_COUNT`, then the length, the capacity, and the kind byte, then the
    // elements from `LIST_DATA`. Element `i` is at `LIST_DATA + i * size`, where the
    // size is 16 for `KIND_VALUES` (a `Value`), 8 for `KIND_INTS` (an `i64`) and
    // `KIND_F64S` (an `f64`), and 1 for `KIND_BOOLS` (a `bool`). The empty list without
    // an allocation has kind `KIND_EMPTY`, length 0, and capacity 0; its header is
    // never written.
    pub const LIST_COUNT: usize = 0;
    pub const LIST_LEN: usize = 8;
    pub const LIST_CAP: usize = 16;
    pub const LIST_KIND: usize = 24;
    pub const LIST_DATA: usize = 32;
    /// The size of an element of `KIND_INTS` and `KIND_F64S`.
    pub const LIST_WORD_SIZE: usize = 8;
    /// The size of an element of `KIND_BOOLS`.
    pub const LIST_BOOL_SIZE: usize = 1;
    pub const KIND_VALUES: u8 = 0;
    pub const KIND_INTS: u8 = 1;
    pub const KIND_F64S: u8 = 2;
    pub const KIND_BOOLS: u8 = 3;
    pub const KIND_EMPTY: u8 = 4;
    /// The kind of the allocation of a `Bytes`: one byte per element, at `LIST_DATA`.
    pub const KIND_BYTES: u8 = 5;

    // The allocation the pointer of a `Text`, a `Record`, or a `Variant` with values points
    // at (`crate::thin`): the reference count at `THIN_COUNT`, the length with a flag in
    // its top bit (`THIN_FLAG`) at `THIN_LEN`, then the elements from `THIN_DATA`: the
    // bytes of a text, or the 16-byte values of a record's fields or a case's values, in
    // order. Value `i` is at `THIN_DATA + i * SIZE`. The tests `the_header_*` in
    // `crate::thin` tie these to its layout.
    pub const THIN_COUNT: usize = 0;
    pub const THIN_LEN: usize = 8;
    pub const THIN_FLAG: u64 = 1 << 63;
    pub const THIN_DATA: usize = 16;
}

const _: () = assert!(
    layout::TAG_LAST < 13,
    "`Value` has more than 13 variants. At 14 the compiler turns the drop of a `Value` into a \
     jump table and the drop of a number costs 10 instructions in place of 6 (plan 089). Put \
     an opaque kind under `Value::Handle` (`crate::handle`), as AGENTS.md says under \"Value\"."
);

/// Written out and always inlined: with the eleventh variant, `Task`, the compiler stopped
/// inlining the derived `clone` where values are copied, as in `vm::map_get_or`, and the
/// call made the `wordfreq` benchmark 2.7% slower in cycles.
impl Clone for Value {
    #[inline(always)]
    fn clone(&self) -> Value {
        match self {
            Value::Unit => Value::Unit,
            Value::Bool(b) => Value::Bool(*b),
            Value::Int(i) => Value::Int(*i),
            Value::F64(f) => Value::F64(*f),
            Value::Text(t) => Value::Text(t.clone()),
            Value::Record(f) => Value::Record(f.clone()),
            Value::Variant(t, f) => Value::Variant(*t, f.clone()),
            Value::List(l) => Value::List(l.clone()),
            Value::Map(m) => Value::Map(m.clone()),
            Value::Func(f) => Value::Func(f.clone()),
            Value::Handle(h) => Value::Handle(h.clone()),
            Value::Bytes(b) => Value::Bytes(b.clone()),
        }
    }
}

#[cfg(test)]
impl Value {
    /// A clone that takes a loan (`crate::loan`), as one that finds another thread changing
    /// the count.
    pub(crate) fn clone_lent(&self) -> Value {
        match self {
            Value::Text(t) => Value::Text(Text(t.0.clone_lent())),
            Value::Record(f) => Value::Record(Fields(ManuallyDrop::new(f.0.clone_lent()))),
            Value::List(l) => Value::List(l.clone_lent()),
            Value::Map(m) => Value::Map(Map(ManuallyDrop::new(m.0.clone_lent()))),
            Value::Func(f) => Value::Func(Func(ManuallyDrop::new(f.0.clone_lent()))),
            other => other.clone(),
        }
    }
}

impl PartialEq for Value {
    /// `==` of the language (plan 092): by structure, for values of every depth
    /// (`equal`). A value without parts compares here, inline.
    #[inline]
    fn eq(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Unit, Value::Unit) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::F64(a), Value::F64(b)) => a == b,
            (Value::Text(a), Value::Text(b)) => a == b,
            (Value::Bytes(a), Value::Bytes(b)) => a == b,
            _ => equal(self, other),
        }
    }
}

/// How many containers deep `equal` compares by recursion. A pair of parts deeper than
/// that goes on a work list, and is compared from depth 0 again when the pairs above it
/// are done, so the stack `equal` uses is bounded for a value of any depth, as a drop's
/// is (`DROP_DEPTH`).
const EQUAL_DEPTH: u32 = 64;

/// Whether `a` and `b` are equal by structure: the same case or the same kind with equal
/// parts. A record and a case compare their values in order, a list its elements, and a
/// map its keys with their values, whatever the order of insertion. `F64` compares by
/// IEEE rules, so NaN is not equal to itself, also inside a list. The checker allows `==`
/// on no type that holds a function value or a handle; for the runtime's own checks, a
/// function value equals only itself, a socket compares by its id (a replay compares
/// an effect's arguments with its trace), and a task or a channel is never equal, also
/// not to itself.
#[inline(never)]
pub fn equal(a: &Value, b: &Value) -> bool {
    let mut later = Vec::new();
    if !equal_at(a, b, 0, &mut later) {
        return false;
    }
    while let Some((x, y)) = later.pop() {
        if !equal_at(x, y, 0, &mut later) {
            return false;
        }
    }
    true
}

/// `equal` of `a` and `b`, which are `depth` containers deep: compares their parts by
/// recursion below `EQUAL_DEPTH` and puts the pairs at that depth on `later`.
fn equal_at<'a>(
    a: &'a Value,
    b: &'a Value,
    depth: u32,
    later: &mut Vec<(&'a Value, &'a Value)>,
) -> bool {
    let parts = |x: &'a [Value], y: &'a [Value], later: &mut Vec<(&'a Value, &'a Value)>| {
        x.len() == y.len()
            && x.iter()
                .zip(y)
                .all(|(p, q)| equal_below(p, q, depth, later))
    };
    match (a, b) {
        (Value::Unit, Value::Unit) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::F64(x), Value::F64(y)) => x == y,
        (Value::Text(x), Value::Text(y)) => x == y,
        (Value::Bytes(x), Value::Bytes(y)) => x == y,
        (Value::Record(x), Value::Record(y)) => parts(x, y, later),
        (Value::Variant(t, x), Value::Variant(u, y)) => {
            let none: &[Value] = &[];
            t == u
                && parts(
                    x.as_deref().map_or(none, |f| f),
                    y.as_deref().map_or(none, |f| f),
                    later,
                )
        }
        (Value::List(x), Value::List(y)) => match (x.view(), y.view()) {
            (Elements::Values(p), Elements::Values(q)) => parts(p, q, later),
            (Elements::Ints(p), Elements::Ints(q)) => p == q,
            (Elements::F64s(p), Elements::F64s(q)) => p == q,
            (Elements::Bools(p), Elements::Bools(q)) => p == q,
            // A list of values that holds numbers equals a flat list of the same numbers;
            // one side holds numbers, so each pair compares without going deeper.
            _ => x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| p == q),
        },
        (Value::Map(x), Value::Map(y)) => {
            x.len() == y.len()
                && x.matched(y)
                    .all(|pair| pair.is_some_and(|(p, q)| equal_below(p, q, depth, later)))
        }
        (Value::Handle(x), Value::Handle(y)) => x == y,
        (Value::Func(x), Value::Func(y)) => One::ptr_eq(&x.0, &y.0),
        _ => false,
    }
}

/// Compares `p` and `q`, parts of values `depth` containers deep: by recursion below
/// `EQUAL_DEPTH`, else later, from `later`.
#[inline]
fn equal_below<'a>(
    p: &'a Value,
    q: &'a Value,
    depth: u32,
    later: &mut Vec<(&'a Value, &'a Value)>,
) -> bool {
    if depth + 1 < EQUAL_DEPTH {
        return equal_at(p, q, depth + 1, later);
    }
    later.push((p, q));
    true
}

impl Value {
    /// A value of an opaque kind: a task, a channel, or a socket (`Value::Handle`).
    #[inline(always)]
    pub fn handle(h: impl Into<Handle>) -> Value {
        Value::Handle(h.into())
    }

    /// The task, channel, or socket the value holds, as `T`, read in place.
    #[inline(always)]
    pub fn opaque<T: crate::handle::Opaque>(&self) -> Option<crate::handle::Ref<'_, T>> {
        match self {
            Value::Handle(h) => h.get::<T>(),
            _ => None,
        }
    }

    pub fn text(s: &str) -> Value {
        Value::Text(Text::new(s, s.is_ascii()))
    }

    /// Text whose ASCII flag the caller already knows, so it is not scanned again.
    pub fn text_of(s: String, ascii: bool) -> Value {
        Value::Text(Text::new(&s, ascii))
    }

    /// The case `tag` with `values`, written straight into its one allocation; a case
    /// without values allocates nothing. Pass an array, such as `[v]`: a `Vec` is a
    /// second allocation.
    #[inline(always)]
    pub fn variant<I>(tag: u16, values: I) -> Value
    where
        I: IntoIterator<Item = Value>,
        I::IntoIter: ExactSizeIterator,
    {
        let values = values.into_iter();
        if values.len() == 0 {
            Value::Variant(tag, None)
        } else {
            Value::Variant(tag, Some(Fields::from_exact(values)))
        }
    }

    /// The two words machine code writes to hold a text or a `Bytes` in a slot: the word at
    /// `layout::TAG` and the one at `layout::PAYLOAD`, the address of the allocation.
    /// They count no reference. `None` for every other value.
    pub(crate) fn constant_words(&self) -> Option<(u64, u64)> {
        let (tag, payload) = match self {
            Value::Text(t) => (layout::TAG_TEXT, t.as_ptr()),
            Value::Bytes(b) => (layout::TAG_BYTES, b.as_ptr()),
            _ => return None,
        };
        Some((u64::from(tag), payload.expose_provenance() as u64))
    }

    /// The reference count of the allocation the value points to, for tests that check
    /// counts: of a text, of the values of a record or a case, of a map, of a function
    /// value, or of a task. `None` for a value without such an allocation, and for a list,
    /// whose count `Items` keeps to itself.
    pub fn count(&self) -> Option<usize> {
        match self {
            Value::Text(t) => Some(t.count()),
            Value::Record(f) | Value::Variant(_, Some(f)) => Some(f.count()),
            Value::Map(m) => Some(m.count()),
            Value::Func(f) => Some(f.count()),
            Value::Handle(h) => Some(h.count()),
            Value::Bytes(b) => Some(b.count()),
            _ => None,
        }
    }

    pub fn as_int(&self) -> i64 {
        match self {
            Value::Int(i) => *i,
            other => {
                panic!("expected an integer, found {other:?}; the checker should prevent this")
            }
        }
    }

    pub fn as_f64(&self) -> f64 {
        match self {
            Value::F64(f) => *f,
            other => panic!("expected an F64, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn as_bool(&self) -> bool {
        match self {
            Value::Bool(b) => *b,
            other => panic!("expected a Bool, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn as_list(&self) -> &Items {
        match self {
            Value::List(l) => l,
            other => panic!("expected a List, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn into_list(self) -> Items {
        match self {
            Value::List(l) => l,
            other => panic!("expected a List, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn as_map(&self) -> &Map {
        match self {
            Value::Map(m) => m,
            other => panic!("expected a Map, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn into_map(self) -> Map {
        match self {
            Value::Map(m) => m,
            other => panic!("expected a Map, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn as_text(&self) -> &str {
        self.as_text_ascii().0
    }

    pub fn as_bytes(&self) -> &Bytes {
        match self {
            Value::Bytes(b) => b,
            other => panic!("expected Bytes, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn into_bytes(self) -> Bytes {
        match self {
            Value::Bytes(b) => b,
            other => panic!("expected Bytes, found {other:?}; the checker should prevent this"),
        }
    }

    /// The text and whether every character is ASCII.
    pub fn as_text_ascii(&self) -> (&str, bool) {
        match self {
            Value::Text(t) => (t.as_str(), t.ascii()),
            other => panic!("expected Text, found {other:?}; the checker should prevent this"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Bytes, Callee, DROP_DEPTH, DROP_FRAME, Fields, Func, Items, Key, Map, Outcome, Task, Value,
        layout,
    };
    use std::cell::Cell;

    // Each read below names bytes that the variant under test sets. The padding
    // bytes of a value are never read.

    fn byte(v: &Value, offset: usize) -> u8 {
        assert!(offset < layout::SIZE);
        // SAFETY: `v` is a live 16-byte value and `offset` is in range. The caller
        // passes only offsets that the variant under test initializes.
        unsafe { (v as *const Value as *const u8).add(offset).read() }
    }

    fn half(v: &Value, offset: usize) -> u16 {
        assert!(offset + 2 <= layout::SIZE && offset.is_multiple_of(2));
        // SAFETY: as in `byte`, and the offset is 2-byte aligned within the value.
        unsafe {
            (v as *const Value as *const u8)
                .add(offset)
                .cast::<u16>()
                .read()
        }
    }

    fn word(v: &Value, offset: usize) -> u64 {
        assert!(offset + 8 <= layout::SIZE && offset.is_multiple_of(8));
        // SAFETY: as in `byte`, and the offset is 8-byte aligned within the value,
        // which has 8-byte alignment.
        unsafe {
            (v as *const Value as *const u8)
                .add(offset)
                .cast::<u64>()
                .read()
        }
    }

    #[test]
    fn the_words_of_a_constant_are_those_of_the_value_and_count_no_reference() {
        let text = Value::text("a constant");
        let bytes = Value::Bytes(Bytes::from_slice(b"a constant"));
        for v in [
            &text,
            &bytes,
            &Value::text(""),
            &Value::Bytes(Bytes::default()),
        ] {
            let (tag, payload) = v.constant_words().expect("a text or a `Bytes`");
            assert_eq!(tag, u64::from(byte(v, layout::TAG)), "{v:?}");
            assert_eq!(payload, word(v, layout::PAYLOAD), "{v:?}");
        }
        assert_eq!(text.count(), Some(1));
        for v in [
            Value::Int(1),
            Value::Unit,
            Value::List(vec![text.clone()].into_iter().collect()),
        ] {
            assert_eq!(v.constant_words(), None, "{v:?}");
        }
    }

    /// Texts of each kind: empty, ASCII, not ASCII, and mixed.
    const TEXTS: [&str; 6] = ["", "a", "Ab cD", "é", "日本", "a É b"];

    /// Checks that `v` is the text `want`, that its ASCII flag is right, and that it
    /// equals and hashes as the same text built by `Value::text`.
    fn assert_text(v: &Value, want: &str) {
        let (s, ascii) = v.as_text_ascii();
        assert_eq!(s, want);
        assert_eq!(ascii, want.is_ascii(), "the ASCII flag of {want:?}");
        let plain = Value::text(want);
        assert_eq!(*v, plain);
        assert_eq!(crate::map::hash_of(v), crate::map::hash_of(&plain));
    }

    #[test]
    fn texts_built_in_place_equal_the_string_operations() {
        use super::Text;
        use crate::text;
        for x in TEXTS {
            assert_text(&Value::Text(Text::new(x, x.is_ascii())), x);
            assert_text(&text::part(x, x.is_ascii()), x);
            for upper in [true, false] {
                let want = if upper {
                    x.to_ascii_uppercase()
                } else {
                    x.to_ascii_lowercase()
                };
                assert_text(&Value::Text(Text::ascii_case(x, upper)), &want);
            }
            let chars = text::chars(x);
            let want: Vec<String> = x.chars().map(String::from).collect();
            assert_eq!(chars.as_list().len(), want.len());
            for (c, w) in chars.as_list().iter().zip(&want) {
                assert_text(&c, w);
            }
            let codes: Vec<Value> = x.chars().map(|c| Value::Int(c as i64)).collect();
            assert_text(&text::of_codes(&Items::from(codes)).unwrap(), x);
            for y in TEXTS {
                assert_text(
                    &crate::vm::concat(&Value::text(x), &Value::text(y)),
                    &(x.to_owned() + y),
                );
                let parts = [x, y, x];
                let values: Vec<Value> = parts.iter().map(|p| Value::text(p)).collect();
                for sep in ["", ",", " é "] {
                    for n in 0..=parts.len() {
                        assert_text(&text::join(&values[..n], sep), &parts[..n].join(sep));
                    }
                }
            }
        }
        assert!(text::of_codes(&Items::from(vec![Value::Int(97), Value::Int(-1)])).is_err());
    }

    #[test]
    fn formatted_text_longer_than_its_buffer_is_kept_whole() {
        use crate::text::Formatted;
        assert_eq!(
            Formatted::new(format_args!("{}", i64::MIN)).as_str(),
            "-9223372036854775808"
        );
        assert_eq!(Formatted::new(format_args!("")).as_str(), "");
        let long = format!("{:.17}", 1e70);
        assert!(long.len() > 64);
        assert_eq!(Formatted::new(format_args!("{:.17}", 1e70)).as_str(), long);
        let parts = format!("{}é{}", "x".repeat(63), "y".repeat(10));
        let f = Formatted::new(format_args!("{}é{}", "x".repeat(63), "y".repeat(10)));
        assert_eq!(f.as_str(), parts);
    }

    #[test]
    fn a_text_written_with_fewer_or_more_bytes_than_its_length_panics() {
        use super::Text;
        let short = std::panic::catch_unwind(|| Text::build(3, true, |fill| fill.push("ab")));
        assert!(short.is_err());
        let long = std::panic::catch_unwind(|| Text::build(1, true, |fill| fill.push("ab")));
        assert!(long.is_err());
        let exact = Text::build(4, false, |fill| {
            fill.push("é");
            fill.push("ab");
        });
        assert_eq!(exact.as_str(), "éab");
        assert!(!exact.ascii());
    }

    #[test]
    fn dropping_a_value_gives_up_each_shared_part_once_and_frees_the_rest() {
        let text = Value::text("kept");
        let shared = Value::variant(0, [Value::Int(1), text.clone()]);
        let list = Value::List(Items::from(vec![shared.clone(), Value::Int(2)]));
        let func = Value::Func(Func::new(Callee::Named(0), vec![shared.clone()]));
        let mut map = Map::default();
        map.make_mut()
            .insert(super::Key(Value::Int(1)), shared.clone());
        let leaf = Value::Record(Fields::from(vec![text.clone(), Value::Bool(true)]));
        let tree = Value::Record(Fields::from(vec![
            shared.clone(),
            leaf,
            Value::variant(3, [shared.clone(), list.clone(), Value::Map(map)]),
            list,
            func,
            Value::variant(4, [Value::variant(5, [shared.clone()])]),
        ]));
        assert_eq!(shared.count(), Some(7));
        let copy = tree.clone();
        drop(tree);
        assert_eq!(shared.count(), Some(7));
        drop(copy);
        assert_eq!(shared.count(), Some(1));
        assert_eq!(text.count(), Some(2));
        drop(shared);
        assert_eq!(text.count(), Some(1));
    }

    #[test]
    fn a_deep_chain_of_cases_and_records_drops_without_deep_recursion() {
        let n = if cfg!(miri) { 1000 } else { 200_000 };
        let mut v = Value::Unit;
        for i in 0..n {
            v = if i % 2 == 0 {
                Value::variant(1, [Value::Int(i), v])
            } else {
                Value::Record(Fields::from(vec![v, Value::text("x")]))
            };
        }
        drop(v);
        // Every link also held by a second reference, given up after the chain.
        let mut held = Vec::new();
        let mut v = Value::Unit;
        for i in 0..n {
            v = Value::variant(1, [Value::Int(i), v]);
            held.push(v.clone());
        }
        drop(v);
        drop(held);
    }

    thread_local! {
        /// The lowest stack address `free` ran at on this thread since `stack_used`
        /// reset it.
        static LOWEST: Cell<usize> = const { Cell::new(usize::MAX) };
    }

    /// Notes how deep in the stack `free` runs, for `stack_used`. Only test builds call
    /// it.
    #[inline(always)]
    pub(super) fn note_stack() {
        let here = 0u8;
        let at = std::hint::black_box(&here) as *const u8 as usize;
        LOWEST.with(|lowest| lowest.set(lowest.get().min(at)));
    }

    /// The bytes of stack from this function's frame to the frame of the deepest `free`
    /// that dropping `v` ran.
    #[inline(never)]
    fn stack_used(v: Value) -> usize {
        let top = 0u8;
        let top = std::hint::black_box(&top) as *const u8 as usize;
        LOWEST.with(|lowest| lowest.set(usize::MAX));
        drop(v);
        top - LOWEST.with(Cell::get)
    }

    /// A chain of `n` containers of `shape`, each holding the next and `leaf`: records,
    /// cases, lists, maps, function values, or each of them in turn.
    fn chain(shape: usize, n: usize, leaf: &Value) -> Value {
        let mut v = Value::Unit;
        for i in 0..n {
            v = link(shape, i, v, leaf);
        }
        v
    }

    /// Link `i` of a chain of `shape`: a container that holds `next` and `leaf`.
    fn link(shape: usize, i: usize, next: Value, leaf: &Value) -> Value {
        let shape = if shape == MIXED { i % MIXED } else { shape };
        match shape {
            0 => Value::Record(Fields::from(vec![next, leaf.clone()])),
            1 => Value::variant(1, [leaf.clone(), next]),
            2 => Value::List(Items::from(vec![next, leaf.clone()])),
            3 => {
                let mut map = Map::default();
                let data = map.make_mut();
                data.insert(Key(Value::Int(0)), leaf.clone());
                data.insert(Key(Value::Int(1)), next);
                Value::Map(map)
            }
            _ => Value::Func(Func::new(Callee::Named(0), vec![leaf.clone(), next])),
        }
    }

    const SHAPES: [&str; 6] = ["records", "cases", "lists", "maps", "functions", "mixed"];
    const MIXED: usize = 5;

    #[test]
    fn a_drop_at_the_depth_limit_uses_at_most_drop_frame_bytes_a_level() {
        // Miri's stack addresses do not measure machine frames.
        if cfg!(miri) {
            return;
        }
        let leaf = Value::text("leaf");
        let depth = DROP_DEPTH as usize;
        for (shape, name) in SHAPES.iter().enumerate() {
            let two = stack_used(chain(shape, 2, &leaf));
            let at = stack_used(chain(shape, depth, &leaf));
            let per_level = (at - two) / (depth - 2);
            println!("{name}: {two} bytes at depth 2, {at} at {depth}, {per_level} a level");
            assert!(
                per_level <= DROP_FRAME,
                "{name}: {per_level} bytes a level, over DROP_FRAME"
            );
            // Past the limit the rest goes on the work list: no deeper than at it, but
            // for the frame that empties the list.
            let past = stack_used(chain(shape, 10 * depth, &leaf));
            assert!(
                past <= at + DROP_FRAME,
                "{name}: {past} bytes past the limit"
            );
            assert_eq!(leaf.count(), Some(1));
        }
    }

    /// Drops `v` with the depth limit `L` and returns how many containers went on the
    /// work list at the first level.
    fn drop_to<const L: u32>(v: Value) -> usize {
        let mut work = Vec::new();
        if super::is_container(&v) {
            super::free::<L>(v, 1, &mut work);
        }
        let waiting = work.len();
        super::drain::<L>(work);
        waiting
    }

    #[test]
    fn a_drop_past_a_lowered_limit_frees_every_value_once() {
        let leaf = Value::text("leaf");
        for (shape, name) in SHAPES.iter().enumerate() {
            // At the limit nothing waits; one past, one container does.
            assert_eq!(drop_to::<3>(chain(shape, 3, &leaf)), 0);
            assert_eq!(drop_to::<3>(chain(shape, 4, &leaf)), 1);
            assert_eq!(drop_to::<3>(chain(shape, 40, &leaf)), 1);
            assert_eq!(leaf.count(), Some(1), "{name}");
        }
        // A tree whose every node has two subtrees: past the limit, the subtrees of each
        // node at the limit wait.
        fn tree(depth: u32, leaf: &Value) -> Value {
            if depth == 0 {
                leaf.clone()
            } else {
                Value::variant(1, [tree(depth - 1, leaf), tree(depth - 1, leaf)])
            }
        }
        assert_eq!(drop_to::<3>(tree(3, &leaf)), 0);
        assert_eq!(drop_to::<3>(tree(6, &leaf)), 8);
        assert_eq!(leaf.count(), Some(1));
        // Deep on its first child and on its last, with the other children shared.
        let shared = tree(2, &leaf);
        for first in [true, false] {
            let mut v = Value::Unit;
            for _ in 0..20 {
                v = if first {
                    Value::Record(Fields::from(vec![v, shared.clone(), leaf.clone()]))
                } else {
                    Value::Record(Fields::from(vec![leaf.clone(), shared.clone(), v]))
                };
            }
            drop_to::<3>(v);
            assert_eq!(shared.count(), Some(1));
        }
        drop(shared);
        assert_eq!(leaf.count(), Some(1));
        // The drop of `Fields` uses the limit `DROP_DEPTH`, through the work list too.
        drop(chain(MIXED, 3 * DROP_DEPTH as usize + 1, &leaf));
        assert_eq!(leaf.count(), Some(1));
    }

    /// A chain of `n` tasks, each finished with a record of the next and `leaf`.
    fn task_chain(n: usize, leaf: &Value) -> Value {
        let mut v = Value::Unit;
        for _ in 0..n {
            let record = Value::Record(Fields::from(vec![v, leaf.clone()]));
            v = Value::handle(Task::done(record));
        }
        v
    }

    #[test]
    fn a_task_whose_result_is_deep_drops_within_the_bound_of_a_drop() {
        let leaf = Value::text("leaf");
        // Miri runs a chain past the limit; 100,000 links take it over ten minutes.
        let n = if cfg!(miri) { 2_000 } else { 100_000 };
        drop(task_chain(n, &leaf));
        assert_eq!(leaf.count(), Some(1));
        // A task and its record are two containers: past the limit the rest waits on the
        // work list, so the stack is no deeper than at the limit.
        assert_eq!(drop_to::<3>(task_chain(1, &leaf)), 0);
        assert_eq!(drop_to::<3>(task_chain(40, &leaf)), 1);
        assert_eq!(leaf.count(), Some(1));
        // Miri's stack addresses do not measure machine frames.
        if !cfg!(miri) {
            let depth = DROP_DEPTH as usize / 2;
            let at = stack_used(task_chain(depth, &leaf));
            let past = stack_used(task_chain(10 * depth, &leaf));
            assert!(
                past <= at + DROP_FRAME,
                "{past} bytes past the limit, {at} at it"
            );
        }
    }

    #[test]
    fn a_task_cloned_and_dropped_on_two_threads_frees_its_result_once() {
        let leaf = Value::text("leaf");
        for _ in 0..if cfg!(miri) { 4 } else { 200 } {
            let task = task_chain(if cfg!(miri) { 30 } else { 300 }, &leaf);
            let other = task.clone();
            assert_eq!(task.count(), Some(2));
            let one = std::thread::spawn(move || drop(task));
            let two = std::thread::spawn(move || drop(other));
            one.join().unwrap();
            two.join().unwrap();
        }
        assert_eq!(leaf.count(), Some(1));
    }

    #[test]
    fn a_failed_task_drops_its_trap_and_holds_no_result() {
        let trap = crate::vm::Trap {
            message: "division by zero".into(),
            frames: vec![(1, crate::span::Span::new(0, 3)); 3],
            omitted: 0,
            spawns: vec![2],
            waiting: crate::vm::Waited::none(),
        };
        let task = Task::failed(trap.clone());
        let held = task.clone();
        match held.outcome().as_deref() {
            Some(Outcome::Failed(t)) => assert_eq!(**t, trap),
            other => panic!("the task holds {other:?}"),
        }
        drop(task);
        let mut given = Vec::new();
        held.release_each(|v| given.push(v));
        assert!(given.is_empty());
    }

    #[test]
    fn release_each_gives_the_result_of_a_unique_task_and_nothing_of_a_shared_one() {
        let leaf = Value::text("leaf");
        let task = Task::done(leaf.clone());
        let shared = task.clone();
        let mut given = Vec::new();
        task.release_each(|v| given.push(v));
        assert!(given.is_empty(), "another reference keeps the result");
        assert_eq!(leaf.count(), Some(2));
        shared.release_each(|v| given.push(v));
        assert_eq!(given.len(), 1);
        assert_eq!(given[0], leaf);
        drop(given);
        assert_eq!(leaf.count(), Some(1));
    }

    #[test]
    fn of_two_threads_that_drop_the_same_chain_past_the_limit_exactly_one_frees_each_link() {
        let leaf = Value::text("leaf");
        let n = if cfg!(miri) { 300 } else { 20_000 };
        for shape in 0..SHAPES.len() {
            for _ in 0..if cfg!(miri) { 2 } else { 20 } {
                let mut held = Vec::new();
                let mut v = Value::Unit;
                for i in 0..n {
                    v = link(shape, i, v, &leaf);
                    held.push(v.clone());
                }
                let one = std::thread::spawn(move || drop(v));
                let two = std::thread::spawn(move || drop(held));
                one.join().unwrap();
                two.join().unwrap();
            }
        }
        assert_eq!(leaf.count(), Some(1));
    }

    #[test]
    fn a_value_is_16_bytes() {
        // Lists of values cost this much per element; see `crate::thin`.
        assert_eq!(std::mem::size_of::<Value>(), layout::SIZE);
        assert_eq!(std::mem::align_of::<Value>(), 8);
    }

    #[test]
    fn the_layout_of_unit_is_its_tag() {
        assert_eq!(byte(&Value::Unit, layout::TAG), layout::TAG_UNIT);
    }

    #[test]
    fn the_layout_of_bool_has_the_flag_at_offset_1() {
        let yes = Value::Bool(true);
        assert_eq!(byte(&yes, layout::TAG), layout::TAG_BOOL);
        assert_eq!(byte(&yes, layout::BOOL), 1);
        let no = Value::Bool(false);
        assert_eq!(byte(&no, layout::TAG), layout::TAG_BOOL);
        assert_eq!(byte(&no, layout::BOOL), 0);
    }

    #[test]
    fn the_layout_of_int_has_the_number_at_offset_8() {
        let v = Value::Int(0x1122_3344_5566_7788);
        assert_eq!(byte(&v, layout::TAG), layout::TAG_INT);
        assert_eq!(word(&v, layout::PAYLOAD), 0x1122_3344_5566_7788);
    }

    #[test]
    fn the_layout_of_f64_has_the_bits_at_offset_8() {
        let v = Value::F64(1.5);
        assert_eq!(byte(&v, layout::TAG), layout::TAG_F64);
        assert_eq!(word(&v, layout::PAYLOAD), 1.5f64.to_bits());
    }

    #[test]
    fn the_layout_of_variant_has_the_tag_at_offset_2_and_the_fields_at_offset_8() {
        let bare = Value::Variant(0xBEEF, None);
        assert_eq!(byte(&bare, layout::TAG), layout::TAG_VARIANT);
        assert_eq!(half(&bare, layout::VARIANT_TAG), 0xBEEF);
        assert_eq!(word(&bare, layout::PAYLOAD), 0);
        let fields = Fields::from_exact(vec![Value::Int(1)]);
        let full = Value::Variant(7, Some(fields));
        assert_eq!(byte(&full, layout::TAG), layout::TAG_VARIANT);
        assert_eq!(half(&full, layout::VARIANT_TAG), 7);
        assert_ne!(word(&full, layout::PAYLOAD), 0);
    }

    #[test]
    fn the_layout_of_pointer_variants_has_a_pointer_at_offset_8() {
        let cases = [
            (Value::text("hi"), layout::TAG_TEXT),
            (
                Value::Record(Fields::from_exact(vec![Value::Int(1)])),
                layout::TAG_RECORD,
            ),
            (Value::List(Items::default()), layout::TAG_LIST),
            (Value::Bytes(Bytes::default()), layout::TAG_BYTES),
            (Value::Map(Map::default()), layout::TAG_MAP),
            (
                Value::Func(Func::new(Callee::Named(0), Vec::new())),
                layout::TAG_FUNC,
            ),
        ];
        for (v, tag) in &cases {
            assert_eq!(byte(v, layout::TAG), *tag);
            assert_ne!(word(v, layout::PAYLOAD), 0);
        }
    }

    #[test]
    fn the_layout_of_a_handle_has_its_pointer_and_kind_in_the_word_at_offset_8() {
        use crate::handle::{KIND_CHANNEL, KIND_SOCKET, KIND_TASK};
        let id = || crate::tasks::TaskId::default();
        let cases = [
            (Value::handle(Task::done(Value::Unit)), KIND_TASK),
            (
                Value::handle(crate::channel::Channel::new(
                    crate::channel::ChannelId { maker: id(), k: 1 },
                    1,
                )),
                KIND_CHANNEL,
            ),
            (
                Value::handle(crate::net::Socket::recorded(
                    crate::net::SocketId { maker: id(), k: 1 },
                    crate::net::Kind::Listener,
                )),
                KIND_SOCKET,
            ),
        ];
        for (v, kind) in &cases {
            let Value::Handle(h) = v else {
                panic!("not a handle")
            };
            assert_eq!(byte(v, layout::TAG), layout::TAG_HANDLE);
            assert_eq!(word(v, layout::PAYLOAD), h.as_ptr() as u64 | *kind as u64);
        }
    }

    /// The tag of each variant, written out so that a new variant fails to compile here.
    fn tag_of(v: &Value) -> u8 {
        match v {
            Value::Unit => layout::TAG_UNIT,
            Value::Bool(_) => layout::TAG_BOOL,
            Value::Int(_) => layout::TAG_INT,
            Value::F64(_) => layout::TAG_F64,
            Value::Text(_) => layout::TAG_TEXT,
            Value::Record(_) => layout::TAG_RECORD,
            Value::Variant(..) => layout::TAG_VARIANT,
            Value::List(_) => layout::TAG_LIST,
            Value::Map(_) => layout::TAG_MAP,
            Value::Func(_) => layout::TAG_FUNC,
            Value::Handle(_) => layout::TAG_HANDLE,
            Value::Bytes(_) => layout::TAG_BYTES,
        }
    }

    #[test]
    fn the_tags_run_from_unit_to_tag_last_in_the_order_of_the_variants() {
        let one_of_each = [
            Value::Unit,
            Value::Bool(true),
            Value::Int(1),
            Value::F64(1.0),
            Value::text("a"),
            Value::Record(Fields::from_exact(vec![Value::Int(1)])),
            Value::Variant(1, None),
            Value::List(Items::default()),
            Value::Map(Map::default()),
            Value::Func(Func::new(Callee::Named(0), Vec::new())),
            Value::handle(Task::done(Value::Unit)),
            Value::Bytes(Bytes::default()),
        ];
        for (i, v) in one_of_each.iter().enumerate() {
            assert_eq!(byte(v, layout::TAG), tag_of(v));
            assert_eq!(
                tag_of(v) as usize,
                i,
                "the tags are 0 to `TAG_LAST` in order"
            );
        }
        // `TAG_LAST` is the last variant's tag, so the build-time check after `layout`
        // bounds the number of variants.
        assert_eq!(one_of_each.len() - 1, layout::TAG_LAST as usize);
    }

    /// The pointer of a `List` value: the address of its allocation.
    fn list_base(v: &Value) -> *const u8 {
        let Value::List(items) = v else {
            panic!("not a list")
        };
        assert_eq!(word(v, layout::PAYLOAD), items.as_ptr() as u64);
        items.as_ptr()
    }

    /// The `u64` at `offset` of a list's allocation.
    fn list_word(v: &Value, offset: usize) -> u64 {
        assert!(offset.is_multiple_of(8) && offset + 8 <= layout::LIST_DATA);
        // SAFETY: the allocation (or the static empty header) starts with `LIST_DATA`
        // bytes of header aligned to 8, whose words at these offsets are initialized.
        unsafe { list_base(v).add(offset).cast::<u64>().read() }
    }

    fn list_kind(v: &Value) -> u8 {
        // SAFETY: as in `list_word`; the kind byte is initialized.
        unsafe { list_base(v).add(layout::LIST_KIND).read() }
    }

    /// The first `width` bytes of element `i` of a list whose elements are `size` bytes
    /// each, read as a little-endian number.
    fn list_element(v: &Value, i: usize, size: usize, width: usize) -> u64 {
        let Value::List(items) = v else {
            panic!("not a list")
        };
        assert!(i < items.len());
        let mut out = [0u8; 8];
        for (b, o) in out.iter_mut().zip(0..width) {
            // SAFETY: element `i` is initialized at this offset, and the caller reads only
            // initialized bytes: all of an `i64`, `f64`, or `bool`, or a value's tag.
            *b = unsafe { list_base(v).add(layout::LIST_DATA + i * size + o).read() };
        }
        u64::from_le_bytes(out)
    }

    #[test]
    fn the_layout_of_bytes_is_a_list_of_kind_bytes_with_one_byte_per_element() {
        let empty = Value::Bytes(Bytes::new());
        let (v, as_list) = (
            Value::Bytes(Bytes::from_slice(&[7, 255, 0])),
            |v: &Value| {
                let Value::Bytes(b) = v else {
                    panic!("not bytes")
                };
                assert_eq!(word(v, layout::PAYLOAD), b.as_ptr() as u64);
                b.as_ptr()
            },
        );
        // SAFETY: the allocation (or the static empty header) starts with `LIST_DATA` bytes
        // of header whose words and kind byte are initialized, and the three bytes of `v`
        // follow it.
        unsafe {
            let e = as_list(&empty);
            assert_eq!(e.add(layout::LIST_KIND).read(), layout::KIND_EMPTY);
            assert_eq!(e.add(layout::LIST_LEN).cast::<u64>().read(), 0);
            let p = as_list(&v);
            assert_eq!(byte(&v, layout::TAG), layout::TAG_BYTES);
            assert_eq!(p.add(layout::LIST_KIND).read(), layout::KIND_BYTES);
            assert_eq!(p.add(layout::LIST_LEN).cast::<u64>().read(), 3);
            assert_eq!(p.add(layout::LIST_COUNT).cast::<u64>().read(), 1);
            let data: Vec<u8> = (0..3)
                .map(|i| p.add(layout::LIST_DATA + i).read())
                .collect();
            assert_eq!(data, [7, 255, 0]);
        }
        assert_eq!(std::mem::size_of::<Value>(), layout::SIZE);
    }

    #[test]
    fn the_layout_of_a_list_has_its_length_kind_and_elements_at_fixed_offsets() {
        let empty = Value::List(Items::default());
        assert_eq!(list_kind(&empty), layout::KIND_EMPTY);
        assert_eq!(list_word(&empty, layout::LIST_LEN), 0);
        assert_eq!(list_word(&empty, layout::LIST_CAP), 0);

        let ints = Value::List(Items::from_ints(&[7, -2]));
        assert_eq!(list_kind(&ints), layout::KIND_INTS);
        assert_eq!(list_word(&ints, layout::LIST_LEN), 2);
        assert!(list_word(&ints, layout::LIST_CAP) >= 2);
        assert_eq!(list_word(&ints, layout::LIST_COUNT), 1);
        let shared = ints.clone();
        assert_eq!(list_word(&ints, layout::LIST_COUNT), 2);
        drop(shared);
        assert_eq!(list_element(&ints, 0, 8, 8), 7);
        assert_eq!(list_element(&ints, 1, 8, 8), -2i64 as u64);

        let floats = Value::List(Items::from_f64s(&[1.5]));
        assert_eq!(list_kind(&floats), layout::KIND_F64S);
        assert_eq!(list_element(&floats, 0, 8, 8), 1.5f64.to_bits());

        let flags = Value::List(Items::from_bools(&[false, true, true]));
        assert_eq!(list_kind(&flags), layout::KIND_BOOLS);
        assert_eq!(list_word(&flags, layout::LIST_LEN), 3);
        assert_eq!(list_element(&flags, 0, 1, 1), 0);
        assert_eq!(list_element(&flags, 2, 1, 1), 1);

        let values = Value::List(Items::from(vec![Value::text("a"), Value::Unit]));
        assert_eq!(list_kind(&values), layout::KIND_VALUES);
        assert_eq!(list_word(&values, layout::LIST_LEN), 2);
        assert_eq!(
            list_element(&values, 1, layout::SIZE, 1),
            u64::from(layout::TAG_UNIT)
        );
        assert_eq!(
            list_element(&values, 0, layout::SIZE, 1),
            u64::from(layout::TAG_TEXT)
        );
    }

    fn job(args: Vec<Value>) -> crate::tasks::Job {
        crate::tasks::Job {
            func: 0,
            args,
            id: crate::tasks::JobId {
                parent: crate::tasks::TaskId::root(),
                k: 1,
                tree: None,
            },
            depth: 1,
            spawn: (0, crate::span::Span::default()),
            code: None,
        }
    }

    #[test]
    fn of_two_threads_that_take_a_tasks_job_at_once_one_gets_it_and_the_other_sees_the_outcome() {
        for _ in 0..20 {
            let task = Task::pending(job(vec![Value::text("argument")]));
            let got = std::thread::scope(|s| {
                let takers: Vec<_> = (0..2)
                    .map(|_| {
                        s.spawn(|| match task.take_job() {
                            Some(j) => {
                                let waiters = task.finish(Outcome::Done(j.args[0].clone()));
                                assert!(waiters.is_null());
                                true
                            }
                            None => false,
                        })
                    })
                    .collect();
                let got: Vec<bool> = takers.into_iter().map(|t| t.join().unwrap()).collect();
                got.iter().filter(|g| **g).count()
            });
            assert_eq!(got, 1);
            assert!(
                matches!(task.outcome().as_deref(), Some(Outcome::Done(v)) if *v == Value::text("argument"))
            );
            assert!(task.take_job().is_none());
        }
    }

    #[test]
    fn a_task_frees_the_job_no_thread_took_and_the_outcome_it_holds() {
        let pending = Task::pending(job(vec![Value::text("never run")]));
        let shared = pending.clone();
        drop(pending);
        assert!(shared.outcome().is_none());
        drop(shared);
        let done = Task::done(Value::text("result"));
        assert!(done.take_job().is_none());
        assert!(matches!(done.outcome().as_deref(), Some(Outcome::Done(_))));
        drop(done);
    }

    use super::WaitNode;

    /// The nodes of a list of waiters, from its first.
    fn nodes(mut node: *mut WaitNode) -> Vec<usize> {
        let mut out = Vec::new();
        while !node.is_null() {
            out.push(node.addr());
            // SAFETY: the test took the list, and no other thread holds its nodes.
            node = unsafe { WaitNode::next(node) };
        }
        out
    }

    #[test]
    fn every_waiter_pushed_while_a_task_finishes_is_taken_once_or_finds_the_list_closed() {
        for _ in 0..20 {
            let task = Task::pending(job(Vec::new()));
            assert!(task.take_job().is_some());
            /// A node's address, which the test hands to the thread that pushes it.
            #[derive(Clone, Copy)]
            struct Node(*mut WaitNode);
            // SAFETY: each node is used by one thread at a time: the one that pushes it,
            // then the one that takes its list, after the push.
            unsafe impl Send for Node {}
            let mut own: Vec<Box<WaitNode>> = (0..4).map(|_| Box::default()).collect();
            let ptrs: Vec<Node> = own.iter_mut().map(|n| Node(&mut **n)).collect();
            let addrs: Vec<usize> = ptrs.iter().map(|n| n.0.addr()).collect();
            let (taken, refused) = std::thread::scope(|s| {
                let pushers: Vec<_> = (ptrs.iter())
                    .map(|&n| {
                        let task = &task;
                        // SAFETY: each node is pushed once, lives until the scope ends,
                        // and no other code touches it until its list is taken.
                        s.spawn(move || {
                            let node = n;
                            (!unsafe { task.push_waiter(node.0) }).then_some(node.0.addr())
                        })
                    })
                    .collect();
                let finisher = s.spawn(|| nodes(task.finish(Outcome::Done(Value::Unit))));
                let refused: Vec<usize> = pushers
                    .into_iter()
                    .filter_map(|t| t.join().unwrap())
                    .collect();
                (finisher.join().unwrap(), refused)
            });
            let mut all: Vec<usize> = taken.into_iter().chain(refused).collect();
            all.sort_unstable();
            let mut want = addrs.clone();
            want.sort_unstable();
            assert_eq!(
                all, want,
                "each waiter is taken by the finish or refused once"
            );
            // The list stays closed.
            // SAFETY: the node is in no list.
            assert!(!unsafe { task.push_waiter(ptrs[0].0) });
            assert!(task.take_waiters().is_null());
        }
    }

    #[test]
    fn a_stop_takes_the_waiters_of_a_task_and_leaves_its_list_open() {
        let task = Task::pending(job(Vec::new()));
        assert!(task.take_job().is_some());
        let mut a = WaitNode::default();
        let mut b = WaitNode::default();
        let (pa, pb) = (&mut a as *mut WaitNode, &mut b as *mut WaitNode);
        // SAFETY: each node is in no list and lives to the end of the test.
        unsafe {
            assert!(task.push_waiter(pa));
            assert!(task.push_waiter(pb));
        }
        assert_eq!(nodes(task.take_waiters()), [pb.addr(), pa.addr()]);
        assert!(task.take_waiters().is_null());
        // SAFETY: as above.
        assert!(unsafe { task.push_waiter(pa) });
        assert_eq!(nodes(task.finish(Outcome::Done(Value::Unit))), [pa.addr()]);
    }

    #[test]
    #[should_panic(expected = "a task finished twice")]
    fn a_task_finishes_once() {
        let task = Task::done(Value::Unit);
        let _ = task.finish(Outcome::Done(Value::Unit));
    }
}

//! Channels (plan 082): `channel<T>(capacity)`, `send`, `receive`, and `close`.
//!
//! A channel is one allocation (`ChannelData`) behind a counted handle (`Channel`, the
//! payload of a `Value::Handle` of kind `KIND_CHANNEL`): its capacity, its id, and, behind one lock, the values
//! it holds, whether it is closed, two counters, and two lists of waiters.
//!
//! The counters give each operation its place in the channel's order: `sends` counts the
//! sends accepted and the close (a close takes a place among the sends), and `receives`
//! the receives answered, a `None` included. A recording writes each operation with its
//! number, and a replay makes each operation wait for its turn (`Turn`), so the channel
//! sees the recorded order on any thread count.
//!
//! The waiters are the stack runs (`tasks::StackRun`) suspended in a `send` that found
//! the channel full or a `receive` that found it empty and open, or, in a replay, in an
//! operation whose turn has not come. Each list is linked through the `WaitNode` that is
//! the first field of a stack run, first in first out, so a wait allocates nothing. Only
//! the thread that holds the channel's lock reads or writes a node while it is in a list.
//!
//! The suspend order (the comment of `Leave::suspend` in `tasks.rs` has the rest): a task
//! tries its operation under the lock (`Channel::attempt`). When it cannot go on, it
//! leaves the lock, its stack run switches to the thread that resumed it, and only then,
//! on that thread's own stack, `Channel::park` takes the lock again, checks again whether
//! the operation can go on, and either links the node or answers that it can, in which
//! case the stack run goes back on the queue at once. So no thread can resume a stack run
//! whose registers are still being saved.
//!
//! Why a wakeup is not lost: the check in `park` and the link of the node are under the
//! same lock as every change that lets an operation go on (a value sent, room made, the
//! close, a counter that grows). Either the change came first, and `park` sees it and
//! does not link the node, or the node is in its list when the change happens, and the
//! change unlinks it (`Woken`). A send wakes the first waiting receiver, a receive the
//! first waiting sender, and a close every waiter: exactly the waiters that can go on, as
//! each send makes one value and each receive one place.
//!
//! On a live run with multiple workers, an ordinary waiter puts its
//! operation in its node. An arriving peer can complete both operations under
//! the lock. On a full buffer, the reader takes the oldest value and the
//! waiting writer fills the free slot. On an empty channel, a waiting reader
//! takes the message directly. The peer advances both counters and unlinks the
//! waiter. The waiter then owns the result even if the channel closes before
//! it resumes. A parked select arm, timed wait or ordered operation never
//! offers an exchange. All other wakes leave the operation unchanged.
//!
//! A task that woke without an exchange tries its
//! operation again; when another task took the value or the place first, it is that
//! task that went on, and the woken one finds the channel as a waiter would and parks
//! again. In a replay a waiter may wait for its turn too, so each accepted operation wakes
//! every waiter, and each tries again.
//!
//! A `select` that waits (plan 095, `tasks::Here::select`) has a node of its own in the
//! list of each channel of its arms (`park_arm`), marked as an arm's (`WaitNode::is_arm`).
//! This file treats it as any waiter's node: an operation takes it out and gives it to
//! the caller with the nodes it woke (`Woken`). The caller claims the select through the
//! node (`tasks::Run::wake_list`), after it let the channel's lock go, and the first
//! claim wakes the select's task, which performs every operation itself, as any task
//! does. So an operation of an arm that is not taken never happens, no thread holds two
//! channels' locks, and `attempt` is the code it was before `select`: the one test a
//! `send` or a `receive` pays is in the caller, at each waiter it wakes. The task that
//! selected takes its nodes out before it goes on (`remove_arm`). A node that was not in
//! its list any more was taken out by an operation, as the one waiter that operation
//! woke: unless the select then performs that arm, it wakes the next waiter of that
//! channel in its place (`pass_on`). So the wakeup a channel gave a select is never
//! lost, whichever arm the select took and whichever event claimed it first, and a
//! select that got no wakeup from a channel wakes nobody there.

use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use crate::lock::{Guard, Lock};
use crate::tasks::TaskId;
use crate::value::{Value, WaitNode};

/// The id of a channel: the task that made it, and how many channels that task made
/// before it, plus one. It depends only on the program, not on timing.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ChannelId {
    pub maker: TaskId,
    pub k: u32,
}

impl std::fmt::Display for ChannelId {
    /// `2.1#3`: the third channel task 2.1 made; `#1` for the entry's first.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}#{}", self.maker, self.k)
    }
}

impl ChannelId {
    /// The id that `text` writes (`Display`), or `None`.
    pub fn parse(text: &str) -> Option<ChannelId> {
        let (maker, k) = text.rsplit_once('#')?;
        let digits = !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()) && !k.starts_with('0');
        let k: u32 = k.parse().ok().filter(|_| digits)?;
        Some(ChannelId {
            maker: TaskId::parse(maker)?,
            k,
        })
    }
}

/// The kind of a channel operation, as a trace line names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Send,
    Receive,
    Close,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Send => "send",
            Kind::Receive => "receive",
            Kind::Close => "close",
        }
    }

    pub fn parse(text: &str) -> Option<Kind> {
        match text {
            "send" => Some(Kind::Send),
            "receive" => Some(Kind::Receive),
            "close" => Some(Kind::Close),
            _ => None,
        }
    }
}

/// When an operation may go on, in a replay: when the channel has accepted `n - 1`
/// operations of its order (the sends and the close for `Kind::Send` and `Kind::Close`,
/// the receives for `Kind::Receive`). `Never` for an operation the recorded run never
/// finished: it waited when the run stopped. That is a `send` or a `receive` that
/// waited there, or any operation, a `close` too, of a task that the recorded run
/// stopped before it came to the operation. When the recorded run stopped because every
/// task waited, the replay stops the same way; when it ended another way first (an
/// error, the step limit, an entry that returned `Err`, an end from outside), the
/// operation waits as a call that never ends does (`host::Begun::Never`,
/// `Host::ends_waits`). The channel does not tell the two apart, so that an operation
/// of a run that does not replay pays for no case more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    Any,
    At(u64),
    Never,
}

/// An operation, with the value of a send.
#[derive(Debug)]
pub enum Op {
    Send(Value),
    Receive,
    Close,
}

impl Op {
    pub fn kind(&self) -> Kind {
        match self {
            Op::Send(_) => Kind::Send,
            Op::Receive => Kind::Receive,
            Op::Close => Kind::Close,
        }
    }
}

/// What an operation that went on did: its number in the channel's order, and the value
/// a receive got.
#[derive(Debug)]
pub struct Done {
    pub n: u64,
    pub received: Option<Value>,
}

/// The run-time errors of the operations.
pub const SEND_CLOSED: &str = "send to a closed channel";
pub const CLOSE_CLOSED: &str = "close of a channel that is closed";

/// How an attempt ended.
#[derive(Debug)]
pub enum Attempt {
    /// It went on.
    Done(Done),
    /// It stopped with a run-time error (`SEND_CLOSED`, `CLOSE_CLOSED`); `n` is the place
    /// the next operation of its order would have.
    Failed(&'static str, u64),
    /// It cannot go on yet: the caller waits and tries again. The operation comes back.
    Waits(Op),
    /// In a replay: the operation would go on, but with another number than the one the
    /// trace has (`Turn::At`).
    Diverged { n: u64 },
}

/// The waiters an operation woke: a list linked through the nodes' `next`, which the
/// caller puts on the run queue (`tasks::Run::wake_list`). Null when it woke none.
#[must_use = "the stack runs woken go back on the run queue"]
pub struct Woken(pub *mut WaitNode);

/// A live buffered operation can finish without waking any task.
/// Otherwise the scheduler handles the result and all waiters as usual.
pub(crate) enum Buffered {
    Done(Option<Value>),
    General(Attempt, Woken),
}

/// A list of waiters, first in first out.
struct Waiters {
    head: *mut WaitNode,
    tail: *mut WaitNode,
}

impl Waiters {
    const fn new() -> Waiters {
        Waiters {
            head: std::ptr::null_mut(),
            tail: std::ptr::null_mut(),
        }
    }

    fn is_empty(&self) -> bool {
        self.head.is_null()
    }

    /// Links `node` last.
    ///
    /// # Safety
    ///
    /// `node` is in no list and stays alive until it is unlinked; the caller holds the
    /// channel's lock.
    unsafe fn push(&mut self, node: *mut WaitNode) {
        // SAFETY: as the caller guarantees; `tail`, when set, is a node of this list.
        unsafe {
            WaitNode::set_next(node, std::ptr::null_mut());
            if self.tail.is_null() {
                self.head = node;
            } else {
                WaitNode::set_next(self.tail, node);
            }
        }
        self.tail = node;
    }

    /// The first waiter can complete its operation here only if it opted
    /// in before it linked its node. An arm or a timed wait must retry.
    fn exchange(&mut self, op: &mut Op) -> Option<*mut WaitNode> {
        let node = self.head;
        if node.is_null() {
            return None;
        }
        // SAFETY: the head is linked under this channel's lock. No task
        // accesses its exchange slot until the node is unlinked and woken.
        let peer = unsafe { (*node).exchange.as_mut() }?;
        debug_assert!(matches!(
            (&*op, &*peer),
            (Op::Send(_), Op::Receive) | (Op::Receive, Op::Send(_))
        ));
        std::mem::swap(op, peer);
        Some(self.pop())
    }

    /// Unlinks the first node, alone: its `next` is null.
    fn pop(&mut self) -> *mut WaitNode {
        let node = self.head;
        if !node.is_null() {
            // SAFETY: the node is in this list, which the caller's lock guards.
            unsafe {
                self.head = WaitNode::next(node);
                WaitNode::set_next(node, std::ptr::null_mut());
            }
            if self.head.is_null() {
                self.tail = std::ptr::null_mut();
            }
        }
        node
    }

    /// Unlinks every node: the list's first node, linked to the next as before.
    fn take(&mut self) -> *mut WaitNode {
        let head = self.head;
        *self = Waiters::new();
        head
    }

    /// The node of the list at address `addr`, or null: the pointer the list holds,
    /// which may be read, for a caller that has only the address (a timer's,
    /// `ChannelData::expired`). An address is compared and never made into a pointer.
    fn find(&self, addr: usize) -> *mut WaitNode {
        let mut at = self.head;
        while !at.is_null() {
            if at.addr() == addr {
                return at;
            }
            // SAFETY: `at` is a node of this list, which the caller's lock guards.
            at = unsafe { WaitNode::next(at) };
        }
        std::ptr::null_mut()
    }

    /// Unlinks `node` if it is in the list.
    fn remove(&mut self, node: *mut WaitNode) -> bool {
        let mut prev: *mut WaitNode = std::ptr::null_mut();
        let mut at = self.head;
        while !at.is_null() {
            // SAFETY: `at` is a node of this list, which the caller's lock guards.
            let next = unsafe { WaitNode::next(at) };
            if at == node {
                if prev.is_null() {
                    self.head = next;
                } else {
                    // SAFETY: as above, for `prev`.
                    unsafe { WaitNode::set_next(prev, next) };
                }
                if self.tail == at {
                    self.tail = prev;
                }
                // SAFETY: as above. Through the list's own pointer, not the caller's.
                unsafe { WaitNode::set_next(at, std::ptr::null_mut()) };
                return true;
            }
            prev = at;
            at = next;
        }
        false
    }
}

/// Joins list `b` after list `a`, both linked through `next` and taken from their lists.
fn join(a: *mut WaitNode, b: *mut WaitNode) -> *mut WaitNode {
    if a.is_null() {
        return b;
    }
    let mut last = a;
    // SAFETY: the caller took both lists, so no other thread reads or writes their nodes.
    unsafe {
        loop {
            let next = WaitNode::next(last);
            if next.is_null() {
                break;
            }
            last = next;
        }
        WaitNode::set_next(last, b);
    }
    a
}

/// Joins two `Woken` lists taken from channels (`Selecting::link`).
pub(crate) fn join_woken(a: Woken, b: Woken) -> Woken {
    Woken(join(a.0, b.0))
}

// The first pending message lives in the channel. Choose a queue
// only when a second message arrives, even for very large capacities.
// Like lists, queues keep integers, floats and booleans in flat storage.
enum Buffer {
    Single(Option<Value>),
    Integers(VecDeque<i64>),
    Floats(VecDeque<f64>),
    Bools(VecDeque<bool>),
    Values(VecDeque<Value>),
}

impl Buffer {
    fn len(&self) -> usize {
        match self {
            Self::Single(slot) => usize::from(slot.is_some()),
            Self::Integers(q) => q.len(),
            Self::Floats(q) => q.len(),
            Self::Bools(q) => q.len(),
            Self::Values(q) => q.len(),
        }
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn push_back(&mut self, value: Value) {
        match (self, value) {
            (Self::Single(slot @ None), v) => *slot = Some(v),
            (Self::Integers(q), Value::Int(n)) => q.push_back(n),
            (Self::Floats(q), Value::F64(n)) => q.push_back(n),
            (Self::Bools(q), Value::Bool(b)) => q.push_back(b),
            (Self::Values(q), v) => q.push_back(v),
            (buffer, v) => buffer.promote(v),
        }
    }

    #[cold]
    fn promote(&mut self, value: Value) {
        *self = if let Self::Single(slot) = self {
            match (slot.take().unwrap(), value) {
                (Value::Int(a), Value::Int(b)) => Self::Integers([a, b].into()),
                (Value::F64(a), Value::F64(b)) => Self::Floats([a, b].into()),
                (Value::Bool(a), Value::Bool(b)) => Self::Bools([a, b].into()),
                (a, b) => Self::Values([a, b].into()),
            }
        } else {
            // The low-level API also accepts mixed values. Preserve FIFO
            // order even if the ring has wrapped around.
            let mut values = VecDeque::with_capacity(self.len() + 1);
            while let Some(v) = self.pop_front() {
                values.push_back(v);
            }
            values.push_back(value);
            Self::Values(values)
        };
    }

    fn pop_front(&mut self) -> Option<Value> {
        match self {
            Self::Single(slot) => slot.take(),
            Self::Integers(q) => q.pop_front().map(Value::Int),
            Self::Floats(q) => q.pop_front().map(Value::F64),
            Self::Bools(q) => q.pop_front().map(Value::Bool),
            Self::Values(q) => q.pop_front(),
        }
    }

    /// The messages stored as `Value`s, in order. Flat storage gives none.
    fn values(&self) -> impl Iterator<Item = &Value> {
        let (single, queue) = match self {
            Self::Single(slot) => (slot.as_ref(), None),
            Self::Values(q) => (None, Some(q)),
            Self::Integers(_) | Self::Floats(_) | Self::Bools(_) => (None, None),
        };
        single.into_iter().chain(queue.into_iter().flatten())
    }
}

/// What the lock guards.
struct State {
    values: Buffer,
    closed: bool,
    /// Sends accepted, and the close.
    sends: u64,
    /// Receives answered, `None` included.
    receives: u64,
    senders: Waiters,
    receivers: Waiters,
}

// SAFETY: the lists hold the nodes of suspended stack runs, which no thread reads or
// writes while they are in a list but the one that holds the channel's lock; the values
// are `Send`.
unsafe impl Send for State {}

impl State {
    /// The counter of `kind`'s order.
    fn counter(&self, kind: Kind) -> u64 {
        match kind {
            Kind::Send | Kind::Close => self.sends,
            Kind::Receive => self.receives,
        }
    }

    /// Whether an operation of `kind` at `turn` could go on now, to a result or to its
    /// error.
    fn can_go(&self, kind: Kind, turn: Turn, capacity: usize) -> bool {
        let turn_came = match turn {
            Turn::Any => true,
            Turn::At(n) => self.counter(kind) + 1 >= n,
            Turn::Never => false,
        };
        turn_came
            && match kind {
                Kind::Send => {
                    self.closed
                        || if capacity == 0 {
                            self.values.is_empty() && !self.receivers.is_empty()
                        } else {
                            self.values.len() < capacity
                        }
                }
                Kind::Receive => self.closed || !self.values.is_empty(),
                Kind::Close => true,
            }
    }
}

// A full or empty channel can briefly have only one waiter while a group
// of producers and consumers is still active. Forget that group after 32
// consecutive parks without another waiter on the same side. This keeps a
// channel with a single producer and consumer off the backoff path.
const BACKLOG_PARKS: u8 = 32;

// One pause on a lock miss lets the current worker make several transfers
// before the lock moves to another core. In the shared channel tests this
// used less CPU than repeated spins or several shorter sleeps. The OS can
// resume the worker later than requested. Avoid millisecond sleeps on Windows.
const BACKOFF: std::time::Duration = std::time::Duration::from_micros(64);

/// A channel's allocation.
pub struct ChannelData {
    id: ChannelId,
    capacity: usize,
    /// Held for a few dozen instructions by each operation: a lock that spins before it
    /// sleeps (`crate::lock`).
    state: Lock<State>,
    /// How many solo parks until we forget a queue of readers or writers.
    /// This is only a scheduling hint. The lock still guards all channel data.
    backlog: AtomicU8,
    /// Set once when the first container value is sent on this channel and its weak handle
    /// is registered with `Run::cycles`.
    registered: AtomicBool,
}

/// A weak reference to a channel's `ChannelData`, held by `crate::cycle::Cycles`.
#[derive(Clone)]
pub(crate) struct WeakChannel(Weak<ChannelData>);

impl WeakChannel {
    pub(crate) fn upgrade(&self) -> Option<Channel> {
        self.0.upgrade().map(|arc| Channel(ManuallyDrop::new(arc)))
    }

    pub(crate) fn strong_count(&self) -> usize {
        self.0.strong_count()
    }
}

/// Lock guard held by `crate::cycle::Cycles` over an idle (zero-waiter) candidate channel.
pub(crate) struct ChannelCycleGuard<'a>(Guard<'a, State>);

impl ChannelCycleGuard<'_> {
    /// The queued values that can hold a handle. A queue of integers, floats or
    /// booleans gives none.
    pub(crate) fn values(&self) -> impl Iterator<Item = &Value> {
        self.0.values.values()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.values.is_empty()
    }

    pub(crate) fn drain_values(&mut self, out: &mut Vec<Value>) {
        out.extend(std::iter::from_fn(|| self.0.values.pop_front()));
    }
}

/// A channel: a counted handle to its `ChannelData`. A copy is another handle to the same
/// channel. In a `ManuallyDrop`, as `Task`'s, so that its drop gives the values it holds
/// to the bounded drop of `value.rs`.
#[derive(Clone)]
pub struct Channel(pub(crate) ManuallyDrop<Arc<ChannelData>>);

// SAFETY: `into_raw` gives up the channel's reference as the data pointer of its `Arc`,
// aligned to 8 (`ChannelData` holds a `usize`), and `from_raw` takes that reference back.
unsafe impl crate::handle::Opaque for Channel {
    const KIND: usize = crate::handle::KIND_CHANNEL;
    #[inline(always)]
    fn into_raw(self) -> *const () {
        let p = Arc::as_ptr(&self.0).cast();
        std::mem::forget(self);
        p
    }
    #[inline(always)]
    unsafe fn from_raw(p: *const ()) -> Channel {
        // SAFETY: `p` came from `into_raw`, which kept the reference.
        Channel(ManuallyDrop::new(unsafe { Arc::from_raw(p.cast()) }))
    }
}

impl std::fmt::Debug for Channel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Channel({}, {})", self.0.id, self.0.capacity)
    }
}

/// Locks `m`. A panic while the lock was held left what it guards whole: each change is a
/// few writes that cannot panic between them, so the guard comes back.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The error of `channel` with a negative capacity.
pub fn bad_capacity(capacity: i64) -> String {
    format!("a channel needs a capacity of at least 0, not {capacity}")
}

impl Channel {
    /// A new, empty, open channel with room for `capacity` values (0 makes an unbuffered
    /// rendezvous channel whose sends wait until a receiver is waiting).
    pub fn new(id: ChannelId, capacity: usize) -> Channel {
        Channel(ManuallyDrop::new(Arc::new(ChannelData {
            id,
            capacity,
            backlog: AtomicU8::new(0),
            state: Lock::new(State {
                values: Buffer::Single(None),
                closed: false,
                sends: 0,
                receives: 0,
                senders: Waiters::new(),
                receivers: Waiters::new(),
            }),
            registered: AtomicBool::new(false),
        })))
    }

    pub(crate) fn downgrade(&self) -> WeakChannel {
        WeakChannel(Arc::downgrade(&self.0))
    }

    pub(crate) fn weak_count(&self) -> usize {
        Arc::weak_count(&self.0)
    }

    /// Marks this channel as registered with the cycle collector; returns `true` only once.
    #[inline]
    pub(crate) fn mark_registered(&self) -> bool {
        !self.0.registered.load(Ordering::Relaxed)
            && !self.0.registered.swap(true, Ordering::AcqRel)
    }

    /// Tries to lock the channel without blocking for cycle collection. Returns `None` if
    /// another thread currently holds the lock or if any task is parked waiting on it.
    pub(crate) fn try_lock_for_cycle(&self) -> Option<ChannelCycleGuard<'_>> {
        let guard = self.0.state.try_lock()?;
        if !guard.senders.is_empty() || !guard.receivers.is_empty() {
            return None;
        }
        Some(ChannelCycleGuard(guard))
    }

    pub fn id(&self) -> &ChannelId {
        &self.0.id
    }

    pub fn capacity(&self) -> usize {
        self.0.capacity
    }

    /// How many handles the channel has, for the tests that count references.
    pub fn count(&self) -> usize {
        Arc::strong_count(&self.0)
    }

    pub fn as_ptr(&self) -> *const u8 {
        Arc::as_ptr(&self.0).cast()
    }

    fn lock(&self) -> Guard<'_, State> {
        self.0.state.lock()
    }

    /// Tries `op` once, under the lock, at `turn`, and wakes the waiters it lets go on.
    /// `ordered` says the run replays (every operation has a turn), so that every waiter
    /// is woken to check its turn.
    #[inline]
    pub fn attempt(&self, op: Op, turn: Turn, ordered: bool) -> (Attempt, Woken) {
        self.attempt_with_backoff(op, turn, ordered, false)
    }

    #[cold]
    fn contended(&self, kind: Kind, backoff: bool) {
        // Give a worker that is draining the backlog a short turn before
        // competing for the same cache line. Hold no lock during the wait.
        if cfg!(unix)
            && backoff
            && kind != Kind::Close
            && self.0.backlog.load(Ordering::Relaxed) != 0
        {
            std::thread::sleep(BACKOFF);
        }
    }

    /// Finish a live buffered transfer here when it needs no wakeup.
    /// All other operations follow the ordinary rules under the same
    /// lock. The caller handles any wakeup after we release the lock.
    #[inline]
    pub(crate) fn buffered(&self, op: Op) -> Buffered {
        let capacity = self.0.capacity;
        debug_assert!(capacity > 0);
        let mut s = self.0.state.lock_with(|| self.contended(op.kind(), true));
        match op {
            Op::Send(v) if !s.closed && s.receivers.is_empty() && s.values.len() < capacity => {
                s.values.push_back(v);
                s.sends += 1;
                Buffered::Done(None)
            }
            // A close leaves the queued messages available to readers.
            Op::Receive if s.senders.is_empty() && !s.values.is_empty() => {
                s.receives += 1;
                Buffered::Done(s.values.pop_front())
            }
            _ => {
                let (attempt, wake) = Self::finish_attempt(&mut s, capacity, op, Turn::Any, false);
                Buffered::General(attempt, wake)
            }
        }
    }

    #[inline]
    pub(crate) fn attempt_with_backoff(
        &self,
        op: Op,
        turn: Turn,
        ordered: bool,
        backoff: bool,
    ) -> (Attempt, Woken) {
        let mut s = self
            .0
            .state
            .lock_with(|| self.contended(op.kind(), backoff));
        Self::finish_attempt(&mut s, self.0.capacity, op, turn, ordered)
    }

    fn finish_attempt(
        s: &mut State,
        capacity: usize,
        mut op: Op,
        turn: Turn,
        ordered: bool,
    ) -> (Attempt, Woken) {
        let kind = op.kind();
        // An empty channel can deliver directly to a waiting reader. For
        // a full buffer, take the oldest value and use the space it frees
        // for the first waiting writer. Both operations commit under this lock.
        if !ordered && turn == Turn::Any && !s.closed {
            let matched = match kind {
                Kind::Send if !s.receivers.is_empty() && s.values.is_empty() => {
                    s.receivers.exchange(&mut op)
                }
                Kind::Receive if !s.senders.is_empty() && s.values.len() == capacity => {
                    s.senders.exchange(&mut op)
                }
                _ => None,
            };
            if let Some(node) = matched {
                s.sends += 1;
                s.receives += 1;
                let (n, received) = match op {
                    Op::Send(value) if capacity > 0 => {
                        let oldest = s.values.pop_front();
                        s.values.push_back(value);
                        (s.receives, oldest)
                    }
                    Op::Send(value) => (s.receives, Some(value)),
                    Op::Receive => (s.sends, None),
                    Op::Close => unreachable!(),
                };
                return (Attempt::Done(Done { n, received }), Woken(node));
            }
        }
        if !s.can_go(kind, turn, capacity) {
            return (Attempt::Waits(op), Woken(std::ptr::null_mut()));
        }
        let n = s.counter(kind) + 1;
        let fails = match kind {
            Kind::Send | Kind::Close => s.closed,
            Kind::Receive => false,
        };
        if fails {
            let message = match kind {
                Kind::Send => SEND_CLOSED,
                _ => CLOSE_CLOSED,
            };
            return (Attempt::Failed(message, n), Woken(std::ptr::null_mut()));
        }
        if let Turn::At(at) = turn
            && at != n
        {
            return (Attempt::Diverged { n }, Woken(std::ptr::null_mut()));
        }
        let (received, woken) = match op {
            Op::Send(v) => {
                s.values.push_back(v);
                s.sends = n;
                (None, s.receivers.pop())
            }
            Op::Receive => {
                let v = s.values.pop_front();
                s.receives = n;
                // A value taken makes a place; `None` makes none. On an unbuffered channel
                // (`capacity == 0`), wake the next sender only if another receiver is already
                // waiting to take the handoff.
                let woken = match v {
                    Some(_) if capacity > 0 || !s.receivers.is_empty() => s.senders.pop(),
                    _ => std::ptr::null_mut(),
                };
                (v, woken)
            }
            Op::Close => {
                s.closed = true;
                s.sends = n;
                let senders = s.senders.take();
                (None, join(senders, s.receivers.take()))
            }
        };
        let woken = match ordered {
            // In a replay each waiter may wait for its turn: each one checks.
            true => join(woken, join(s.senders.take(), s.receivers.take())),
            false => woken,
        };
        (Attempt::Done(Done { n, received }), Woken(woken))
    }

    /// Links `node`, the node of a stack run suspended in an operation of `kind` at
    /// `turn`, in the list of its kind, unless the operation can go on now. Returns
    /// `(linked, woken)`: `linked` is false when it can go on at once (the caller puts
    /// the stack run back on the queue), and on an unbuffered channel (`capacity == 0`),
    /// parking a receiver wakes a waiting sender (or all waiting senders in a replay) so
    /// the rendezvous handoff proceeds.
    ///
    /// # Safety
    ///
    /// `node` is the node of a suspended stack run in no list, which stays alive until it
    /// is unlinked (`attempt` or `remove`).
    pub unsafe fn park(&self, node: *mut WaitNode, kind: Kind, turn: Turn) -> (bool, Woken) {
        let mut s = self.lock();
        if s.can_go(kind, turn, self.0.capacity) {
            return (false, Woken(std::ptr::null_mut()));
        }
        // Only parkers write this hint, under the channel lock. Readers
        // outside the lock may see an old hint. It only affects scheduling.
        let same_side = match kind {
            Kind::Send | Kind::Close => !s.senders.is_empty(),
            Kind::Receive => !s.receivers.is_empty(),
        };
        // Other workers read this byte on a lock miss. Avoid writing it
        // again when successive waiters keep the same backlog.
        let left = self.0.backlog.load(Ordering::Relaxed);
        let next = if same_side {
            BACKLOG_PARKS
        } else {
            left.saturating_sub(1)
        };
        if next != left {
            self.0.backlog.store(next, Ordering::Relaxed);
        }
        // SAFETY: as the caller guarantees; the lock is held.
        let woken = unsafe {
            match kind {
                Kind::Send | Kind::Close => {
                    s.senders.push(node);
                    std::ptr::null_mut()
                }
                Kind::Receive => {
                    s.receivers.push(node);
                    if self.0.capacity == 0 && s.values.is_empty() {
                        if turn == Turn::Any {
                            s.senders.pop()
                        } else {
                            s.senders.take()
                        }
                    } else {
                        std::ptr::null_mut()
                    }
                }
            }
        };
        (true, Woken(woken))
    }

    /// `park` for a `receive_within` (plan 094), whose timer of the poller is `timer`:
    /// links `node` in the list of receivers, unless a value is there, the channel is
    /// closed, or the timer is gone (its time came, or a stop ended it, before this
    /// park: nothing would wake the task for it). Returns `(linked, woken)`.
    ///
    /// # Safety
    ///
    /// As for `park`.
    pub unsafe fn park_timed(
        &self,
        node: *mut WaitNode,
        timer: crate::poller::TimerId,
    ) -> (bool, Woken) {
        let mut s = self.lock();
        if s.can_go(Kind::Receive, Turn::Any, self.0.capacity) || !crate::poller::is_set(timer) {
            return (false, Woken(std::ptr::null_mut()));
        }
        // SAFETY: as the caller guarantees; the lock is held.
        unsafe { s.receivers.push(node) };
        let woken = if self.0.capacity == 0 && s.values.is_empty() {
            s.senders.pop()
        } else {
            std::ptr::null_mut()
        };
        (true, Woken(woken))
    }

    /// Links `node`, the node of an arm of a `select` that waits for an operation of
    /// `kind` (`tasks::ArmNode`), in the list of its kind, unless the operation can go on
    /// now. Returns `(linked, woken)`.
    ///
    /// # Safety
    ///
    /// `node` is an arm's node in no list, which stays alive until the thread that
    /// unlinks it is done with it: the caller of an operation of the channel, which
    /// claims its select, or of `remove_arm`.
    pub unsafe fn park_arm(&self, node: *mut WaitNode, kind: Kind) -> (bool, Woken) {
        // SAFETY: as the caller guarantees.
        unsafe { self.park(node, kind, Turn::Any) }
    }

    /// Unlinks `node`, the node of an arm of a `select` that waited for an operation of
    /// `kind`, when it is in the list of its kind: whether it was. When it was not, an
    /// operation took it out as the waiter to wake, and its caller holds it until it
    /// claimed the select or found it claimed: the select got a wakeup of this channel,
    /// which it passes on unless it performs the arm (`pass_on`).
    pub fn remove_arm(&self, node: *mut WaitNode, kind: Kind) -> bool {
        let mut s = self.lock();
        match kind {
            Kind::Send | Kind::Close => s.senders.remove(node),
            Kind::Receive => s.receivers.remove(node),
        }
    }

    /// Wakes the first waiter for an operation of `kind` when such an operation can go on
    /// now (`Woken`), for a `select` that an operation of this channel woke and that took
    /// another arm, or none: the wakeup goes to the next waiter in its place. A waiter
    /// woken for nothing tries its operation and waits again.
    ///
    /// A select whose node was still in the list got no wakeup from this channel and
    /// passes none on: each operation that makes room or brings a value wakes one waiter,
    /// so the waiters behind the select have theirs.
    pub fn pass_on(&self, kind: Kind) -> Woken {
        let mut s = self.lock();
        if !s.can_go(kind, Turn::Any, self.0.capacity) {
            return Woken(std::ptr::null_mut());
        }
        Woken(match kind {
            Kind::Send | Kind::Close => s.senders.pop(),
            Kind::Receive => s.receivers.pop(),
        })
    }

    /// How many nodes are in the channel's lists: the tasks that wait in an operation,
    /// and the arms of the `select`s that wait.
    #[cfg(test)]
    pub(crate) fn waiters(&self) -> usize {
        let s = self.lock();
        let count = |w: &Waiters| {
            let (mut n, mut at) = (0, w.head);
            while !at.is_null() {
                n += 1;
                // SAFETY: `at` is a node of this list, which the lock guards.
                at = unsafe { WaitNode::next(at) };
            }
            n
        };
        count(&s.senders) + count(&s.receivers)
    }

    /// The channel as the target of a timer of the poller (`ChannelData::expired`).
    pub fn expires(&self) -> Arc<dyn crate::poller::Expires> {
        let data: Arc<ChannelData> = Arc::clone(&self.0);
        data
    }

    /// Unlinks `node` when it is in one of the lists, for a run that stops: true when it
    /// was, and the caller now holds its stack run.
    pub fn remove(&self, node: *mut WaitNode) -> bool {
        let mut s = self.lock();
        s.senders.remove(node) || s.receivers.remove(node)
    }

    /// Gives up this handle. When it was the last, moves each value the channel holds
    /// into `each`, in order, and frees the channel.
    pub(crate) fn release_each(self, mut each: impl FnMut(Value)) {
        let mut this = ManuallyDrop::new(self);
        // SAFETY: `this` is never dropped, so `Channel::drop` does not run for it, and its
        // handle is taken once here and not used again.
        let arc = unsafe { ManuallyDrop::take(&mut this.0) };
        if let Some(data) = Arc::into_inner(arc) {
            let s = data.state.into_inner();
            // A waiter holds the channel, so none is left when it is freed.
            debug_assert!(
                s.senders.is_empty() && s.receivers.is_empty(),
                "a channel is freed while stack runs wait for it"
            );
            let mut values = s.values;
            while let Some(v) = values.pop_front() {
                each(v);
            }
        }
    }
}

impl crate::poller::Expires for ChannelData {
    /// The time of a `receive_within` ended, whose task's stack run has the node at
    /// address `node`: when the node is in the list of receivers, it is taken out and
    /// its task woken as timed out. When it is not, a send or a close took it out first,
    /// or it was never linked, and this does nothing. The address is only compared, and
    /// what is read is the node the list holds (`Waiters::find`): a pointer made from
    /// the address would be one to memory that may be freed. A node that is in the
    /// list may wait there for something else by now, when the poller took this timer
    /// out as the task went on: it is taken out only when it waits with this timer
    /// (`tasks::waits_with`), which the node of an arm of a `select` never does: the
    /// stack run of the timer may be gone, and an arm's node at its address. The comment
    /// of `tasks::Here::receive_within` has the states.
    fn expired(&self, timer: crate::poller::TimerId, node: usize, _: u64) {
        let mut s = self.state.lock();
        let node = s.receivers.find(node);
        // SAFETY: this thread holds the channel's lock and found the node in the list,
        // so its stack run is parked here, or it is the node of an arm that waits here.
        if !node.is_null() && unsafe { crate::tasks::waits_with(node, timer) } {
            s.receivers.remove(node);
            // SAFETY: this thread holds the channel's lock and took the node out of the
            // list, so its stack run is parked and its run lives.
            unsafe { crate::tasks::wake_timed_out(node) };
        }
    }
}

impl Drop for Channel {
    /// Out of line, so that the drop of a `Value`, which every value of another kind
    /// takes too, does not grow by the drop of a channel.
    #[inline(never)]
    fn drop(&mut self) {
        // SAFETY: `drop` runs once, and `self.0` is not used after it.
        let arc = unsafe { ManuallyDrop::take(&mut self.0) };
        let this = Channel(ManuallyDrop::new(arc));
        crate::value::drop_contents(|below| this.release_each(|v| below.drop(v)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(k: u32) -> ChannelId {
        ChannelId {
            maker: TaskId::root().child(2),
            k,
        }
    }

    fn done(a: Attempt) -> Done {
        match a {
            Attempt::Done(d) => d,
            other => panic!("the operation did not go on: {other:?}"),
        }
    }

    /// The nodes of a list of woken waiters, by address.
    fn nodes(w: Woken) -> Vec<usize> {
        let mut out = Vec::new();
        let mut node = w.0;
        while !node.is_null() {
            out.push(node.addr());
            // SAFETY: the test took the list and owns its nodes.
            node = unsafe { WaitNode::next(node) };
        }
        out
    }

    #[test]
    fn an_id_is_written_as_its_maker_and_number_and_read_back() {
        assert_eq!(id(3).to_string(), "2#3");
        assert_eq!(ChannelId::parse("2#3"), Some(id(3)));
        let root = ChannelId {
            maker: TaskId::root(),
            k: 1,
        };
        assert_eq!(root.to_string(), "#1");
        assert_eq!(ChannelId::parse("#1"), Some(root));
        for bad in ["", "#", "#0", "1", "1#", "1#01", "x#1", "1.#2"] {
            assert_eq!(ChannelId::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn idle_channels_have_no_queue_allocation_and_single_messages_stay_inline() {
        for capacity in [0, 1, 64, usize::MAX] {
            let c = Channel::new(id(1), capacity);
            assert!(matches!(c.lock().values, Buffer::Single(None)));
            if capacity != 0 {
                assert!(matches!(
                    c.buffered(Op::Send(Value::Int(42))),
                    Buffered::Done(None)
                ));
                assert!(matches!(
                    c.lock().values,
                    Buffer::Single(Some(Value::Int(42)))
                ));
                assert!(matches!(
                    c.buffered(Op::Receive),
                    Buffered::Done(Some(Value::Int(42)))
                ));
                assert!(matches!(c.lock().values, Buffer::Single(None)));
            }
        }
    }

    #[test]
    fn flat_queues_preserve_bits_and_promote_in_fifo_order_after_wraparound() {
        let mut values = Buffer::Single(None);
        for i in 0..8 {
            values.push_back(Value::Int(i));
        }
        assert!(matches!(values, Buffer::Integers(_)));
        for i in 0..5 {
            assert_eq!(values.pop_front(), Some(Value::Int(i)));
            values.push_back(Value::Int(i + 8));
        }
        values.push_back(Value::text("end"));
        assert!(matches!(values, Buffer::Values(_)));
        for i in 5..13 {
            assert_eq!(values.pop_front(), Some(Value::Int(i)));
        }
        assert_eq!(values.pop_front(), Some(Value::text("end")));
        assert!(values.is_empty());

        let mut floats = Buffer::Single(None);
        let bits = [
            (-0.0_f64).to_bits(),
            0x7ff8_0000_0000_00ab,
            f64::INFINITY.to_bits(),
        ];
        for n in bits {
            floats.push_back(Value::F64(f64::from_bits(n)));
        }
        assert!(matches!(floats, Buffer::Floats(_)));
        for n in bits {
            assert_eq!(floats.pop_front().unwrap().as_f64().to_bits(), n);
        }

        let mut flags = Buffer::Single(None);
        flags.push_back(Value::Bool(false));
        flags.push_back(Value::Bool(true));
        assert!(matches!(flags, Buffer::Bools(_)));
        assert_eq!(flags.pop_front(), Some(Value::Bool(false)));
        assert_eq!(flags.pop_front(), Some(Value::Bool(true)));
    }

    #[test]
    fn buffered_transfers_keep_the_operation_numbers_and_drain_after_close() {
        let c = Channel::new(id(1), 2);
        for i in [i64::MIN, i64::MAX] {
            assert!(matches!(
                c.buffered(Op::Send(Value::Int(i))),
                Buffered::Done(None)
            ));
        }
        assert!(matches!(c.buffered(Op::Send(Value::Int(3))),
            Buffered::General(Attempt::Waits(Op::Send(Value::Int(3))), w) if w.0.is_null()));
        assert_eq!(done(c.attempt(Op::Close, Turn::At(3), true).0).n, 3);
        assert!(matches!(c.buffered(Op::Send(Value::Int(4))),
            Buffered::General(Attempt::Failed(SEND_CLOSED, 4), w) if w.0.is_null()));
        for expected in [i64::MIN, i64::MAX] {
            assert!(
                matches!(c.buffered(Op::Receive), Buffered::Done(Some(Value::Int(n))) if n == expected)
            );
        }
        let drained = done(c.attempt(Op::Receive, Turn::At(3), true).0);
        assert_eq!(drained.n, 3);
        assert!(drained.received.is_none());
    }

    #[test]
    fn values_come_out_in_the_order_they_went_in_and_a_full_channel_makes_a_send_wait() {
        let c = Channel::new(id(1), 2);
        for (i, v) in [10, 11].into_iter().enumerate() {
            let (a, w) = c.attempt(Op::Send(Value::Int(v)), Turn::Any, false);
            assert_eq!(done(a).n, i as u64 + 1);
            assert!(nodes(w).is_empty());
        }
        let (a, _) = c.attempt(Op::Send(Value::Int(12)), Turn::Any, false);
        let Attempt::Waits(Op::Send(Value::Int(12))) = a else {
            panic!("a send to a full channel waits, with its value: {a:?}");
        };
        let (a, _) = c.attempt(Op::Receive, Turn::Any, false);
        let d = done(a);
        assert_eq!((d.n, d.received), (1, Some(Value::Int(10))));
        let (a, _) = c.attempt(Op::Send(Value::Int(12)), Turn::Any, false);
        assert_eq!(done(a).n, 3);
        let got: Vec<i64> = (0..2)
            .map(|_| {
                done(c.attempt(Op::Receive, Turn::Any, false).0)
                    .received
                    .unwrap()
                    .as_int()
            })
            .collect();
        assert_eq!(got, [11, 12]);
        let (a, _) = c.attempt(Op::Receive, Turn::Any, false);
        assert!(matches!(a, Attempt::Waits(Op::Receive)), "{a:?}");
    }

    #[test]
    fn a_close_lets_the_values_out_then_gives_none_and_refuses_a_send_and_a_second_close() {
        let c = Channel::new(id(1), 4);
        let _ = done(c.attempt(Op::Send(Value::text("a")), Turn::Any, false).0);
        assert_eq!(done(c.attempt(Op::Close, Turn::Any, false).0).n, 2);
        let (a, _) = c.attempt(Op::Send(Value::text("b")), Turn::Any, false);
        assert!(matches!(a, Attempt::Failed(SEND_CLOSED, 3)), "{a:?}");
        let (a, _) = c.attempt(Op::Close, Turn::Any, false);
        assert!(matches!(a, Attempt::Failed(CLOSE_CLOSED, 3)), "{a:?}");
        let first = done(c.attempt(Op::Receive, Turn::Any, false).0);
        assert_eq!(first.received, Some(Value::text("a")));
        for n in 2..5 {
            let d = done(c.attempt(Op::Receive, Turn::Any, false).0);
            assert_eq!((d.n, d.received), (n, None));
        }
    }

    #[test]
    fn a_send_wakes_the_first_receiver_a_receive_the_first_sender_and_a_close_every_waiter() {
        let c = Channel::new(id(1), 1);
        let mut own: Vec<Box<WaitNode>> = (0..5).map(|_| Box::default()).collect();
        let p: Vec<*mut WaitNode> = own.iter_mut().map(|b| &mut **b as *mut WaitNode).collect();
        // Two receivers wait on the empty channel; a third finds it can go on later.
        // SAFETY: the nodes live in `own` until the end of the test, each in one list.
        unsafe {
            assert!(c.park(p[0], Kind::Receive, Turn::Any).0);
            assert!(c.park(p[1], Kind::Receive, Turn::Any).0);
        }
        let (a, w) = c.attempt(Op::Send(Value::Int(1)), Turn::Any, false);
        let _ = done(a);
        assert_eq!(nodes(w), [p[0].addr()]);
        // The channel is full: a sender can park, and one that would find room cannot.
        // SAFETY: as above.
        unsafe {
            assert!(
                !c.park(p[0], Kind::Receive, Turn::Any).0,
                "a value is there"
            );
            assert!(c.park(p[2], Kind::Send, Turn::Any).0);
            assert!(c.park(p[3], Kind::Send, Turn::Any).0);
        }
        let (a, w) = c.attempt(Op::Receive, Turn::Any, false);
        assert_eq!(done(a).received, Some(Value::Int(1)));
        assert_eq!(nodes(w), [p[2].addr()]);
        assert!(c.remove(p[3]));
        assert!(!c.remove(p[3]));
        // SAFETY: as above.
        unsafe {
            assert!(c.park(p[3], Kind::Receive, Turn::Any).0);
        }
        // The close wakes the senders first, then the receivers.
        let (a, w) = c.attempt(Op::Close, Turn::Any, false);
        let _ = done(a);
        assert_eq!(nodes(w), [p[1].addr(), p[3].addr()]);
        drop(own);
    }

    #[test]
    fn in_a_replay_each_operation_waits_for_its_turn_and_a_wrong_number_diverges() {
        let c = Channel::new(id(1), 4);
        let (a, _) = c.attempt(Op::Send(Value::Int(2)), Turn::At(2), true);
        assert!(
            matches!(a, Attempt::Waits(_)),
            "send #2 waits for send #1: {a:?}"
        );
        let mut node = WaitNode::default();
        let p = &mut node as *mut WaitNode;
        // SAFETY: the node lives until the end of the test.
        unsafe { assert!(c.park(p, Kind::Send, Turn::At(2)).0) };
        let (a, w) = c.attempt(Op::Send(Value::Int(1)), Turn::At(1), true);
        assert_eq!(done(a).n, 1);
        assert_eq!(nodes(w), [p.addr()], "a replay wakes every waiter");
        assert_eq!(
            done(c.attempt(Op::Send(Value::Int(2)), Turn::At(2), true).0).n,
            2
        );
        let (a, _) = c.attempt(Op::Receive, Turn::At(1), true);
        assert_eq!(done(a).received, Some(Value::Int(1)));
        let (a, _) = c.attempt(Op::Receive, Turn::At(1), true);
        assert!(matches!(a, Attempt::Diverged { n: 2 }), "{a:?}");
        // A value is there and room is left: an operation whose turn never comes waits.
        let (a, _) = c.attempt(Op::Receive, Turn::Never, true);
        assert!(matches!(a, Attempt::Waits(_)), "{a:?}");
        let (a, _) = c.attempt(Op::Send(Value::Int(3)), Turn::Never, true);
        assert!(matches!(a, Attempt::Waits(_)), "{a:?}");
    }

    #[test]
    fn a_channel_dropped_with_values_in_it_frees_them() {
        let c = Channel::new(id(1), 8);
        let held = Value::Record(crate::value::Fields::from(vec![Value::text("x")]));
        for _ in 0..3 {
            let _ = done(c.attempt(Op::Send(held.clone()), Turn::Any, false).0);
        }
        let copy = c.clone();
        drop(c);
        assert_eq!(held.count(), Some(4));
        drop(copy);
        assert_eq!(held.count(), Some(1));
    }

    #[test]
    fn senders_and_receivers_on_several_threads_pass_every_value_once_and_a_close_ends_them() {
        // Threads that find the channel full or empty try again: what a woken stack run
        // does. Miri checks the lock and the values under it.
        let n = if cfg!(miri) { 50 } else { 20_000 };
        let c = Channel::new(id(1), 3);
        let total = std::thread::scope(|s| {
            let senders: Vec<_> = (0..2)
                .map(|t| {
                    let c = c.clone();
                    s.spawn(move || {
                        for i in 0..n {
                            let mut op = Op::Send(Value::Int(t * n + i));
                            loop {
                                match c.attempt(op, Turn::Any, false).0 {
                                    Attempt::Done(_) => break,
                                    Attempt::Waits(back) => op = back,
                                    other => panic!("{other:?}"),
                                }
                                std::thread::yield_now();
                            }
                        }
                    })
                })
                .collect();
            let receivers: Vec<_> = (0..2)
                .map(|_| {
                    let c = c.clone();
                    s.spawn(move || {
                        let mut sum = 0;
                        loop {
                            match c.attempt(Op::Receive, Turn::Any, false).0 {
                                Attempt::Done(Done {
                                    received: Some(v), ..
                                }) => sum += v.as_int(),
                                Attempt::Done(Done { received: None, .. }) => return sum,
                                Attempt::Waits(_) => std::thread::yield_now(),
                                other => panic!("{other:?}"),
                            }
                        }
                    })
                })
                .collect();
            for t in senders {
                t.join().unwrap();
            }
            let _ = done(c.attempt(Op::Close, Turn::Any, false).0);
            receivers
                .into_iter()
                .map(|t| t.join().unwrap())
                .sum::<i64>()
        });
        assert_eq!(total, (0..2 * n).sum::<i64>());
    }

    #[test]
    fn live_rendezvous_moves_an_owned_value_once_in_either_direction() {
        let c = Channel::new(id(1), 0);
        let mut receiver = WaitNode::default();
        receiver.exchange = Some(Op::Receive);
        let r = &raw mut receiver;
        // SAFETY: the node lives here. Only the channel uses it until the send unlinks it.
        unsafe { assert!(c.park(r, Kind::Receive, Turn::Any).0) };
        let (sent, woken) = c.attempt(Op::Send(Value::text("first")), Turn::Any, false);
        assert_eq!(done(sent).n, 1);
        assert_eq!(nodes(woken), [r.addr()]);
        assert!(matches!(receiver.exchange.take(), Some(Op::Send(v)) if v == Value::text("first")));
        assert!(matches!(
            c.attempt(Op::Receive, Turn::Any, false).0,
            Attempt::Waits(_)
        ));

        let mut sender = WaitNode::default();
        sender.exchange = Some(Op::Send(Value::text("second")));
        let p = &raw mut sender;
        // SAFETY: the node lives here until the receive takes it from the channel.
        unsafe { assert!(c.park(p, Kind::Send, Turn::Any).0) };
        let (received, woken) = c.attempt(Op::Receive, Turn::Any, false);
        let d = done(received);
        assert_eq!(d.n, 2);
        assert_eq!(d.received, Some(Value::text("second")));
        assert_eq!(nodes(woken), [p.addr()]);
        assert!(matches!(sender.exchange.take(), Some(Op::Receive)));
        assert_eq!(done(c.attempt(Op::Close, Turn::Any, false).0).n, 3);
        assert_eq!(
            done(c.attempt(Op::Receive, Turn::Any, false).0).received,
            None
        );
    }

    #[test]
    fn a_backlog_needs_two_waiters_on_the_same_side_and_expires_after_solo_parks() {
        for kind in [Kind::Send, Kind::Receive] {
            let c = Channel::new(id(1), 1);
            if kind == Kind::Send {
                done(c.attempt(Op::Send(Value::Int(1)), Turn::Any, false).0);
            }
            let mut a = WaitNode::default();
            let mut b = WaitNode::default();
            let first = &raw mut a;
            let second = &raw mut b;
            // SAFETY: both nodes live here and stay linked only until removal below.
            unsafe {
                assert!(c.park(first, kind, Turn::Any).0);
                assert_eq!(c.0.backlog.load(Ordering::Relaxed), 0);
                assert!(c.park(second, kind, Turn::Any).0);
            }
            assert_eq!(c.0.backlog.load(Ordering::Relaxed), BACKLOG_PARKS);
            assert!(c.remove(first));
            assert!(c.remove(second));
            for left in (0..BACKLOG_PARKS).rev() {
                // SAFETY: remove unlinks the local node before the next iteration.
                unsafe { assert!(c.park(first, kind, Turn::Any).0) };
                assert!(c.remove(first));
                assert_eq!(c.0.backlog.load(Ordering::Relaxed), left);
            }
        }
    }

    #[test]
    fn a_waiting_reader_keeps_its_message_when_a_buffer_fills_and_closes() {
        let c = Channel::new(id(1), 1);
        let mut reader = WaitNode::default();
        reader.exchange = Some(Op::Receive);
        let p = &raw mut reader;
        // SAFETY: the node lives here until the first send unlinks it.
        unsafe { assert!(c.park(p, Kind::Receive, Turn::Any).0) };
        let (sent, wake) = c.attempt(Op::Send(Value::Int(1)), Turn::Any, false);
        assert_eq!(done(sent).n, 1);
        assert_eq!(nodes(wake), [p.addr()]);
        assert_eq!(
            done(c.attempt(Op::Send(Value::Int(2)), Turn::Any, false).0).n,
            2
        );
        assert_eq!(done(c.attempt(Op::Close, Turn::Any, false).0).n, 3);
        let next = done(c.attempt(Op::Receive, Turn::Any, false).0);
        assert_eq!(next.n, 2);
        assert_eq!(next.received, Some(Value::Int(2)));
        assert!(matches!(
            reader.exchange.take(),
            Some(Op::Send(Value::Int(1)))
        ));
    }

    #[test]
    fn a_live_receive_refills_a_full_buffer_in_order_until_close() {
        for capacity in [1, 3] {
            let c = Channel::new(id(1), capacity);
            for i in 0..capacity {
                let (sent, wake) = c.attempt(Op::Send(Value::Int(i as i64)), Turn::Any, false);
                assert_eq!(done(sent).n, i as u64 + 1);
                assert!(nodes(wake).is_empty());
            }
            let mut first = WaitNode::default();
            first.exchange = Some(Op::Send(Value::text("last")));
            let mut second = WaitNode::default();
            second.exchange = Some(Op::Send(Value::text("rejected")));
            let a = &raw mut first;
            let b = &raw mut second;
            // SAFETY: both nodes live here. Only the channel uses them until
            // the receive unlinks the first and the close unlinks the second.
            unsafe {
                assert!(c.park(a, Kind::Send, Turn::Any).0);
                assert!(c.park(b, Kind::Send, Turn::Any).0);
            }
            let (read, wake) = c.attempt(Op::Receive, Turn::Any, false);
            assert_eq!(done(read).received, Some(Value::Int(0)));
            assert_eq!(nodes(wake), [a.addr()]);
            assert!(matches!(first.exchange.take(), Some(Op::Receive)));
            let (closed, wake) = c.attempt(Op::Close, Turn::Any, false);
            assert_eq!(done(closed).n, capacity as u64 + 2);
            assert_eq!(nodes(wake), [b.addr()]);
            assert!(
                matches!(second.exchange.take(), Some(Op::Send(v)) if v == Value::text("rejected"))
            );
            for i in 1..capacity {
                let (read, _) = c.attempt(Op::Receive, Turn::Any, false);
                assert_eq!(done(read).received, Some(Value::Int(i as i64)));
            }
            let last = done(c.attempt(Op::Receive, Turn::Any, false).0);
            assert_eq!(last.received, Some(Value::text("last")));
            assert_eq!(last.n, capacity as u64 + 1);
            assert_eq!(
                done(c.attempt(Op::Receive, Turn::Any, false).0).received,
                None
            );
        }
    }

    #[test]
    fn a_live_rendezvous_respects_earlier_waiters_and_values_in_transit() {
        let c = Channel::new(id(1), 0);
        let mut first = WaitNode::of_arm();
        let mut second = WaitNode::default();
        second.exchange = Some(Op::Receive);
        let arm = &raw mut first;
        let reader = &raw mut second;
        // SAFETY: both nodes live here and stay linked only until the sends below.
        unsafe {
            assert!(c.park_arm(arm, Kind::Receive).0);
            assert!(c.park(reader, Kind::Receive, Turn::Any).0);
        }
        let (sent, wake) = c.attempt(Op::Send(Value::Int(1)), Turn::Any, false);
        assert_eq!(done(sent).n, 1);
        assert_eq!(nodes(wake), [arm.addr()]);
        let (pending, wake) = c.attempt(Op::Send(Value::Int(2)), Turn::Any, false);
        assert!(matches!(pending, Attempt::Waits(_)));
        assert!(nodes(wake).is_empty());
        let (received, wake) = c.attempt(Op::Receive, Turn::Any, false);
        assert_eq!(done(received).received, Some(Value::Int(1)));
        assert!(nodes(wake).is_empty());
        let (sent, wake) = c.attempt(Op::Send(Value::Int(2)), Turn::Any, false);
        assert_eq!(done(sent).n, 2);
        assert_eq!(nodes(wake), [reader.addr()]);
        let (_, wake) = c.attempt(Op::Close, Turn::Any, false);
        assert!(nodes(wake).is_empty());
        assert!(matches!(
            second.exchange.take(),
            Some(Op::Send(Value::Int(2)))
        ));
    }

    #[test]
    fn unbuffered_channel_rendezvous_blocks_without_receiver_and_wakes_sender_on_receive_park() {
        let c = Channel::new(id(1), 0);
        let mut own: Vec<Box<WaitNode>> = (0..4).map(|_| Box::default()).collect();
        let p: Vec<*mut WaitNode> = own.iter_mut().map(|b| &mut **b as *mut WaitNode).collect();

        // Send waits when no receiver is parked.
        let (a, w) = c.attempt(Op::Send(Value::Int(7)), Turn::Any, false);
        assert!(matches!(a, Attempt::Waits(Op::Send(Value::Int(7)))));
        assert!(nodes(w).is_empty());

        // Sender parks; then receiver parks and wakes the waiting sender.
        // SAFETY: the nodes live in `own` until the end of the test.
        unsafe {
            let (linked, w) = c.park(p[0], Kind::Send, Turn::Any);
            assert!(linked);
            assert!(nodes(w).is_empty());
            let (linked, w) = c.park(p[1], Kind::Receive, Turn::Any);
            assert!(linked);
            assert_eq!(nodes(w), [p[0].addr()]);
        }

        // Now the woken sender succeeds and wakes the parked receiver.
        let (a, w) = c.attempt(Op::Send(Value::Int(7)), Turn::Any, false);
        assert_eq!(done(a).n, 1);
        assert_eq!(nodes(w), [p[1].addr()]);

        // A second send while the handoff slot is full must wait.
        let (a, _) = c.attempt(Op::Send(Value::Int(8)), Turn::Any, false);
        assert!(matches!(a, Attempt::Waits(Op::Send(Value::Int(8)))));

        // Receiver drains the handoff value; with no second receiver parked, no sender is woken.
        let (a, w) = c.attempt(Op::Receive, Turn::Any, false);
        assert_eq!(done(a).received, Some(Value::Int(7)));
        assert!(nodes(w).is_empty());

        // Replay: parking a receiver wakes all waiting senders so the one with Turn::At(n) proceeds.
        // SAFETY: as above.
        unsafe {
            assert!(c.park(p[2], Kind::Send, Turn::At(3)).0);
            assert!(c.park(p[3], Kind::Send, Turn::At(2)).0);
            let (linked, w) = c.park(p[1], Kind::Receive, Turn::At(2));
            assert!(linked);
            assert_eq!(nodes(w), [p[2].addr(), p[3].addr()]);
        }
        assert!(c.remove(p[1]));
        drop(own);
    }
}

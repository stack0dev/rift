//! What a run shares between its tasks, and what each task of a run keeps on its thread.
//!
//! A run has one `Run`: its host behind one lock, its budget of steps, and, on more than
//! one thread, the queue of tasks that have not started and the threads that run them.
//! Each thread that runs a task has a `Here`, which the interpreters and machine code
//! reach through `Effects`: the effects of the task, the id of the task that runs, the
//! steps it takes from the budget, and the tasks it spawns and waits for.
//!
//! Every task has an id (`TaskId`): the entry's is empty, and the `k`-th spawn made by a
//! task with id `p` has id `p.k` (`1`, `2`, `2.1`). Ids depend only on the program.
//!
//! A `spawn` puts a `Job` in a task that has not finished and on the queue
//! (`Effects::spawn_job`), on every thread count. A `wait` for a task whose job has not
//! started takes the job and runs it on the waiting thread, nested in the task that
//! waits; a `wait` for a task that runs elsewhere suspends the waiting task's stack run
//! (`Effects::wait_running`, `StackRun`) until the task finishes or the run stops, and the
//! thread runs other work. A channel operation that cannot go on suspends its task the
//! same way (`Effects::channel_wait`, `crate::channel`). A job that nobody takes for a
//! `wait` is run by a thread with no other work. On one thread (`Run::tasks` is 1) the
//! queue is the entry's `Here`'s own, and the thread that called the run takes its jobs
//! oldest first after the entry returns (`Here::next_queued`); no thread is started, and
//! until a task waits in a channel operation no `wait` finds a task that runs elsewhere.
//! When one does, the run moves to stack runs on the same thread (`Here::suspend`,
//! `Run::start_scheduler`), in one order fixed by the program. On more threads the jobs
//! go on the run's queue (`Pool`) for the threads of the pool.
//!
//! A run with a step limit has one atomic budget. Without a limit each worker
//! counts steps in `Ready::steps`. Workers then skip the shared budget and the
//! checks for tasks waiting on that budget. A task takes steps in chunks
//! of `CHUNK` and counts them where it runs (machine code in `x20`, the interpreters in
//! their counters), so counting a step costs what it cost before the budget was shared.
//! When a chunk is used up, the task takes the next (`Effects::take_steps`), and when the
//! task ends or blocks it gives back what it did not count (`Effects::give_back`). So
//! `Run::counted` is every step of every task, counted once.
//!
//! A task that finds the budget empty does not stop the run while another task holds
//! steps it has not counted: those may be all the run needs. It waits until steps come
//! back, or until every task that holds steps waits too (`Holders`). Then the run is over
//! its limit, and the task stops it with the step limit error.
//!
//! Stopping: the run stops when it is over its limit, a runtime function or the host
//! panicked, or the host ended (`Host::ended`). A run-time error does not stop the run,
//! not even the entry's: every job spawned runs to its end first. One flag says so
//! (`Run::stopping`). A task sees it when it takes steps, before each effect, and when it
//! would block in a `wait`, and stops there through its own stop path. Jobs not started
//! are dropped with their arguments. The first task that made the run stop is its cause
//! (`Cause`): its error, or its panic, is the run's.
//!
//! The pool's schedule (plan 083). A channel operation, a park, and a wake take no lock of
//! the pool (`Run::pool`), which guards only the queue of jobs, the list of stack runs that
//! live, and the spare stack runs, and is taken when a job is spawned or taken, a stack
//! run starts or finishes, and a thread sleeps for work:
//!
//! - Each thread of the pool has a queue of ready stack runs (`Run::queues`, each behind
//!   a `crate::lock::Lock`), first in first out. A stack run that a task wakes goes on the
//!   queue of the thread that runs the task (`StackRun::thread`), and the first stack run
//!   a channel operation wakes stays with the thread (`Here::ready_next`,
//!   `StackRun::handoff`), with no lock taken. A thread takes from its own queue first,
//!   then from the others' (it steals), then a job. A thread that finds no work looks for
//!   it a short while (`Run::spin`; at most `SPINNERS` threads at once), then sleeps on
//!   `Run::work`; a thread that puts a stack run on a queue wakes one that sleeps when none
//!   spins.
//! - Each worker tracks the stack runs it parked for cancellation (`Ready::parked`).
//!   A worker that resumes a stack run removes the entry on the original worker.
//!   The task or channel also keeps a list of its waiters. `running` counts the
//!   threads that run work and the stack runs on the queues. When it falls to 0 with no job queued, the run is settled
//!   (`Run::settle_locked`): every stack run that lives is parked. Then a stop wakes each
//!   of them to leave through its stop path, and otherwise every task waits and none can
//!   go on (`every_task_waits`). So a stop wakes the parked stack runs once the tasks that
//!   run have stopped, not at once.
//! - On one thread the order is as before: the one queue, first in first out, then the
//!   oldest job; no thread steals or spins, and a run that never waits uses none of this.
//!
//! Slow effects (plan 085, `crate::host::SLOW`): the host begins and ends each effect
//! under its lock, and a slow one waits for the world without it. Once the run overlaps
//! (`Run::overlaps`), a task on a stack run that makes one is suspended while a thread for
//! blocking calls (`crate::blocking`) performs it (`Flight`); the end makes the task ready
//! at the end of a queue, as a channel operation does. A flight counts as work in
//! `running`, so the run never settles while one is in flight, and a stop abandons each.
//!
//! Time (plan 094, `crate::poller`): `sleep_ms` suspends its task as a flight with no
//! call, which its timer ends (`Here::sleep_until`). A task that waits for a time counts
//! in `running` as a task on a socket does (`SOCKET`): it can go on, so the run does not
//! report that every task waits, and it is no work, so the run can tell that nothing but
//! such tasks is left (`Run::only_sockets`). A stop ends every timer of the run at once
//! (`poller::expire_owned`).
//!
//! `select` (plan 095, `Effects::select`, `Selecting`): a task that waits for the first
//! of several channels, tasks, and a time is suspended as any task that waits, with a
//! node of its own in the list of each of them. The first event claims the select with
//! one atomic step and puts the task on a queue; the task then tries its arms again
//! itself, so the operation of an arm that is not taken never happens. A `send`, a
//! `receive`, and the end of a task pay one test for it at each waiter they wake.

use std::any::Any;
use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU64, AtomicUsize, Ordering, fence};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use crate::blocking;
use crate::channel::{self, Attempt, Channel, ChannelId, Kind, Op, Turn, Woken};
use crate::check::SymbolId;
use crate::host::{
    ArmOf, AtCount, Begun, Cancel, Counting, Early, Host, Perform, ReplayCancel, SelectTurn, Slow,
    Sockets, Spawns, Stop, TaskStop, TimedReceive, Took,
};
use crate::lock::Lock;
use crate::native::{Stack, StackArena, restore_stack_bytes, save_stack_bytes, switch};
use crate::net::{self, Dir, Io, Socket, SocketId, SocketWait, WeakSocket};
use crate::observe::Seen;
use crate::poller::{self, Expires, TimerId};
use crate::span::Span;
use crate::tir::run::View;
use crate::value::{Outcome, Task, Value, WaitNode};
use crate::vm::{SelectArms, Trap, Waiting, Waits};

/// The id of a task: the numbers of the spawns from the entry to the task, each counted
/// from 1 among the spawns of the task that made it. The entry's id is empty.
///
/// An id is its last number and a shared handle of its parent's id, so the id of a task
/// spawned at depth `d` costs one allocation, not `d` numbers: a chain of tasks that each
/// spawn the next holds memory in proportion to its length.
#[derive(Clone, Default)]
pub struct TaskId(Option<Arc<IdNode>>);

struct IdNode {
    parent: TaskId,
    k: u32,
    depth: u32,
}

impl TaskId {
    /// The id of the entry.
    pub fn root() -> TaskId {
        TaskId::default()
    }

    pub fn is_root(&self) -> bool {
        self.0.is_none()
    }

    /// How many numbers the id has: 0 for the entry.
    pub fn depth(&self) -> u32 {
        self.0.as_ref().map_or(0, |n| n.depth)
    }

    /// The id of the `k`-th spawn of this task.
    pub fn child(&self, k: u32) -> TaskId {
        let depth = self.0.as_ref().map_or(0, |n| n.depth) + 1;
        TaskId(Some(Arc::new(IdNode {
            parent: self.clone(),
            k,
            depth,
        })))
    }

    /// Whether `self` is `other` or an ancestor of `other` (`2` contains `2`, `2.1`, `2.1.3`).
    pub fn contains(&self, other: &TaskId) -> bool {
        let d = self.depth();
        if other.depth() < d {
            return false;
        }
        let mut cur = other;
        while cur.depth() > d {
            let Some(n) = &cur.0 else {
                return false;
            };
            cur = &n.parent;
        }
        cur == self
    }
}

/// Runtime subtree handle for cancellation and liveness tracking (`cancel<T>`), backed
/// directly by `Task` (`TaskData`) so `spawn` makes zero extra heap allocations and
/// `TaskId` has no interior mutability as a `HashMap`/`BTreeMap`/`HashSet` key.
#[derive(Clone, Default)]
pub struct TaskTree(Option<Task>);

impl PartialEq for TaskTree {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) => a.ptr_eq(b),
            _ => false,
        }
    }
}

impl Eq for TaskTree {}

impl std::fmt::Debug for TaskTree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TaskTree({})", self.id())
    }
}

impl TaskTree {
    /// The root entry's subtree handle.
    pub fn root() -> TaskTree {
        TaskTree(None)
    }

    /// The subtree handle of a spawned `Task`.
    pub fn of(task: Task) -> TaskTree {
        TaskTree(Some(task))
    }

    pub fn into_task(self) -> Option<Task> {
        self.0
    }

    /// Reconstructs the `TaskId` lazily from the spawn-tree chain (used only in `cancel`
    /// and replay, never on the hot `spawn`/`wait`/`finish` path).
    pub fn id(&self) -> TaskId {
        let mut parts = Vec::new();
        let mut cur = self.0.as_ref();
        while let Some(t) = cur {
            parts.push(t.task_k());
            cur = t.task_parent();
        }
        parts.reverse();
        TaskId::from_parts(&parts)
    }

    /// Whether `self` is `other` or an ancestor of `other`.
    pub(crate) fn contains(&self, other: &TaskTree) -> bool {
        let Some(root) = &self.0 else {
            return true;
        };
        other.0.as_ref().is_some_and(|t| root.contains(t))
    }

    /// Marks this task's subtree as cancelled.
    pub(crate) fn mark_cancelled(&self) {
        if let Some(t) = &self.0 {
            t.mark_cancelled();
        }
    }

    /// Whether this task or any ancestor has been marked cancelled.
    pub(crate) fn is_cancelled(&self) -> bool {
        self.0.as_ref().is_some_and(Task::is_cancelled)
    }

    /// Active tasks remaining in this subtree (0 iff this task and every descendant have
    /// finished and released their resources).
    pub(crate) fn live(&self) -> usize {
        self.0.as_ref().map_or(0, Task::live)
    }

    /// Decrements this task's `live` count upon finishing and propagates up to parents
    /// whose subtree count reaches 0.
    #[cfg(test)]
    pub(crate) fn release_live(&self) -> Vec<TaskTree> {
        self.0
            .as_ref()
            .map(|t| t.release_live().into_iter().map(TaskTree::of).collect())
            .unwrap_or_default()
    }
}

impl TaskId {
    /// The numbers of the id, the first spawn's first.
    pub fn parts(&self) -> Vec<u32> {
        let mut parts = Vec::with_capacity(self.0.as_ref().map_or(0, |n| n.depth as usize));
        let mut at = self;
        while let Some(n) = &at.0 {
            parts.push(n.k);
            at = &n.parent;
        }
        parts.reverse();
        parts
    }

    fn from_parts(parts: &[u32]) -> TaskId {
        parts.iter().fold(TaskId::root(), |id, &k| id.child(k))
    }

    /// The id that `text` writes (`Display`): numbers from 1 joined by `.`, or the empty
    /// text for the entry. `None` for any other text.
    pub fn parse(text: &str) -> Option<TaskId> {
        if text.is_empty() {
            return Some(TaskId::root());
        }
        let parts: Option<Vec<u32>> = (text.split('.'))
            .map(|p| {
                let digits = !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
                let n: u32 = p.parse().ok().filter(|_| digits)?;
                (n > 0 && !p.starts_with('0')).then_some(n)
            })
            .collect();
        Some(TaskId::from_parts(&parts?))
    }
}

impl Drop for TaskId {
    /// Gives up the chain of parents one by one, so a deep id does not drop by recursion.
    fn drop(&mut self) {
        let mut next = self.0.take();
        while let Some(node) = next {
            next = match Arc::into_inner(node) {
                Some(mut n) => n.parent.0.take(),
                None => None,
            };
        }
    }
}

impl PartialEq for TaskId {
    fn eq(&self, other: &TaskId) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                Arc::ptr_eq(a, b) || (a.depth == b.depth && self.parts() == other.parts())
            }
            _ => false,
        }
    }
}

impl Eq for TaskId {}

impl std::hash::Hash for TaskId {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.parts().hash(state);
    }
}

impl PartialOrd for TaskId {
    fn partial_cmp(&self, other: &TaskId) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for TaskId {
    fn cmp(&self, other: &TaskId) -> std::cmp::Ordering {
        self.parts().cmp(&other.parts())
    }
}

impl std::fmt::Debug for TaskId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TaskId({self})")
    }
}

impl std::fmt::Display for TaskId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, k) in self.parts().iter().enumerate() {
            if i > 0 {
                f.write_str(".")?;
            }
            write!(f, "{k}")?;
        }
        Ok(())
    }
}

/// The call of a task that has not started: what a thread needs to run it. Everything in
/// it is owned: a `spawn` takes its arguments.
#[derive(Debug)]
pub struct Job {
    /// The function the `spawn` calls.
    pub func: SymbolId,
    /// One value per parameter; a number is boxed.
    pub args: Vec<Value>,
    pub id: JobId,
    /// How deep the call starts, as the mode counts nested calls: one deeper than the
    /// `spawn`, wherever the job runs.
    pub depth: usize,
    /// The function and the position of the `spawn`: the line of the spawn in the call
    /// stack of the task's error.
    pub spawn: (SymbolId, Span),
    /// For the typed interpreter: the view the `spawn` ran in and the callee's code there,
    /// so that a `wait` in the same view runs the call in its own frames.
    pub code: Option<JobCode>,
}

/// The id of a job's task: the `k`-th spawn of `parent`, carrying a weak back-reference
/// to its `TaskData` (`WeakTask`) so `spawn` makes zero extra allocations and a pending
/// job creates no strong cycle with its own `Task`.
#[derive(Clone, Debug)]
pub struct JobId {
    pub parent: TaskId,
    pub k: u32,
    pub tree: Option<crate::value::WeakTask>,
}

impl JobId {
    pub fn id(&self) -> TaskId {
        self.parent.child(self.k)
    }

    pub fn tree(&self) -> TaskTree {
        self.tree
            .as_ref()
            .and_then(crate::value::WeakTask::upgrade)
            .map(TaskTree::of)
            .unwrap_or_else(TaskTree::root)
    }
}

/// The code of a job's callee in a view of the typed interpreter (`tir::run::View`),
/// which the job keeps.
pub struct JobCode {
    pub view: Arc<View>,
    pub index: u32,
}

impl std::fmt::Debug for JobCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "JobCode({:p}, {})", Arc::as_ptr(&self.view), self.index)
    }
}

/// What the interpreters and machine code ask of the run for the task that runs on this
/// thread: its effects, which go to the run's host with the task's id, its steps, and the
/// tasks it spawns and waits for.
pub trait Effects {
    /// Performs one effect of the task that runs. An `Err` stops the program with that
    /// message. A slow effect may suspend the task while it waits for the world
    /// (`Flight`), in every mode: it first calls `unused`, which gives the steps the task
    /// took and did not count, as the mode keeps them, and leaves it none, and the task
    /// holds no steps until it goes on.
    fn effect(
        &mut self,
        name: &str,
        args: &[Value],
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Value, String>;

    /// Performs a C FFI call for the task that runs (`Host::begin_ffi`).
    fn ffi_call(
        &mut self,
        effect_name: &str,
        spec: &crate::ffi::CallSpec,
        args: &[Value],
    ) -> Result<Value, String> {
        let _ = spec;
        self.effect(effect_name, args, &mut || 0)
    }

    /// Whether the run is over: the host can perform no more effects (`Host::ended`), or
    /// the run is stopping. The error that stops a task then stops the run: a task does
    /// not hold it.
    fn ended(&self) -> bool;

    /// The lowest usable byte (above the guard page) of the stack this task runs on, when
    /// it runs on a `StackRun`'s own stack (`Plan 090 Step 2`). `None` on a thread's own
    /// stack (`HomeRun` or no stack runs).
    fn stack_low(&self) -> Option<usize> {
        None
    }

    /// Records a conservative low stack pointer on this task's `StackRun` slot while
    /// machine code executes on a separate fallback `RunStack` (`RunOn::Stack`), so slot
    /// eviction knows which bytes `[foreign_sp .. top)` of the slot are live. Returns the
    /// previous value to restore on exit.
    fn swap_foreign_sp(&self, _sp: u64) -> u64 {
        0
    }

    /// Called when the entry returns: the host's `finish`.
    fn finish(&mut self) -> Result<(), String>;

    /// The next chunk of steps for the task that runs, at least 1, after it counted every
    /// step it took. `Err` with the step limit error when the run is over its limit or
    /// stopping.
    fn take_steps(&mut self) -> Result<u64, String>;

    /// Gives back `steps` that the task took and did not count.
    fn give_back(&mut self, steps: u64);

    /// A `spawn` of `func` with `args`, whose call starts at `depth`, at `spawn`: the
    /// task, which has not started, and is on the run's queue.
    fn spawn_job(
        &mut self,
        func: SymbolId,
        args: Vec<Value>,
        depth: usize,
        spawn: (SymbolId, Span),
        code: Option<JobCode>,
    ) -> Task;

    /// The job of task `id` starts on this thread: until `leave_job`, the task's effects
    /// carry its id.
    fn enter_job(&mut self, id: JobId);

    /// The job that `enter_job` started ended.
    fn leave_job(&mut self);

    /// The job of `task`, for a `wait` that runs it on this thread, or `None` when another
    /// thread took it.
    fn take_job(&mut self, task: &Task) -> Option<Job>;

    /// Waits for `task`, whose job runs elsewhere, until it finishes. The task that waits
    /// holds no steps meanwhile: it gave them back. A task on a stack run of its own
    /// (`StackRun`) is suspended, and its thread runs other work meanwhile; without stack
    /// runs (a platform without stack switching) the thread blocks. `Err` when the run
    /// stopped first, or when the caller is to run the task's job itself (`nested_job`).
    fn wait_running(&mut self, task: &Task) -> Result<(), String>;

    /// After `wait_running` gave `Err`: the job of its task, when the caller is to run it
    /// here as it runs a job that `take_job` gave, but that the caller holds no steps
    /// (it gave them back before `wait_running`) and that the job gives back what it did
    /// not count before `leave_job`. `None` when the run stopped. Only a run that counts
    /// each task's own steps gives a job (`Counted`): there `take_job` gives none, so
    /// that no job runs on steps another task took.
    fn nested_job(&mut self) -> Option<Job> {
        None
    }

    /// Sets how the call of `task`, whose job ran on this thread, ended, and wakes the
    /// tasks that wait for it.
    fn finished(&mut self, task: &Task, outcome: Outcome);

    /// `channel<T>(capacity)`: a new channel, made by the task that runs. `Err` with the
    /// run-time error for a capacity below 1, or on a platform without stack switching.
    fn make_channel(&mut self, capacity: i64) -> Result<Channel, String>;

    /// Tries `op` on `c` once, without waiting. `Tried::Waits` when it cannot go on yet:
    /// the caller gives back the steps it took and did not count, then calls
    /// `channel_wait`.
    fn channel(&mut self, c: &Channel, op: Op) -> Tried;

    /// Waits until `pending`, which `channel` gave, goes on: the value a `receive` got,
    /// or `None`. The task that waits holds no steps meanwhile, and its stack run is
    /// suspended. `Err` with the run-time error of the operation, or when the run stopped
    /// first.
    fn channel_wait(&mut self, c: &Channel, pending: Pending) -> Result<Option<Value>, String>;

    /// `select` (plan 095): waits until one of `arms` can go on, the first in order when
    /// several can, performs the operation of that arm and of no other, and says which
    /// (`Chosen`). With `Last::Otherwise` it does not wait, and with `Last::After(ms)` it
    /// waits no longer than `ms` milliseconds; both give `Chosen::arm` as `arms.len()`.
    /// A `send` arm keeps its value unless its send went on. A `wait` arm is taken when
    /// its task finished: the caller reads the outcome. `at` is the function of the
    /// `select` and the span of each arm, the last one's after the others', for a host
    /// that observes. The task holds no steps while it waits: it first calls `unused`, as
    /// `effect` does. `Err` when the run stopped first, or a replay diverged.
    fn select(
        &mut self,
        arms: &mut [SelectArm<'_>],
        last: Last,
        at: (SymbolId, &[Span]),
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Chosen, String>;

    /// Whether the run's host observes what each task does (`Host::observes`). The
    /// interpreters and machine code tell it then where each effect and channel operation
    /// is and which task each `wait` got, through `observe`.
    fn observes(&self) -> bool {
        false
    }

    /// Whether the currently running task (or an ancestor) was cancelled (`cancel<T>`).
    fn task_cancelled(&self) -> bool {
        false
    }

    /// Cold-path check when `wait` observes `Outcome::Cancelled` without suspending:
    /// in replay (`Counted`), returns unexecuted steps via `unused` and synchronises
    /// `cancel_ready` before checking `task_cancelled`.
    fn is_cancelled_at(&mut self, _unused: &mut dyn FnMut() -> u64) -> bool {
        self.task_cancelled()
    }

    /// Checked right after `enter_job` before running a job's body: returns `true` when
    /// the job was cancelled before starting (or in replay with `BeforeStart`, after
    /// waiting for `cancel` to mark it cancelled).
    fn before_start_cancelled(&mut self) -> bool {
        false
    }

    /// `cancel<T>(task)`: cancels `task` and every task spawned under it, waits until all
    /// of them have ended and dropped their resources, and returns `task`'s `Outcome`.
    /// `Err` if the run stopped or the caller itself was cancelled (including self/ancestor
    /// cancellation).
    fn cancel_task(
        &mut self,
        _task: &Task,
        _unused: &mut dyn FnMut() -> u64,
    ) -> Result<Outcome, String> {
        Err(NO_STACK.into())
    }

    /// In a run whose host observes: the task that runs did `seen`.
    fn observe(&mut self, _seen: Seen<'_>) {}
}

/// How `Effects::channel` ended.
#[derive(Debug)]
pub enum Tried {
    /// It went on: the value a `receive` got, or `None` (also for `send` and `close`).
    Done(Option<Value>),
    /// It stopped with this run-time error.
    Failed(String),
    /// It waits: `Effects::channel_wait` goes on with it.
    Waits(Pending),
}

/// An operation that waits, with its turn in a replay.
#[derive(Debug)]
pub struct Pending {
    op: Op,
    turn: Turn,
}

/// An arm of a `select`, as the task that runs it holds it for `Effects::select`: the
/// channel, task, or socket read in place where the task keeps it, plus any `send` value
/// or socket read limit.
pub enum SelectArm<'a> {
    Receive(crate::handle::Ref<'a, Channel>),
    /// The value stays here unless the arm's send goes on.
    Send(crate::handle::Ref<'a, Channel>, Option<Value>),
    Wait(crate::handle::Ref<'a, Task>),
    /// `net_accept(listener)`: polls non-blocking accept on `Dir::Read`.
    /// `waited` holds the poller ticks snapshot from the last `Again` (`None` if busy).
    NetAccept {
        sock: crate::handle::Ref<'a, Socket>,
        waited: Option<u64>,
    },
    /// `net_read(conn, max)`: polls non-blocking TCP/Unix/TLS read.
    /// `waited` holds `(dir, ticks)` from the last `Again` / TLS `WantRead`/`WantWrite` (`None` if busy).
    NetRead {
        sock: crate::handle::Ref<'a, Socket>,
        max: i64,
        waited: Option<(Dir, u64)>,
    },
    /// `udp_recv(sock, max)`: polls non-blocking UDP receive on `Dir::Read`.
    /// `waited` holds the poller ticks snapshot from the last `Again` (`None` if busy).
    UdpRecv {
        sock: crate::handle::Ref<'a, Socket>,
        max: i64,
        waited: Option<u64>,
    },
}

impl SelectArm<'_> {
    /// Whether this arm waits on a socket descriptor.
    fn is_socket(&self) -> bool {
        matches!(
            self,
            SelectArm::NetAccept { .. } | SelectArm::NetRead { .. } | SelectArm::UdpRecv { .. }
        )
    }

    /// What a task that waits in the arm waits for.
    fn waits(&self) -> Waits {
        match self {
            SelectArm::Receive(_) => Waits::Receive,
            SelectArm::Send(..) => Waits::Send,
            SelectArm::Wait(_) => Waits::Wait,
            SelectArm::NetAccept { .. } => Waits::Net("net_accept"),
            SelectArm::NetRead { .. } => Waits::Net("net_read"),
            SelectArm::UdpRecv { .. } => Waits::Net("udp_recv"),
        }
    }
}

/// The arm of a `select` that is no operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Last {
    /// None: the `select` waits until an arm can go on.
    None,
    /// `after ms`: taken when no arm could go on within `ms` milliseconds.
    After(i64),
    /// `otherwise`: taken at once when no arm can go on.
    Otherwise,
}

/// What `Effects::select` took.
#[derive(Debug)]
pub struct Chosen {
    /// The arm, by its place among the arms given; their count for `after` and
    /// `otherwise`.
    pub arm: usize,
    /// What a `receive` arm got: a value, or `None` from a channel that is closed and
    /// empty. `None` for every other arm.
    pub received: Option<Value>,
    /// The arm is a `send` to a closed channel: the caller stops the program with
    /// `channel::SEND_CLOSED`.
    pub closed: bool,
}

/// The internal sentinel error returned to unwind a task that was cancelled by `cancel`.
/// User code cannot produce this string; `run_job` turns it into `Ran::Cancelled`.
pub const TASK_CANCELLED: &str = "\0task cancelled";

/// The error of `wait` (or a `select` `wait` arm) on a task that was stopped by `cancel`.
pub const WAITED_CANCELLED: &str = "waited for a task that was cancelled";

/// The error of a channel operation on a platform where a task cannot be suspended.
pub const NO_SWITCH: &str = "channels need stack switching, which this platform does not have yet";

/// The error of a `select` that must wait on a platform where a task cannot be suspended.
pub const NO_SELECT_SWITCH: &str =
    "select needs stack switching to wait, which this platform does not have yet";

/// The error of a wait in a task that runs on no stack run of its own: the system gave
/// no stack for it.
pub const NO_STACK: &str = "the system gave no stack for a task that waits";

/// The prelude's `sleep_ms`, which a run that performs its own calls of the network
/// performs too (`Here::sleep`).
pub const SLEEP_MS: &str = "sleep_ms";

/// The prelude's `receive_within`, which the run performs itself, with the channel
/// (`Here::receive_within`).
pub const RECEIVE_WITHIN: &str = "receive_within";

/// The error of the operation each waiting task is in when every task waits.
pub const EVERY_TASK_WAITS: &str = "every task is waiting";

/// The errors of a wait that the stop of the run ended: of a channel operation, a
/// `wait`, a `select`, and a call of the network; of a slow effect; and of a `sleep_ms`.
/// `Counted` tells by them that the stop ended the wait of a task, and not an error of
/// the call itself.
pub(crate) const STOPPED_WAITING: &str = "the run stopped while the task waited";
const STOPPED_IN_AN_EFFECT: &str = "the run stopped while the task waited for an effect";
const STOPPED_SLEEPING: &str = "the run stopped while the task slept";

/// The errors of a call that a stopping run did not start: of an effect, and of a channel
/// operation or a `select` in a run whose host orders channels.
const STOPPED_BEFORE_AN_EFFECT: &str = "the run stopped before this effect";
const STOPPED_BEFORE_AN_OPERATION: &str = "the run stopped before this operation";

/// Whether `message` is the error of a wait that the stop of the run ended.
fn stopped_a_wait(message: &str) -> bool {
    [
        EVERY_TASK_WAITS,
        STOPPED_WAITING,
        STOPPED_IN_AN_EFFECT,
        STOPPED_SLEEPING,
    ]
    .contains(&message)
}

/// Whether `message` is the error of a wait that did not end itself: the task was
/// cancelled, or the run stopped. Such a call has no result, so it has no line in a trace.
fn left_a_wait(message: &str) -> bool {
    message == TASK_CANCELLED || stopped_a_wait(message)
}

/// The steps a task takes from the budget at a time. Taking a chunk is one atomic
/// operation on the budget, once per 4,096 steps.
pub const CHUNK: u64 = 4096;

/// How many tasks hold steps of the run: they run, and may hold steps they have not
/// counted. Of those, how many wait for steps; a task that waits holds none.
///
/// Both are atomics, so that a task that starts or stops holding steps takes no lock.
///
/// The wakeup: a task that waits for steps counts itself in `waiting` and then looks at
/// the budget, and one that gives steps back or stops holding changes the budget or the
/// count and then looks at `waiting`, each with a fence between, so of the two one sees
/// the other; the one that sees a waiter takes `Run::steps_lock` to wake it, which the
/// waiter holds from before it counts itself until it waits.
///
/// Why `waiting == holding` and then an empty budget means the run is over: a task gives
/// back the steps it did not count before it stops holding (`give_back`, then `release`,
/// in `wait_running`, `channel_wait`, and the end of a job), so a waiter whose load of
/// `holding` sees the lower count acquires that `fetch_sub` and sees the steps given back
/// before it; `Run::take_steps` takes from the budget once more after the comparison, so
/// it finds them. With the budget then empty, every task that holds steps waits for steps
/// and holds none, and a task that holds none holds no steps it could give back: every
/// step the limit allows was counted.
///
/// A task that starts holding again (after a resume, or `job_here`) holds no steps yet
/// and takes them from the budget itself. It can do both between the waiter's comparison
/// and the waiter's last take: a task gave back steps and stopped holding, the waiter
/// read the counts equal, another task started to hold and took those steps, and the
/// waiter's take found the budget empty. The waiter then took the run as over while
/// that task held steps nobody had counted (plan 094: a run with a limit equal to its
/// steps stopped with 605 to 3,221 of its 4,062 steps counted, about once in 20,000
/// runs under load). So `holding` also counts its changes, in its high half
/// (`HOLD_CHANGE`), and the run is over only when the whole word is the same before
/// and after the take that found the budget empty: no task started or stopped to hold
/// between, so at that take every holder waited and held nothing. The reads are kept in
/// the order of the code by fences (`Run::take_steps`).
struct Holders {
    /// Only a finite shared step budget can make a task wait for another
    /// task to return unused steps.
    limited: bool,
    /// The count in the low half, and how many times it changed in the high half.
    holding: AtomicU64,
    waiting: AtomicUsize,
}

/// What one change of `Holders::holding` adds to its high half.
const HOLD_CHANGE: u64 = 1 << 32;

impl Holders {
    /// A task starts to hold steps.
    fn hold(&self) {
        if self.limited {
            self.holding.fetch_add(HOLD_CHANGE + 1, Ordering::SeqCst);
        }
    }

    /// A task stops holding steps.
    fn let_go(&self) {
        self.holding.fetch_add(HOLD_CHANGE - 1, Ordering::SeqCst);
    }

    /// How many tasks hold steps, in a word `holding` gave.
    fn count(word: u64) -> usize {
        (word & (HOLD_CHANGE - 1)) as usize
    }
}

/// What the run's mutex (`Run::pool`) guards: the tasks on the queue, the stack runs
/// that live, and the spare stack runs. A channel operation, a park, and a wake take it
/// not (see `Run`).
struct Pool {
    jobs: VecDeque<Task>,
    /// The length of `jobs` at which `Run::push` takes the started tasks out
    /// (`take_started`).
    jobs_limit: usize,
    /// The tasks a stop took off a queue, whose jobs will not run, until the run ends
    /// (`Run::drop_jobs_left`).
    left: Vec<Task>,
    /// Stack runs that started and have not finished: running, ready, or parked. A stack
    /// run keeps its place here (`StackRun::live_at`).
    live: Vec<RunPtr>,
    /// Stack runs that finished, for the next jobs; freed with the run.
    spares: Vec<RunPtr>,
    /// The run is over: the threads of the pool leave.
    closed: bool,
    /// Of the threads that sleep, how many were woken and did not take this lock yet
    /// (`Run::wake_one`). Counted while some threads did not start.
    woken: usize,
    /// On one thread: the stack runs of the tasks that gave the others a turn
    /// (`Wait::Turn`), until the thread finds no stack run ready (`Run::end_turn`).
    aside: Aside,
}

impl Pool {
    /// Takes the job that `Run::next_work` gives: the oldest for the thread that called the
    /// run (`until_done`), and the newest for the others.
    fn next_job(&mut self, until_done: bool) -> Option<Task> {
        match until_done {
            true => self.jobs.pop_front(),
            false => self.jobs.pop_back(),
        }
    }
}

/// The least length at which a queue of jobs is searched for started tasks
/// (`take_started`).
const LEAST_JOBS_LIMIT: usize = 32;

/// Takes the tasks whose job was taken out of `queue`, a queue of jobs that reached
/// `limit`, and sets `limit` to twice the length left. The others keep their order.
///
/// A `wait` that runs a job itself leaves the task on the queue, since finding it there
/// would take a search. Without this function the queue held every such task, with its
/// result, until a thread had no other work, which on one thread is after the entry
/// returned. Each call looks at no more than twice the tasks pushed since the call before,
/// or `LEAST_JOBS_LIMIT`, so a push costs the same however long the queue is.
///
/// The caller drops the tasks after it let the pool's lock go: a result can hold values
/// whose drop takes other locks.
#[cold]
#[inline(never)]
#[must_use = "dropped with no lock held"]
fn take_started(queue: &mut VecDeque<Task>, limit: &mut usize) -> Vec<Task> {
    let mut started = Vec::new();
    for _ in 0..queue.len() {
        let Some(task) = queue.pop_front() else { break };
        if task.has_job() {
            queue.push_back(task);
        } else {
            started.push(task);
        }
    }
    *limit = (queue.len() * 2).max(LEAST_JOBS_LIMIT);
    started
}

/// The stack runs kept aside while the others have a turn (`Wait::Turn`), oldest first.
/// Each counts in `Run::running` while it is here, so one that left this list without
/// going on a queue would keep the run from its end for good: a stack run is only added
/// (`push`), and all are taken at once by the one function that puts them on a queue
/// (`Run::end_turn`). No slot is written over.
#[derive(Default)]
struct Aside(Vec<RunPtr>);

impl Aside {
    /// Adds `run` behind the ones already aside: how many are aside now.
    fn push(&mut self, run: RunPtr) -> usize {
        self.0.push(run);
        self.0.len()
    }

    /// Every stack run aside, oldest first, for the caller to put on a queue.
    #[must_use = "each stack run aside counts in `running` until it is on a queue"]
    fn take(&mut self) -> Vec<RunPtr> {
        std::mem::take(&mut self.0)
    }
}

impl Drop for Aside {
    fn drop(&mut self) {
        debug_assert!(
            self.0.is_empty() || std::thread::panicking(),
            "a stack run that gave a turn was left aside"
        );
    }
}

/// The stack runs ready to resume on one thread of the pool (`Run::queues`), first in
/// first out: woken by the tasks that ran on the thread, or when the run settled.
///
/// Each thread writes its own at every turn, so two share no cache line.
#[repr(align(128))]
struct Ready {
    /// In a run without a step limit, steps issued on this worker less
    /// unused steps returned here. A stack can resume on another worker.
    steps: AtomicU64,
    runs: Lock<VecDeque<RunPtr>>,
    /// Stack runs parked by this worker. The address stays registered
    /// here even when another worker takes the next turn.
    parked: Mutex<Parked>,
    /// How many runs are in it, for a thread that looks for work without its lock.
    len: AtomicUsize,
    /// How many runs any thread took from it, for the poller (`LeftReady`). Written under
    /// the lock of `runs`.
    left: AtomicU64,
    /// How many stack runs the thread took from a queue. Only the thread itself writes it.
    taken: AtomicU64,
    /// When the turn that the thread measures started, or 0. As `taken`.
    turn_since: AtomicU64,
    /// The thread takes a job before the runs on this queue, once
    /// (`Here::end_slice`). Only the thread itself reads and writes it and `job_turn`.
    job_first: AtomicBool,
    /// The next slice that ends on the thread is for a job, and the one after for the runs
    /// on this queue.
    job_turn: AtomicBool,
}

/// How long a task computes before it gives up its thread to one that is ready or to a job,
/// in nanoseconds (`Here::end_slice`).
const SLICE: u64 = 10_000_000;

/// How many chunks of steps a task takes between two looks at the clock. In machine code
/// they take some 250 microseconds.
const SLICE_CHUNKS: u32 = 64;

/// A task that computes gives up its thread to a job only while fewer stack runs live. Each
/// job started this way is one more, and its stack is memory.
const MOST_LIVE_FOR_A_SLICE: usize = 256;

impl Ready {
    fn new() -> Ready {
        Ready {
            steps: AtomicU64::new(0),
            runs: Lock::new(VecDeque::new()),
            parked: Mutex::new(Parked::default()),
            len: AtomicUsize::new(0),
            left: AtomicU64::new(0),
            taken: AtomicU64::new(0),
            turn_since: AtomicU64::new(0),
            job_first: AtomicBool::new(false),
            job_turn: AtomicBool::new(true),
        }
    }

    fn push(&self, run: RunPtr) {
        let mut q = self.runs.lock();
        q.push_back(run);
        self.len.store(q.len(), Ordering::Relaxed);
    }

    fn pop(&self) -> Option<RunPtr> {
        if self.len.load(Ordering::Relaxed) == 0 {
            return None;
        }
        let mut q = self.runs.lock();
        let run = q.pop_front()?;
        self.len.store(q.len(), Ordering::Relaxed);
        // Under the lock, so no thread's count is lost.
        let left = self.left.load(Ordering::Relaxed);
        self.left.store(left + 1, Ordering::Relaxed);
        Some(run)
    }
}

/// Starts the thread of a run's pool with the number it is given. False when the system
/// makes no thread.
type StartThread<'a> = dyn Fn(usize) -> bool + Sync + 'a;

/// The threads of a run that sleep for work, or that did not start yet. A run starts a
/// thread only when there is work for one and no other sleeps (`Run::wake_one`), so a
/// program with few tasks has few threads on any machine.
#[derive(Default)]
struct Sleepers {
    /// A job or a ready stack run for a thread that sleeps, the pool closed, or the run
    /// settled with no stack run left. With the pool's lock.
    work: Condvar,
    /// The threads that wait for `work`, counted under the pool's lock, and those of
    /// `absent`.
    idle: AtomicUsize,
    /// The threads that did not start, from the first `spawn` on. Written with the lock of
    /// `start` held.
    absent: AtomicUsize,
    /// Starts a thread, while the caller of the run can take one (`Run::starts_threads`).
    start: Mutex<Option<&'static StartThread<'static>>>,
    /// What a task took lately between two waits, in nanoseconds, or 0 when not known.
    turn: AtomicU64,
}

/// A thread measures one turn in this many: a look at the clock takes as long as the turn
/// of a task that passes a message on.
const TURNS_PER_MEASURE: u64 = 16;

/// A turn that takes longer, in nanoseconds, is worth a thread that wakes for it.
const LONG_TURN: u64 = 50_000;

impl Sleepers {
    /// Threads can lose each other's measures here. One very long turn among short ones
    /// counts as a few that are a little too long.
    #[cold]
    fn measured(&self, turn: u64) {
        let turn = turn.clamp(1, 4 * LONG_TURN);
        let next = match self.turn.load(Ordering::Relaxed) {
            0 => turn,
            before => (3 * before + turn) / 4,
        };
        self.turn.store(next, Ordering::Relaxed);
    }

    /// Starts one of the threads of `absent`, of `threads` that the run has. Any thread can
    /// call it, that of the poller too. False when it started none.
    #[cold]
    #[inline(never)]
    fn start_one(&self, threads: usize) -> bool {
        let start = lock(&self.start);
        let absent = self.absent.load(Ordering::Relaxed);
        let Some(start) = (*start).filter(|_| absent > 0) else {
            return false;
        };
        // `idle` first: between the two, `Run::wake_one` finds one thread fewer that
        // sleeps, and starts one where it could have woken one.
        self.idle.fetch_sub(1, Ordering::SeqCst);
        self.absent.store(absent - 1, Ordering::SeqCst);
        let started = start(threads - absent);
        if !started {
            // With fewer threads, the others run the work.
            self.idle.fetch_sub(absent - 1, Ordering::SeqCst);
            self.absent.store(0, Ordering::SeqCst);
        }
        started
    }

    fn turns_are_short(&self) -> bool {
        (1..LONG_TURN).contains(&self.turn.load(Ordering::Relaxed))
    }
}

/// The stack runs that the poller made ready in one run and left to the threads that are
/// awake (`Run::deliver_socket`). A thread that takes one costs less than a thread that
/// wakes for it, while tasks run for a short time between two waits (`Sleepers::turn`).
/// With `bench/net/rift/server.rift` and 64 connections, a thread woken for each event
/// took 81 µs of processor time a request on macOS and 54 on Linux, and this 22 and 11.
///
/// The poller looks again after `STALLED`, and wakes a thread when the awake ones took
/// none, or have more than `MOST_EACH` to take each, or passed over one queue for
/// `PASSED_OVER`: a thread takes from its own queue first, so one that always has runs
/// there never comes to the queue of a thread in a long computation. It holds the queues
/// and not the run, which can end meanwhile.
pub(crate) struct LeftReady {
    queues: Arc<[Ready]>,
    sleepers: Arc<Sleepers>,
    /// Of each queue, `Ready::left` at the last look, and the time of the look that first
    /// found runs on it with that count.
    seen: Vec<(u64, u64)>,
    /// The time of the last look.
    at: u64,
    /// When a thread was woken because all of them slept.
    woke: Option<u64>,
}

/// The time between two looks of the poller at the stack runs it left, in nanoseconds.
pub(crate) const STALLED: u64 = 50_000;

const MOST_EACH: usize = 16;

/// How long the runs on one queue wait while threads take from others, in nanoseconds,
/// before a thread wakes for them. With `STALLED` here, the server above took 28 µs of
/// processor time a request on macOS.
const PASSED_OVER: u64 = 500_000;

impl LeftReady {
    fn new(queues: &Arc<[Ready]>, sleepers: &Arc<Sleepers>, now: u64) -> LeftReady {
        LeftReady {
            queues: Arc::clone(queues),
            sleepers: Arc::clone(sleepers),
            seen: (queues.iter())
                .map(|q| (q.left.load(Ordering::Relaxed), now))
                .collect(),
            at: now,
            woke: None,
        }
    }

    /// Whether to wake a thread at `now`, when all of them sleep: not when the one woken
    /// for an event before can still be on its way.
    fn wakes(&mut self, now: u64) -> bool {
        let wakes = self.woke.is_none_or(|woke| now >= woke + STALLED);
        if wakes {
            self.woke = Some(now);
        }
        wakes
    }

    /// Whether these are of the run whose queues are `queues`.
    fn is_of(&self, queues: &Arc<[Ready]>) -> bool {
        Arc::ptr_eq(&self.queues, queues)
    }

    /// Wakes a thread when it is time and one is worth it. False when the poller need not
    /// look again: nothing is ready, or every thread is awake, and each looks at the
    /// queues before it sleeps. A thread that is about to sleep can miss the notice, since
    /// the poller does not take the pool's lock for it: then the next look gives another.
    pub(crate) fn look(&mut self, now: u64) -> bool {
        if now < self.at + STALLED {
            return true;
        }
        let ready: usize = self
            .queues
            .iter()
            .map(|q| q.len.load(Ordering::Relaxed))
            .sum();
        let idle = self.sleepers.idle.load(Ordering::SeqCst);
        if ready == 0 || idle == 0 {
            return false;
        }
        let mut moved = false;
        let mut passed_over = false;
        for (queue, (seen, since)) in self.queues.iter().zip(&mut self.seen) {
            let left = queue.left.load(Ordering::Relaxed);
            moved |= left != *seen;
            if left != *seen || queue.len.load(Ordering::Relaxed) == 0 {
                (*seen, *since) = (left, now);
            } else if now >= *since + PASSED_OVER {
                passed_over = true;
                // The thread that wakes for it can take as long before another does.
                *since = now;
            }
        }
        let awake = self.queues.len().saturating_sub(idle);
        if !moved || passed_over || ready > MOST_EACH * awake {
            self.woke = Some(now);
            let asleep = idle > self.sleepers.absent.load(Ordering::SeqCst);
            if asleep || !self.sleepers.start_one(self.queues.len()) {
                self.sleepers.work.notify_one();
            }
        }
        self.at = now;
        true
    }
}

/// What a thread of a run takes from the queue (`Run::next_work`).
pub enum Work {
    /// A task whose job has not started, unless a `wait` took it meanwhile.
    Job(Task),
    /// A stack run to resume (`Run::resume`).
    Resume(RunPtr),
}

/// The bytes of a stack run's stack: large enough for both the Rust frames of a job
/// (`vm::run_job`) and machine code running directly below them (`RunOn::Below`,
/// Plan 090 Step 2, fitting frames up to 560 bytes) so a waiting task touches one stack
/// instead of two. Only the pages a run touches cost resident memory.
pub const STACK_RUN_BYTES: usize = 64 << 20;

/// Maximum number of stack slots in one `Run`'s contiguous `StackArena` reservation
/// (`Plan 090 Step 3`). Capping the slot count bounds total OS VM regions to at most
/// `2 * POOL_SLOTS` (512 regions) regardless of how many thousands of tasks live at once:
/// up to 256 concurrent tasks each get a dedicated slot (zero copies); beyond that, tasks
/// share slots and park their live stack bytes `[sp .. top)` into compact heap buffers.
const POOL_SLOTS: usize = 256;

/// Who currently owns the physical memory of a shared stack slot.
///
/// Stores the `NonNull<StackRun>` identity (not an owning `RunPtr`) so `RunPtr` keeps its
/// single-owner move semantics everywhere.
#[derive(Clone, Copy)]
enum SlotHolder {
    /// Actively executing on a worker thread (or finishing `Run::park`).
    Running(NonNull<StackRun>),
    /// Suspended with its live bytes `[sp .. top)` still resident in the slot.
    Parked(NonNull<StackRun>),
}

// SAFETY: `SlotHolder` is guarded by its slot's `Mutex`, and every `StackRun` it names
// lives until retired under that same mutex.
unsafe impl Send for SlotHolder {}

// Workers update slot state on every stack switch. Keep independent
// slots on separate cache lines on Apple silicon. Only POOL_SLOTS
// slots per run can pay for this padding, regardless of the task count.
#[cfg_attr(
    all(target_arch = "aarch64", target_vendor = "apple"),
    repr(align(128))
)]
struct SlotState {
    holder: Option<SlotHolder>,
    /// Ready tasks bound to this slot waiting for the current `Running` holder to leave.
    waiters: VecDeque<(RunPtr, usize)>,
    /// Lowest `sp` observed while a task used this slot, for bounded `madvise` release.
    min_sp: usize,
}

struct ArenaState {
    arena: StackArena,
    /// Number of live `StackRun`s bound to each committed slot.
    bound: Vec<usize>,
    /// Per-slot execution/eviction mutexes (`Arc` so `arena` lock is never nested with a
    /// slot lock).
    slots: Vec<Arc<Mutex<SlotState>>>,
}

/// Fixed-reservation stack slot pool owned by one `Run` (`Plan 090 Step 3`).
struct StackSlots {
    arena: Mutex<Option<ArenaState>>,
}

impl StackSlots {
    fn new() -> StackSlots {
        StackSlots {
            arena: Mutex::new(None),
        }
    }

    /// Binds a new `StackRun` to a slot: prefers an empty committed slot (`bound == 0`),
    /// then lazily commits the next slot up to `POOL_SLOTS`, then shares the slot with the
    /// fewest bound tasks. Returns `None` if the OS refuses the reservation.
    fn acquire(&self) -> Option<(usize, Arc<Mutex<SlotState>>, usize, *mut u8)> {
        let mut guard = lock(&self.arena);
        let state = match guard.as_mut() {
            Some(s) => s,
            None => {
                let arena = StackArena::new(STACK_RUN_BYTES, POOL_SLOTS)?;
                guard.insert(ArenaState {
                    arena,
                    bound: Vec::new(),
                    slots: Vec::new(),
                })
            }
        };
        if let Some(id) = state.bound.iter().position(|&b| b == 0) {
            state.bound[id] = 1;
            let (top, low) = state.arena.slot_bounds(id);
            return Some((id, Arc::clone(&state.slots[id]), low, top));
        }
        if state.arena.committed() < state.arena.max_slots()
            && let Some((id, top, low)) = state.arena.commit_next()
        {
            let slot = Arc::new(Mutex::new(SlotState {
                holder: None,
                waiters: VecDeque::new(),
                min_sp: top as usize,
            }));
            state.bound.push(1);
            state.slots.push(Arc::clone(&slot));
            return Some((id, slot, low, top));
        }
        let id = (0..state.bound.len()).min_by_key(|&i| state.bound[i])?;
        state.bound[id] += 1;
        let (top, low) = state.arena.slot_bounds(id);
        Some((id, Arc::clone(&state.slots[id]), low, top))
    }

    /// Whether slot `id` is currently unshared (`bound == 1`) AND the arena has not yet
    /// entered slot-sharing mode (`committed < max_slots`), so a retiring `StackRun` can
    /// safely stay in `Pool::spares` without racing with slot sharing.
    fn can_keep_spare(&self, id: usize) -> bool {
        let guard = lock(&self.arena);
        let Some(state) = guard.as_ref() else {
            return false;
        };
        state.arena.committed() < state.arena.max_slots() && state.bound.get(id) == Some(&1)
    }

    /// Decrements `bound` for slot `id` after a `StackRun` finishes. When the last task
    /// bound to slot `id` exits (`bound == 0`), advises the OS that the pages touched
    /// (`[min_sp .. top)`) can be reclaimed.
    ///
    /// # Safety
    ///
    /// Caller has already cleared `holder` (to `None`) on slot `id` while no task runs on
    /// it.
    unsafe fn release_binding(&self, id: usize, min_sp: usize) -> bool {
        let mut guard = lock(&self.arena);
        let Some(state) = guard.as_mut() else {
            return false;
        };
        debug_assert!(state.bound[id] > 0);
        state.bound[id] -= 1;
        if state.bound[id] == 0 {
            // SAFETY: `bound == 0` means no `StackRun` is bound to slot `id`, so no task
            // is running or holding resident parked bytes in it.
            unsafe { state.arena.release_pages(id, min_sp) };
            return true;
        }
        false
    }
}

/// Where a `StackRun`'s stack memory lives.
enum StackBacking {
    /// Home run on the calling OS thread's own stack (`StackRun::home`).
    Home,
    /// Dedicated standalone `Stack` (single-threaded scheduler stack, or fallback if
    /// `StackArena` reservation fails).
    Dedicated(Stack),
    /// Bound permanently to slot `id` of `Run::slots` (`Plan 090 Step 3`).
    Slot {
        id: usize,
        slot: Arc<Mutex<SlotState>>,
        low: usize,
        top: *mut u8,
    },
}

// SAFETY: `top` is a fixed address inside `Run::slots`'s `StackArena`, which outlives
// every `StackRun` of that `Run`.
unsafe impl Send for StackBacking {}

/// The messages of `switch` between a stack run and the thread that resumes it.
const RESUME: u64 = 0;
const SUSPENDED: u64 = 1;
const FINISHED: u64 = 2;

/// What a stack run runs: the call of a job, or the entry's call. It gets the stack run
/// it runs on, or `None` when no stack could be mapped and it runs on the thread's own.
pub type Body<'a> = Box<dyn FnOnce(Option<Leave>) + Send + 'a>;

/// A stack run: one mapped stack on which a thread runs a job it took from the queue (or
/// the entry's call), with every frame of it, Rust's and machine code's runtime calls',
/// and of every job nested in it by a `wait`, so that a `wait` for a task that runs on
/// another thread can suspend it there (`Leave::suspend`) and leave the thread to other
/// work. Any thread of the run resumes it when the task finishes (`Run::resume`). A
/// thread's own stack holds only the loop that takes work (`vm::run_on_threads`).
///
/// A stack run is owned through raw pointers (`RunPtr`, `Leave`) by whichever holds it:
/// the thread that runs it, the list of waiters of the task or the channel it waits for,
/// a thread's queue of ready stack runs, a thread's `Here::ready_next` or this stack run's
/// `handoff`, or `spares`. One holder at a time, so one thread at a time reads and writes
/// it; each hand-over is under a lock (the pool's, a queue's, a channel's) or through the
/// task's list (`WaitNode`). `Pool::live` names it too, from its start to its end, but
/// reads it only when the run settled and every stack run in it is parked
/// (`Run::wake_live`). Cancellation may also read a parked channel wait
/// while holding the lock that prevents this stack run from resuming.
#[repr(C)]
pub struct StackRun {
    /// Its node in the list of waiters of the task it waits for: the first field, so the
    /// node's address is the stack run's.
    node: WaitNode,
    /// The `sp` at which it is suspended, which `switch` stores and loads.
    sp: u64,
    /// The `sp` of the thread that resumed it, where it switches back to.
    back: u64,
    /// What it waits for while it is suspended.
    waits: Option<Wait>,
    /// The time of its wait ended: set by the thread that took it out of the socket or
    /// the channel it was parked in for that (`RunPtr::note_timed_out`), and read and
    /// cleared by its task once resumed (`Leave::take_timed_out`).
    timed_out: bool,
    /// The timer of the wait it is suspended in, when that wait has a time limit: set by
    /// its task before it is suspended and cleared by it once resumed (`Leave::set_timer`),
    /// and read by the thread that parks it (`Run::park`) and, while it is parked, under
    /// the lock it is parked under (`waits_with`). Kept here and not in `Wait`, so a wait
    /// without a time limit writes and reads what it did before there were timers.
    timer: Option<TimerId>,
    /// The run of the task, while it waits in a `receive_within` with `timer`: set and
    /// cleared with it (`Leave::set_timed`), for the thread that wakes the stack run when
    /// the time ends (`wake_timed_out`), which has no other pointer to the run. Null
    /// otherwise.
    timed_run: *const Run<'static>,
    /// Its index in `Pool::live`, from its start until it finishes.
    live_at: Option<usize>,
    /// The thread of the pool that runs it, or ran it last (`Run::resume`): the queue
    /// that the stack runs its task wakes go to.
    thread: usize,
    /// A stack run that a channel operation of this one made ready, on more than one
    /// thread: the thread that resumed this one resumes it next, when this one is
    /// suspended or finishes (`Run::resume`), with no lock taken and no thread woken
    /// (`Here::ready_next`).
    handoff: Option<RunPtr>,
    /// What it runs next, from its start or after it finished the last.
    body: Option<Body<'static>>,
    /// Its stack backing: `Home`, `Dedicated`, or a shared `Slot` in `Run::slots`.
    backing: StackBacking,
    /// Saved live stack bytes `(save_from, bytes)` covering `[save_from .. top)` while
    /// evicted from a shared slot (or newly prepared via `switch::prepare_saved` before
    /// first entry).
    saved: Option<(u64, Box<[u8]>)>,
    /// When machine code fell back to a separate `RunStack`, holds a conservative low
    /// address on this `StackRun`'s slot below all live Rust + entry-stub frames.
    foreign_sp: u64,
    /// The `TaskTree` of the task suspended on this stack run (set by `Here::suspend_with`
    /// before switching to `Run::park` and cleared once resumed), and whether cancellation
    /// may wake it immediately (`false` in replay while `taken < cap` or `NotCancelled`).
    task_tree: TaskTree,
    cancel_ready: bool,
    /// Whether a resume must check the last worker's `Ready::parked` entries.
    /// Only the worker that owns this stack run can change this flag.
    in_parked: bool,
    /// ThreadSanitizer's fiber for the stack run, and the fiber of the thread that resumed
    /// it, in a build for ThreadSanitizer only (`tsan`).
    #[cfg(rift_tsan)]
    fiber: *mut std::ffi::c_void,
    #[cfg(rift_tsan)]
    back_fiber: *mut std::ffi::c_void,
}

/// What a suspended stack run waits for.
enum Wait {
    /// A task to finish: the stack run is in the task's list of waiters.
    Task(Task),
    /// An operation on a channel to be able to go on: the stack run is in one of the
    /// channel's lists (`channel.rs`).
    Channel {
        chan: Channel,
        kind: Kind,
        turn: Turn,
    },
    /// A slow effect to end: the stack run is in the flight (`Flight::park`).
    Effect(Arc<Flight>),
    /// The run to stop, in a call that never ends (`Begun::Never`): the stack run is in
    /// no list, only in `Pool::live`.
    Never,
    /// A direction of a socket: its turn, or the descriptor to be ready. The stack run is
    /// parked in the socket (`Socket::park`) and counted in `Run::running` as `SOCKET`.
    Socket {
        socket: Socket,
        dir: Dir,
        waiting: SocketWait,
    },
    /// Nothing: the task gave up its thread (`sleep_ms` of 0 or less), and its stack run
    /// goes to the end of the thread's queue at once (`Run::park`).
    Yield,
    /// Nothing, on a run with one thread: the task is about to take the `otherwise` of a
    /// `select`, or an `after` whose time is over, while other tasks wait for the thread
    /// (`Here::gives_a_turn`). Its stack run is kept aside (`Pool::aside`) while every
    /// stack run that is ready runs, some of which may go aside behind it, and goes on
    /// the queue when the thread finds none ready (`Run::end_turn`): behind the job the
    /// thread takes then, which so starts before the task goes on.
    Turn,
    /// The first of the arms of a `select` to be able to go on, or its time: the stack
    /// run is in no list itself, and a node of `sel` stands for it in the list of each
    /// arm's channel or task (`Selecting`). `arms` are the arms in the frame of the task
    /// that selects, which is suspended while this is read (`Run::park`).
    Select {
        sel: Arc<Selecting>,
        arms: *const [SelectArm<'static>],
    },
    /// All tasks in the subtree rooted at `TaskTree` to finish (`cancel<T>(task)`): the
    /// stack run is in `Run::cancel_waiters` until `target.live() == 0`, the run stops,
    /// or the waiting task itself is cancelled.
    Cancel(TaskTree),
}

/// How to wake a parked stack run if its subtree is cancelled. Unlink under
/// the worker's parked lock and wake after releasing the locks.
struct ParkedEntry {
    task_tree: TaskTree,
    cancel_ready: bool,
    kind: ParkedKind,
}

/// Keep one wait in the worker itself. A pair of tasks can exchange
/// values repeatedly without allocating a map or hashing the address.
#[derive(Default)]
struct Parked {
    first: Option<(usize, ParkedEntry)>,
    more: HashMap<usize, ParkedEntry>,
}

impl Parked {
    fn insert(&mut self, addr: usize, entry: ParkedEntry) {
        debug_assert!(!matches!(self.first, Some((key, _)) if key == addr));
        debug_assert!(!self.more.contains_key(&addr));
        if self.first.is_none() {
            self.first = Some((addr, entry));
        } else {
            self.more.insert(addr, entry);
        }
    }

    fn remove(&mut self, addr: usize) {
        if matches!(self.first, Some((key, _)) if key == addr) {
            self.first = None;
        } else {
            self.more.remove(&addr);
        }
    }

    fn drain_cancelled(&mut self, root: &TaskTree, mut unlink: impl FnMut(usize, ParkedKind)) {
        let cancelled = |e: &ParkedEntry| e.cancel_ready && root.contains(&e.task_tree);
        if let Some((addr, entry)) = self.first.take_if(|(_, e)| cancelled(e)) {
            unlink(addr, entry.kind);
        }
        for (addr, entry) in self.more.extract_if(|_, e| cancelled(e)) {
            unlink(addr, entry.kind);
        }
    }
}

enum ParkedKind {
    Task(Task),
    /// The suspended stack run already owns the channel in `waits`.
    /// Its worker's parked lock protects this reference until removal.
    Channel(Leave),
    Select(Arc<Selecting>),
    Socket(Socket, Dir),
    Effect(Arc<Flight>),
    Never(RunPtr),
    Cancel,
}

enum WakeAction {
    Ready(usize, RunPtr),
    Flight(Arc<Flight>, usize, RunPtr),
    Socket(net::Parked),
    TaskNode(usize, *mut WaitNode),
}

/// The states of a `select` that waits (`Selecting::state`).
///
/// `PARKING`: its task is being suspended, and the thread that suspended it links the
/// arms' nodes (`Run::park`). An event that comes now only notes that it came.
const PARKING: u8 = 0;
/// Every node is linked and the task is parked: the first event claims it.
const ARMED: u8 = 1;
/// An event claimed the select, or came while it was `PARKING`: the task goes on a queue
/// once, by the thread that claimed it or by the one that parked it.
const FIRED: u8 = 2;

/// Whether the node of an arm that waits for a task is in the task's list
/// (`ArmNode::linked`): never linked, linked, or taken out for good by a thread that is
/// done with it.
const LINKED: u8 = 1;
const GONE: u8 = 2;

/// A `select` that waits (plan 095): what the threads that can wake its task share. One
/// is made each time the task must wait, and is used for that wait only.
///
/// The task of a `select` waits for several things at once, and a stack run has one node
/// (`StackRun::node`), which is in one list. So the select has a node of its own for each
/// arm (`ArmNode`), linked in the list of the arm's channel (`Channel::park_arm`) or task
/// (`Task::push_waiter`), and marked as an arm's (`WaitNode::is_arm`). A thread that
/// takes such a node out of its list does not put a stack run on a queue for it: it
/// claims the select (`claim_arm`, `claim_watch`), one atomic step on `state`, and the
/// one thread whose claim finds the select `ARMED` puts the task's stack run on a queue.
/// Every other event finds it `FIRED` and does nothing. The task then tries its arms
/// again in order, itself, as a task woken from a `receive` does: a waker never performs
/// an operation for it, so the operation of an arm that is not taken does not happen.
///
/// The events, each a claim: an operation that lets an arm's operation go on (by the
/// thread of that operation, when it wakes the waiters the operation gave it), a task of a `wait` arm that finishes (`Run::finish`), the time of
/// `after` (`expired`, under `gate`), and a stop of the run (`Run::wake_live`, when the
/// run settled, or the timer's end for a select with a time).
///
/// Parking: the task suspends first, and the thread that suspended it links the nodes one
/// by one (`Run::park`), so nobody resumes a stack run whose registers are being saved.
/// An event may come for a node already linked while the others are not: it finds
/// `PARKING`, sets `FIRED`, and wakes nobody. When the last node is linked, `park` sets
/// `ARMED`; when that fails, or an arm could go on as it was linked, `park` puts the
/// stack run on a queue itself. So the task goes on a queue exactly once for each wait.
///
/// The nodes after the wait: the resumed task takes every node out before it goes on
/// (`Here::unregister`). The node of a `wait` arm is not the select's own but one of
/// the run's (`WatchNodes`, which says why). A channel's list is under the channel's lock: the node is in it,
/// and `Channel::remove_arm` takes it out, or an operation took it out, and the thread
/// of that operation holds it, with the list's reference to the select, until it claimed
/// the select or found it claimed (`claim_arm`). A task's list has no lock and
/// is taken whole (`value::WaitNode`): `Here::unwatch` takes the list, keeps its own node
/// out, and pushes the others again, and when its node is not in it (a thread that
/// finishes the task, or another select that does the same, holds it) it waits until
/// that thread marks the node `GONE` or pushed it back.
///
/// Memory: each list that holds a node holds a reference to the `Selecting`
/// (`Arc::into_raw` in `park`), which the thread that takes the node out gives up when it
/// is done. It holds no channel and no task: the task that selects keeps them in its
/// frame for the whole `select`.
pub struct Selecting {
    state: AtomicU8,
    /// The stack run of the task that selects.
    owner: NonNull<StackRun>,
    /// The task's run, which the timer's thread reaches only after it claimed the select,
    /// while it holds `gate`: the task is parked then, and takes `gate` before it goes
    /// on, so the run lives (as for a task parked in a socket, `net::Socket::park`).
    run: NonNull<Run<'static>>,
    /// The time of `after` claimed the select: the thread that did moved the task's
    /// count in `Run::running` to the queue's (`Run::deliver_socket`).
    timed_out: AtomicBool,
    /// Held by the timer's thread from its claim until the stack run is on a queue.
    gate: Mutex<()>,
    /// The node of each arm, in the order of the arms.
    arms: Box<[ArmNode]>,
    /// How many of the arms' nodes `link` linked, from the first: all of them, or the
    /// ones before the arm that could go on as its node was to be linked.
    linked: AtomicUsize,
    /// For each `wait` arm that is linked: its node in the task's list, a node of the
    /// run (`WatchNodes`). Null for any other arm.
    watch: Box<[AtomicPtr<ArmNode>]>,
}

/// The node of an arm of a `select` that waits, in the list of the arm's channel or task.
#[repr(C)]
pub(crate) struct ArmNode {
    /// The first field, so that the node's address is the arm's. Written only by the
    /// thread that holds the list the node is in.
    node: std::cell::UnsafeCell<WaitNode>,
    /// The select the arm is of. Set before the node is linked anywhere: once for a node
    /// of the select's own, and each time a node of the run is taken for a `wait` arm
    /// (`WatchNodes`).
    select: AtomicPtr<Selecting>,
    /// For a node in the list of a task: `LINKED`, or `GONE` once a thread that took the
    /// list claimed the select through it and is done with the node.
    linked: AtomicU8,
}

/// The nodes of the `wait` arms of the `select`s of a run: the nodes that stand in the
/// lists of tasks. A select takes one for each `wait` arm when it parks (`Selecting::link`)
/// and gives it back when it took it out of the task's list (`Here::unwatch`), and the
/// nodes are freed with the run.
///
/// They are not part of the select, as the nodes of its channel arms are, because a
/// task's list has no lock: a thread that pushes a node reads the head, and exchanges it
/// later by its address (`value::TaskData::push_waiter`). Were the head the node of a
/// select that left the list and was freed meanwhile, and a new select's node at the
/// same address the head by then, the exchange would succeed and link the list through
/// a pointer to freed memory. A node of the run is the same allocation for as long as
/// any task of the run has a list, so that pointer is to the node that is the head.
struct WatchNodes(Mutex<WatchLists>);

#[derive(Default)]
struct WatchLists {
    /// The nodes no select has.
    free: Vec<*mut ArmNode>,
    /// Every node made, to free them.
    all: Vec<*mut ArmNode>,
}

// SAFETY: the nodes are reached through the lock, and each is used by the one select
// that took it, as the comment of `Selecting` says.
unsafe impl Send for WatchNodes {}
// SAFETY: as for `Send`.
unsafe impl Sync for WatchNodes {}

impl WatchNodes {
    fn new() -> WatchNodes {
        WatchNodes(Mutex::new(WatchLists::default()))
    }

    /// A node in no list, for a `wait` arm of `sel`.
    fn take(&self, sel: &Arc<Selecting>) -> *mut ArmNode {
        let mut lists = lock(&self.0);
        let node = match lists.free.pop() {
            Some(node) => node,
            None => {
                let node = Box::into_raw(Box::new(ArmNode {
                    node: std::cell::UnsafeCell::new(WaitNode::of_arm()),
                    select: AtomicPtr::new(std::ptr::null_mut()),
                    linked: AtomicU8::new(LINKED),
                }));
                lists.all.push(node);
                node
            }
        };
        drop(lists);
        // SAFETY: the allocation lives until the run ends, and the node was free or is
        // new: it is in no list and no thread that took a list has it, so no other
        // thread reads or writes what is in it. A thread that pushes to a task's list
        // may still have its address, as the head it read; it only compares it and
        // stores it as a `next` (`value::TaskData::push_waiter`).
        unsafe {
            (*node)
                .select
                .store(Arc::as_ptr(sel).cast_mut(), Ordering::Release);
            (*node).linked.store(LINKED, Ordering::Release);
        }
        node
    }

    /// Gives `node` back: it is in no list and no thread that took a list has it, so no
    /// thread can read or write what is in it. A pusher may still have its address.
    fn give(&self, node: *mut ArmNode) {
        lock(&self.0).free.push(node);
    }
}

impl Drop for WatchNodes {
    fn drop(&mut self) {
        let lists = std::mem::take(self.0.get_mut().unwrap_or_else(PoisonError::into_inner));
        for node in lists.all {
            // SAFETY: made by `Box::into_raw` in `take`, and freed once, here: the run
            // ends, so no task of it has a list and no select has the node.
            drop(unsafe { Box::from_raw(node) });
        }
    }
}

impl ArmNode {
    /// The arm's node, as a list holds it.
    fn node(&self) -> *mut WaitNode {
        // The whole arm, so that a thread that takes the node out of a list can read the
        // arm's other fields through it (`claim_arm`).
        std::ptr::from_ref(self).cast_mut().cast()
    }
}

/// How many nodes of arms are in a list of a channel or a task, in the whole process:
/// each link counts one more and each node taken out for good one fewer. Only a `select`
/// that waits changes it.
static ARMS_LINKED: AtomicUsize = AtomicUsize::new(0);

/// How many arms of `select`s wait in a list of a channel or a task, in the whole
/// process, for the tests that check that a `select` leaves none behind.
#[doc(hidden)]
pub fn select_arms_linked() -> usize {
    ARMS_LINKED.load(Ordering::SeqCst)
}

/// The reference to `sel` of a list that is about to hold one of its nodes
/// (`Selecting::link`).
fn held_by_a_list(sel: &Arc<Selecting>) -> *const Selecting {
    ARMS_LINKED.fetch_add(1, Ordering::SeqCst);
    Arc::into_raw(Arc::clone(sel))
}

/// Takes back the reference of a list that held a node of the select at `sel`.
///
/// # Safety
///
/// `sel` came from `held_by_a_list`, and the caller took that node out of its list for
/// good, or never linked it: this is called once for each reference.
unsafe fn given_up_by_a_list(sel: *const Selecting) -> Arc<Selecting> {
    ARMS_LINKED.fetch_sub(1, Ordering::SeqCst);
    // SAFETY: as the caller guarantees: the reference `Arc::into_raw` made.
    unsafe { Arc::from_raw(sel) }
}

// SAFETY: `owner` and `run` are used as the comment of `Selecting` says, by the one
// thread that claimed the select; the nodes are written only by the thread that holds
// the list each is in; the rest is atomics and a `Mutex`.
unsafe impl Send for Selecting {}
// SAFETY: as for `Send`.
unsafe impl Sync for Selecting {}

impl Selecting {
    /// A select of the task that runs on `owner`, in `run`, with a node for each of `arms`
    /// arms.
    fn new(owner: Leave, run: &Run<'_>, arms: usize) -> Arc<Selecting> {
        let mut sel = Arc::new(Selecting {
            state: AtomicU8::new(PARKING),
            owner: owner.0,
            run: NonNull::from(run).cast(),
            timed_out: AtomicBool::new(false),
            gate: Mutex::new(()),
            linked: AtomicUsize::new(0),
            watch: (0..arms)
                .map(|_| AtomicPtr::new(std::ptr::null_mut()))
                .collect(),
            arms: (0..arms)
                .map(|_| ArmNode {
                    node: std::cell::UnsafeCell::new(WaitNode::of_arm()),
                    select: AtomicPtr::new(std::ptr::null_mut()),
                    linked: AtomicU8::new(LINKED),
                })
                .collect(),
        });
        let at = Arc::as_ptr(&sel).cast_mut();
        let only = Arc::get_mut(&mut sel).expect("a new select has one holder");
        for arm in only.arms.iter_mut() {
            *arm.select.get_mut() = at;
        }
        sel
    }

    /// An event came: an arm can go on, the time ended, or the run stops. True when it
    /// claimed the select, which was `ARMED`: the caller holds the task's stack run and
    /// puts it on a queue. False when another event came first, or the select is still
    /// `PARKING`: the thread that parks it then puts it on a queue.
    fn fire(&self) -> bool {
        let mut s = self.state.load(Ordering::Acquire);
        loop {
            if s == FIRED {
                return false;
            }
            match (self.state).compare_exchange_weak(s, FIRED, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return s == ARMED,
                Err(now) => s = now,
            }
        }
    }

    /// The task's stack run, for the thread that claimed the select.
    fn owner(&self) -> RunPtr {
        RunPtr(self.owner)
    }

    /// Links the node of each of `arms` in the list of its channel or task, for the
    /// thread that suspended the task of `sel` (`Run::park`), and sets `ARMED`. Returns
    /// `(linked, woken)`: `linked` is false when the task goes on at once (an arm could
    /// go on as its node was linked, or an event came meanwhile), and `woken` collects
    /// any waiting senders woken by parking a receive arm on an unbuffered channel.
    fn link(sel: &Arc<Selecting>, arms: &[SelectArm<'_>]) -> (bool, channel::Woken) {
        let mut woken = channel::Woken(std::ptr::null_mut());
        for (i, (arm, at)) in arms.iter().zip(sel.arms.iter()).enumerate() {
            if arm.is_socket() {
                let id = Arc::as_ptr(sel) as usize;
                let wake: Arc<dyn net::SelectWake> = sel.clone();
                let linked = match arm {
                    SelectArm::NetAccept { sock, waited } => {
                        sock.park_select(Dir::Read, *waited, id, wake)
                    }
                    SelectArm::NetRead { sock, waited, .. } => {
                        let (dir, ticks) = match *waited {
                            Some((d, t)) => (d, Some(t)),
                            None => (Dir::Read, None),
                        };
                        sock.park_select(dir, ticks, id, wake)
                    }
                    SelectArm::UdpRecv { sock, waited, .. } => {
                        sock.park_select(Dir::Read, *waited, id, wake)
                    }
                    _ => unreachable!(),
                };
                if !linked {
                    sel.fire();
                    return (false, woken);
                }
                sel.linked.store(i + 1, Ordering::Release);
                continue;
            }
            // The list's reference to the select, which the thread that takes the node
            // out gives up (`claim_arm`, `claim_watch`, `Here::unregister`).
            let held = held_by_a_list(sel);
            // SAFETY: the node is in no list: a select is linked once. It lives in the
            // select, which the list's reference keeps alive until the node is out.
            let linked = unsafe {
                match arm {
                    SelectArm::Receive(c) => {
                        let (ok, w) = c.park_arm(at.node(), Kind::Receive);
                        woken = channel::join_woken(woken, w);
                        ok
                    }
                    SelectArm::Send(c, _) => {
                        let (ok, w) = c.park_arm(at.node(), Kind::Send);
                        woken = channel::join_woken(woken, w);
                        ok
                    }
                    // With a node of the run, not `at` (`WatchNodes`). The run lives:
                    // a thread of it parks the select.
                    SelectArm::Wait(t) => {
                        let nodes = &sel.run.as_ref().watch_nodes;
                        let node = nodes.take(sel);
                        let pushed = t.push_waiter(node.cast());
                        match pushed {
                            true => sel.watch[i].store(node, Ordering::Release),
                            false => nodes.give(node),
                        }
                        pushed
                    }
                    SelectArm::NetAccept { .. }
                    | SelectArm::NetRead { .. }
                    | SelectArm::UdpRecv { .. } => unreachable!(),
                }
            };
            if !linked {
                // SAFETY: the reference made above, for a node that was not linked.
                drop(unsafe { given_up_by_a_list(held) });
                sel.fire();
                return (false, woken);
            }
            sel.linked.store(i + 1, Ordering::Release);
        }
        let armed = (sel.state)
            .compare_exchange(PARKING, ARMED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok();
        (armed, woken)
    }
}

impl net::SelectWake for Selecting {
    /// A socket arm became ready, free, or closed: claims the select and puts its task
    /// on the queue of the thread that ran it last, converting its `SOCKET` count in
    /// `Run::running` to the queue's (`deliver_socket`), just as `Expires::expired` does.
    fn wake_select(&self) {
        let _gate = lock(&self.gate);
        if !self.fire() {
            return;
        }
        self.timed_out.store(true, Ordering::Release);
        // SAFETY: this thread claimed the select, so it holds the stack run, which is
        // parked; the run lives while this thread holds `gate` (see `Selecting::run`).
        unsafe {
            let at = (*self.owner.as_ptr()).thread;
            self.run.as_ref().deliver_socket(at, self.owner());
        }
    }
}

impl Expires for Selecting {
    /// The time of the `after` of the select ended, or a stop of the run ended its timer
    /// (`poller::expire_owned`): claims the select and puts its task on the queue of the
    /// thread that ran it last, as timed out, where its count in `Run::running` becomes
    /// the queue's.
    fn expired(&self, _: TimerId, _: usize, _: u64) {
        let _gate = lock(&self.gate);
        if !self.fire() {
            return;
        }
        self.timed_out.store(true, Ordering::Release);
        // SAFETY: this thread claimed the select, so it holds the stack run, which is
        // parked; the run lives while this thread holds `gate` (see `Selecting::run`).
        unsafe {
            let at = (*self.owner.as_ptr()).thread;
            self.run.as_ref().deliver_socket(at, self.owner());
        }
    }
}

/// Claims the select of the arm whose node is `node`, which an operation of a channel
/// took out of the channel's list (`channel::Woken`), and gives up the list's reference
/// to the select. The stack run to put on a queue when this claimed the select.
///
/// When another event claimed the select first, its task passes the channel's wakeup on
/// when it takes its nodes out (`Channel::remove_arm`): the node was in the list until
/// now, so the task has not done that yet for this channel.
///
/// # Safety
///
/// `node` is the node of an `ArmNode` that was linked in the list of a channel
/// (`Run::park`), and the caller holds it: an operation unlinked it under the channel's
/// lock and gave it to the caller alone. The list's reference keeps the select, and the
/// node in it, alive until this gives it up.
unsafe fn claim_arm(node: *mut WaitNode) -> Option<RunPtr> {
    // SAFETY: as the caller guarantees: the list held a reference to the select
    // (`Selecting::link`), which this takes back; `select` is set before any link.
    let sel =
        unsafe { given_up_by_a_list((*node.cast::<ArmNode>()).select.load(Ordering::Acquire)) };
    sel.fire().then(|| sel.owner())
}

/// `claim_arm` for a node that the caller took out of a task's list, which has no lock:
/// marks the node `GONE` when it is done with it, for the task that selected
/// (`Here::unwatch`). The stack run to put on a queue when this claimed the select.
///
/// # Safety
///
/// `node` is the node of an `ArmNode` that was linked in the list of a task, and the
/// caller took that list (`Task::finish`, `Task::take_waiters`) and does not push the
/// node again.
unsafe fn claim_watch(node: *mut WaitNode) -> Option<RunPtr> {
    let arm = node.cast::<ArmNode>();
    // SAFETY: as in `claim_arm`; the select lives until this reference is given up.
    let sel = unsafe { given_up_by_a_list((*arm).select.load(Ordering::Acquire)) };
    let claimed = sel.fire();
    // SAFETY: the node is the run's (`WatchNodes`), which lives; this is the last
    // this thread does with it.
    unsafe { (*arm).linked.store(GONE, Ordering::Release) };
    claimed.then(|| sel.owner())
}

/// What a task that waits on a socket or for a time counts in `Run::running`: the high
/// half of the word, so the low half still counts the threads that run work, the stack
/// runs on the queues, and the slow effects in flight (`LOW`). Such a waiter counts from
/// just before it is suspended, while its thread still counts in the low half, until it
/// is on a queue, where its count becomes the queue's in one atomic step
/// (`Run::deliver_socket`). So `running` is 0 only when no task waits on a socket or for
/// a time either, and "every task waits" stays exact: such a task can go on.
pub const SOCKET: usize = 1 << 32;

/// What a run keeps when each task's own steps are counted (`Host::counts`, `Counted`):
/// its host records how the run stops, or replays a trace of a run that did not end
/// well.
struct Counts {
    /// The host records: the run keeps the `Book`. A replay keeps nothing here; its host
    /// has the record.
    records: bool,
    book: Mutex<Book>,
}

/// What a run whose host records keeps for the record of how it stopped
/// (`Run::take_stop`). A recorded run pays for it: a lock and a place in a table for
/// each task that is spawned and not waited for at once, and again at its end
/// (`Counted::newest`).
#[derive(Default)]
struct Book {
    /// The tasks spawned whose call has not ended, by the address of the task: a task
    /// lives while its job is on a queue or runs. Not by id: an id is compared by
    /// walking its chain of parents, so a table of ids would cost the depth of a chain
    /// of tasks at every spawn.
    spawned: HashMap<usize, JobId>,
    /// The tasks whose call the stop ended (`Counted::leave_job`).
    stopped: Vec<TaskStop>,
    /// The task that found no steps left, when it is not the entry.
    by: Option<TaskId>,
    /// The tasks whose call the stopping run did not start (`Here::refuse`), by the
    /// token of the task's `Here` and the number of its levels, until `Counted` takes
    /// the note for the task (`Counted::refused_a_call`).
    refused: HashSet<(u64, usize)>,
}

impl Counts {
    fn of(counting: Counting) -> Option<Box<Counts>> {
        let records = match counting {
            Counting::No => return None,
            Counting::Records => true,
            Counting::Follows => false,
        };
        Some(Box::new(Counts {
            records,
            book: Mutex::default(),
        }))
    }
}

/// The most tasks the record of a stop lists, and the most numbers their ids have in
/// all. A run that stops with more tasks that have not ended, or with deeper ones,
/// writes no record: the line would be as long as the ids of all of them, and the id
/// of a task at depth `d` has `d` numbers.
const MOST_LISTED: usize = 4096;
const MOST_ID_PARTS: u64 = 1 << 16;

/// The low half of `Run::running`: what runs, as before sockets.
const LOW: usize = SOCKET - 1;

/// The error of a run whose entry returned while tasks waited on the network and nothing
/// else could go on.
pub const STRANDED: &str = "the entry returned while tasks waited on the network";

/// The error of a replay whose entry returned while tasks waited in calls that have no
/// line left in the trace, when not every one of them waits on the network (then it is
/// `STRANDED`, as in the recorded run): the trace does not say how its run stopped, and
/// the replay stops here.
pub const STRANDED_IN_CALLS: &str =
    "the entry returned while tasks waited in calls that have no line in the trace";

/// How long, in milliseconds, a run whose entry returned and whose tasks all wait on
/// sockets waits for a change the system holds and has not reported before it stops
/// (`Run::strand_unless_ready`). Plan 093 measured, at a machine load of 20 to 45, the
/// end of a stream that the entry's return caused reaching its reader 30 to 230 ms
/// later in about one run in 300 (10 readers on one thread); with 10 ms such readers were
/// listed in 6 to 18 of 1,500 runs, with 100 ms in none of 1,500.
const SETTLE_MS: i32 = 100;

/// For a test: how long a look at the waited sockets (`Run::strand_unless_ready`) sleeps
/// before it reads which sockets tasks wait on. 0 outside tests; read only after the entry
/// returned, when nothing but socket waiters is left.
static PAUSE_BEFORE_LOOK_MS: AtomicU64 = AtomicU64::new(0);

/// For a test: makes each look at the waited sockets sleep `ms` milliseconds first
/// (`PAUSE_BEFORE_LOOK_MS`); 0 ends it.
#[doc(hidden)]
pub fn pause_before_look(ms: u64) {
    PAUSE_BEFORE_LOOK_MS.store(ms, Ordering::Relaxed);
}

/// The error of a replay whose trace ended while tasks waited on the network and the entry
/// had not returned: the recorded run was ended from outside there, as by Ctrl-C.
pub const TRACE_ENDED: &str = "the trace ended while tasks waited on the network";

/// `TRACE_ENDED` when not every task that waits does so on the network: every task
/// waits in a call that has no line left (`Run::never`: a `send`, a `receive`, a
/// `sleep_ms`, a `select`, a slow effect, a task past the place where the recorded run
/// stopped it), in a replay of a trace that does not say how its run stopped, or of one
/// that the replay did not follow to that place. The list says what each task waits
/// for.
pub const TRACE_ENDED_IN_CALLS: &str =
    "the trace ended while tasks waited in calls that have no line in the trace";

/// A slow effect in flight (plan 085): its system call runs on a thread for blocking calls
/// (`crate::blocking`) while its task is suspended, and the thread that ends it makes the
/// task ready, as a channel operation wakes a task.
///
/// Four events change the state, each under `state`: the call ends (`perform`, once, on
/// the thread for blocking calls), the task's stack run is parked (`park`, once, after it
/// was suspended), the run stops (`abandon`, any number of times while the flight is in
/// `Run::flights`), and the resumed task takes the end (`take`, once). Each happens once
/// at most, but for `abandon`, and in any order but that `take` comes after `park` and
/// after `perform` or `abandon` (it is what resumes the task). The table, state by event
/// (`!` cannot happen, for the reason given):
///
/// | state     | call ends          | park             | stop           | take             |
/// |-----------|--------------------|------------------|----------------|------------------|
/// | Running   | Ended              | Parked           | Abandoned      | ! not resumed    |
/// | Parked    | Ended, make ready  | ! parked once    | Abandoned, make ready | ! not resumed |
/// | Ended     | ! the call ends once | Ended, make ready | Ended (the end came first) | Taken, the end |
/// | Abandoned | Abandoned, drop the end | Abandoned, make ready | Abandoned | Abandoned, `None` |
/// | Taken     | ! only from Ended, after the call ended | ! parked once | Taken | ! taken once |
///
/// `Abandoned` is final: the call may end after the task took `None` and went on, and
/// finds it still. `Taken` is reached only from `Ended`, so the call has ended by then;
/// a stop that comes between the task's `take` and its `Run::unboard` finds `Taken`.
///
/// The run counts a flight in `Run::running` from its start (`Run::board`, by the thread
/// that runs the task) until its stack run is on a queue, where that count becomes the
/// queue's (`Run::deliver`): an effect in flight is work that goes on, so the run does
/// not settle while one is in flight.
///
/// Why the thread that ends the call never reaches a run that is gone: it reaches the run
/// (`run`) only in the state `Parked`, while it holds `state`. In that state the task's
/// stack run lives and waits for the call, so the run lives; and the task, once resumed,
/// takes `state` before it goes on, so the run lives until the thread let `state` go. In
/// every other state the thread only stores the end or drops it.
///
/// A sleep (`sleep_ms`, plan 094, `sleeps`) is a flight with no call: its timer ends it
/// (`Expires::expired`), on the poller thread, or on the thread that stops the run when
/// the stop comes first (`poller::expire_owned`, after `abandon`), where "call ends" is
/// written above. A timer tells its target once, as a call ends once. A sleep counts in
/// `running` as `SOCKET`, not as work.
///
/// A call with a time limit (the search for a name in `net_connect_within`,
/// `Here::addresses`) has both a call and a timer. The one that comes first ends the
/// flight, by the row of its state; the other then finds `Ended`, `Taken`, or
/// `Abandoned`, and its end is dropped (`end`). The timer ends the flight with `Unit`,
/// which no call returns.
pub struct Flight {
    /// The flight of a `sleep_ms`: it counts as a task that waits for a time.
    sleeps: bool,
    /// The task running this flight (for subtree cancellation in `cancel<T>`).
    task_tree: TaskTree,
    /// Whether cancellation may abandon this flight immediately (`false` in replay while
    /// the task has not reached its recorded cancel point).
    cancel_ready: bool,
    state: Mutex<FlightState>,
    /// A stop of the run kills the child process the call runs (`Run::abandon`).
    cancel: Cancel,
    /// The run of the task. Read only in `Parked` (see above), and only for its queues and
    /// its pool's wakeup (`Run::deliver`), which do not touch the host.
    run: NonNull<Run<'static>>,
    /// The flight's place in `Run::flights`, read and written under its lock.
    slot: AtomicUsize,
}

// SAFETY: `run` is read only as the comment of `Flight` says, by one thread at a time
// under `state`; everything else is behind locks or atomics and `Send`.
unsafe impl Send for Flight {}
// SAFETY: as for `Send`: every shared access goes through `state`, `cancel`'s lock, or
// `slot`.
unsafe impl Sync for Flight {}

enum FlightState {
    /// The call runs, and the task is not parked yet.
    Running,
    /// The call runs, and the task's stack run `run` is parked here, for thread `at`'s
    /// queue.
    Parked { run: RunPtr, at: usize },
    /// The call ended, with its result or its panic.
    Ended(std::thread::Result<Result<Value, String>>),
    /// The run stopped before the call ended: its end is dropped.
    Abandoned,
    /// The task took the end.
    Taken,
}

impl Flight {
    /// Runs `perform`, the call of the flight, on this thread for blocking calls, and makes
    /// the task ready when it is parked.
    fn perform(&self, perform: Perform) {
        let ended = catch_unwind(AssertUnwindSafe(|| perform.run(&self.cancel)));
        self.end(ended);
    }

    /// The flight ends with `ended`: the end of its call, or of its sleep. Makes the task
    /// ready when it is parked.
    fn end(&self, ended: std::thread::Result<Result<Value, String>>) {
        let mut s = lock(&self.state);
        match std::mem::replace(&mut *s, FlightState::Taken) {
            FlightState::Running => *s = FlightState::Ended(ended),
            FlightState::Parked { run, at } => {
                *s = FlightState::Ended(ended);
                // SAFETY: the state was `Parked` and this thread holds `state`, so the run
                // lives (see `Flight`).
                unsafe { self.run.as_ref() }.deliver_flight(self, at, run);
            }
            FlightState::Abandoned => {
                *s = FlightState::Abandoned;
                drop(s);
                drop(ended);
            }
            // The call and the timer of a call with a time limit: the first ended it.
            first @ (FlightState::Ended(_) | FlightState::Taken) => {
                *s = first;
                drop(s);
                drop(ended);
            }
        }
    }

    /// Parks `run`, the task's stack run, which was just suspended, for thread `at`'s
    /// queue. `Err` with the stack run when the call ended or the run stopped already: it
    /// goes on a queue at once.
    fn park(&self, run: RunPtr, at: usize) -> Result<(), RunPtr> {
        let mut s = lock(&self.state);
        match &*s {
            FlightState::Running => {
                *s = FlightState::Parked { run, at };
                Ok(())
            }
            FlightState::Ended(_) | FlightState::Abandoned => Err(run),
            FlightState::Parked { .. } | FlightState::Taken => {
                unreachable!("a flight's task is parked once")
            }
        }
    }

    /// The run stops: kills the call's child process, and when the task is parked, gives
    /// its stack run back to be made ready. The flight is abandoned before the child is
    /// killed, so that the kill is never taken for the end of the call.
    fn abandon(&self) -> Option<(RunPtr, usize)> {
        let mut s = lock(&self.state);
        let parked = match std::mem::replace(&mut *s, FlightState::Abandoned) {
            FlightState::Running | FlightState::Abandoned => None,
            FlightState::Parked { run, at } => Some((run, at)),
            // The task takes the end that came first.
            ended @ FlightState::Ended(_) => {
                *s = ended;
                None
            }
            // The task took the end and is about to leave the run's list.
            FlightState::Taken => {
                *s = FlightState::Taken;
                None
            }
        };
        drop(s);
        self.cancel.stop();
        parked
    }

    /// The end of the call, for the task that was resumed: `None` when the run stopped
    /// before it.
    fn take(&self) -> Option<std::thread::Result<Result<Value, String>>> {
        let mut s = lock(&self.state);
        match std::mem::replace(&mut *s, FlightState::Taken) {
            FlightState::Ended(ended) => Some(ended),
            // The call may still run: it finds the flight abandoned when it ends.
            FlightState::Abandoned => {
                *s = FlightState::Abandoned;
                None
            }
            _ => unreachable!("a flight's task is resumed when the call ended or the run stopped"),
        }
    }
}

impl Expires for Flight {
    /// The time of a sleep came: the sleep ends. Or the time of a call with a time limit
    /// ended: the flight ends with `Unit`, unless the call ended first.
    fn expired(&self, _: TimerId, _: usize, _: u64) {
        self.end(Ok(Ok(Value::Unit)));
    }
}

/// ThreadSanitizer keeps a call stack for each thread, and does not know that a thread
/// left one stack for another. A build for it (`RUSTFLAGS="-Zsanitizer=thread --cfg
/// rift_tsan"`) tells it of each stack run as a fiber of its own, and of each switch.
/// Elsewhere these do nothing.
#[cfg(rift_tsan)]
mod tsan {
    unsafe extern "C" {
        pub fn __tsan_get_current_fiber() -> *mut std::ffi::c_void;
        pub fn __tsan_create_fiber(flags: u32) -> *mut std::ffi::c_void;
        pub fn __tsan_destroy_fiber(fiber: *mut std::ffi::c_void);
        pub fn __tsan_switch_to_fiber(fiber: *mut std::ffi::c_void, flags: u32);
    }
}

/// Tells ThreadSanitizer that this thread switches to the stack run `run`.
///
/// # Safety
///
/// This thread holds `run`, which `StackRun::make` made.
#[inline(always)]
unsafe fn tsan_enter(_run: *mut StackRun) {
    #[cfg(rift_tsan)]
    // SAFETY: as the caller guarantees; the fiber is the one `make` created for `run`.
    unsafe {
        (*_run).back_fiber = tsan::__tsan_get_current_fiber();
        tsan::__tsan_switch_to_fiber((*_run).fiber, 0);
    }
}

/// Tells ThreadSanitizer that the stack run `run` switches back to the thread that
/// resumed it.
///
/// # Safety
///
/// `run` runs on this thread, from `tsan_enter`.
#[inline(always)]
unsafe fn tsan_leave(_run: *mut StackRun) {
    #[cfg(rift_tsan)]
    // SAFETY: as the caller guarantees; `back_fiber` is the resuming thread's fiber.
    unsafe {
        tsan::__tsan_switch_to_fiber((*_run).back_fiber, 0);
    }
}

/// A stack run as the pool's queues hold it.
pub struct RunPtr(NonNull<StackRun>);

// SAFETY: a stack run is held by one holder at a time (see `StackRun`), and nothing in it
// is tied to a thread: its stack is `Send`, its body is `Send`, and the frames on its
// stack hold nothing tied to a thread across a `switch` (see `Leave::suspend`).
unsafe impl Send for RunPtr {}

impl RunPtr {
    /// The raw address of this stack run, used as its identity key in `Ready::parked` and
    /// `Socket::cancel_waiter`.
    pub(crate) fn addr(&self) -> usize {
        self.0.as_ptr() as usize
    }

    /// Notes that the time of the wait of this stack run ended (`StackRun::timed_out`).
    ///
    /// # Safety
    ///
    /// The caller took the stack run out of the socket or the channel it was parked in,
    /// under that lock, and has not put it on a queue: it holds it alone.
    pub(crate) unsafe fn note_timed_out(&self) {
        // SAFETY: as the caller guarantees.
        unsafe { (*self.0.as_ptr()).timed_out = true };
    }
}

/// Whether the stack run of `node` waits in a `receive_within` whose timer is `timer`.
/// A timer that the poller took out as its task went on (a send came first) is told
/// after the task may wait again in the same channel, in a `receive` or in a later
/// `receive_within`: that wait is not this timer's.
///
/// The node of an arm of a `select` (`WaitNode::is_arm`) waits with no such timer: the
/// stack run of a `receive_within` that ended may be freed by the time its timer is told,
/// and a `select` that waits in the same channel may have an arm at the address its node
/// had. Such a node is the first field of an `ArmNode`, not of a stack run, and nothing
/// after its node is read.
///
/// # Safety
///
/// The caller holds the lock of a channel and found `node` in one of its lists under
/// it: a stack run is parked there, or an arm of a select waits there, and what either
/// waits for does not change meanwhile.
pub(crate) unsafe fn waits_with(node: *mut WaitNode, timer: TimerId) -> bool {
    // SAFETY: as the caller guarantees; a node that is no arm's is the first field of
    // its stack run.
    unsafe { !WaitNode::is_arm(node) && (*node.cast::<StackRun>()).timer == Some(timer) }
}

/// Wakes the stack run of `node`, which waited in a `receive_within` whose time ended:
/// notes that (`StackRun::timed_out`) and puts it on the queue of the thread that ran it
/// last, where its count in `running` becomes the queue's (`Run::deliver_socket`).
///
/// # Safety
///
/// The caller holds the lock of the channel the stack run was parked in and took `node`,
/// the pointer the list held, out of the channel's list under it, and the stack run
/// waits with a timer (`waits_with`), so `StackRun::timed_run` is its run, which lives:
/// its task waits, and takes the channel's lock before it goes on
/// (`Here::receive_within`), as for a task parked in a socket (`net::Socket::park`).
pub(crate) unsafe fn wake_timed_out(node: *mut WaitNode) {
    let stack_run = node.cast::<StackRun>();
    // SAFETY: as the caller guarantees: this thread holds the stack run, whose node is
    // its first field, and its run lives.
    unsafe {
        (*stack_run).timed_out = true;
        let at = (*stack_run).thread;
        let run = &*(*stack_run).timed_run;
        run.deliver_socket(at, RunPtr(NonNull::new_unchecked(stack_run)));
    }
}

/// A non-owning reference to a stack run. Its task uses it to suspend.
/// Cancellation uses it to find the channel of a suspended task.
#[derive(Clone, Copy)]
pub struct Leave(NonNull<StackRun>);

// SAFETY: as for `RunPtr`: the `Here` that holds it is on the stack run's own stack, and
// moves between threads with it. A channel registration may read its
// wait only under the parked lock, which also guards resumption.
unsafe impl Send for Leave {}

/// The start of every stack run: runs each body it is given, then switches back to the
/// thread that resumed it with `FINISHED`, and waits there for the next body.
///
/// # Safety
///
/// `arg` is the stack run whose stack this runs on, made by `StackRun::make`, and each
/// switch to it comes from `Run::resume` with a body set.
unsafe extern "C" fn stack_run_main(arg: *mut (), _: u64) -> ! {
    let me = arg as *mut StackRun;
    loop {
        // SAFETY: the thread that resumed the stack run holds it, and set its body before
        // the switch (`Run::start`); nothing else reads it meanwhile.
        let body = unsafe { (*me).body.take() }.expect("a stack run starts with a body");
        // SAFETY: `me` is not null: it is the stack run's own address.
        body(Some(Leave(unsafe { NonNull::new_unchecked(me) })));
        // The body ended and its frames are gone; this frame holds only `me`. The thread
        // that resumed the stack run gets it back with `FINISHED`.
        // SAFETY: `back` is the `sp` the resuming thread stored in its `switch`, whose
        // frames wait there; a later `Run::start` resumes this frame once with a new body.
        let m = unsafe {
            tsan_leave(me);
            switch::switch(&raw mut (*me).sp, (*me).back, FINISHED)
        };
        debug_assert_eq!(m, RESUME);
    }
}

impl StackRun {
    /// A stack run bound permanently to a slot of `Run::slots` (`Plan 090 Step 3`).
    /// Its initial `SAVED_BYTES` frame is prepared into `saved` without touching the slot
    /// memory yet, so sharing an occupied slot cannot race with another task's stack.
    fn make_in_slot(id: usize, slot: Arc<Mutex<SlotState>>, low: usize, top: *mut u8) -> RunPtr {
        let run = Box::into_raw(Box::new(StackRun {
            node: WaitNode::default(),
            sp: 0,
            back: 0,
            waits: None,
            timed_out: false,
            timer: None,
            timed_run: std::ptr::null(),
            live_at: None,
            thread: 0,
            handoff: None,
            body: None,
            backing: StackBacking::Slot { id, slot, low, top },
            saved: None,
            foreign_sp: 0,
            task_tree: TaskTree::root(),
            cancel_ready: true,
            in_parked: false,
            // SAFETY: creating a fiber has no precondition.
            #[cfg(rift_tsan)]
            fiber: unsafe { tsan::__tsan_create_fiber(0) },
            #[cfg(rift_tsan)]
            back_fiber: std::ptr::null_mut(),
        }));
        let (sp, bytes) = switch::prepare_saved(top, stack_run_main, run as *mut ());
        // SAFETY: `run` came from `Box::into_raw` above, and only this thread holds it.
        unsafe {
            (*run).sp = sp;
            (*run).saved = Some((sp, bytes));
        }
        // SAFETY: `Box::into_raw` never returns null.
        RunPtr(unsafe { NonNull::new_unchecked(run) })
    }

    /// A stack run with its own dedicated `Stack` (used for the single-threaded scheduler
    /// stack, which resumes other stack runs while active, or as a fallback if the slot
    /// arena cannot be reserved). `None` when the system refuses the stack.
    fn make_dedicated() -> Option<RunPtr> {
        let stack = Stack::new(STACK_RUN_BYTES)?;
        let top = stack.top();
        let run = Box::into_raw(Box::new(StackRun {
            node: WaitNode::default(),
            sp: 0,
            back: 0,
            waits: None,
            timed_out: false,
            timer: None,
            timed_run: std::ptr::null(),
            live_at: None,
            thread: 0,
            handoff: None,
            body: None,
            backing: StackBacking::Dedicated(stack),
            saved: None,
            foreign_sp: 0,
            task_tree: TaskTree::root(),
            cancel_ready: true,
            in_parked: false,
            // SAFETY: creating a fiber has no precondition.
            #[cfg(rift_tsan)]
            fiber: unsafe { tsan::__tsan_create_fiber(0) },
            #[cfg(rift_tsan)]
            back_fiber: std::ptr::null_mut(),
        }));
        // SAFETY: `top` is the top of the stack the stack run owns, 16-byte aligned, and
        // nothing runs on it; `available()` held for `stack_runs` to be on.
        let sp = unsafe { switch::prepare(top, stack_run_main, run as *mut ()) };
        // SAFETY: `run` came from `Box::into_raw` above, and only this thread holds it.
        unsafe { (*run).sp = sp };
        // SAFETY: `Box::into_raw` never returns null.
        Some(RunPtr(unsafe { NonNull::new_unchecked(run) }))
    }

    /// The home run of a run on one thread: what runs on the stack of the thread that
    /// called the run, the entry and the jobs left when it returned (`vm::run_alone`). It
    /// has no stack of its own. While no task waits it is never suspended; when it must
    /// wait, it switches to a stack run that runs the run's queue (`Here::suspend`), and
    /// it is a stack run like any other from then on, until it finishes
    /// (`Run::hand_over`).
    pub fn home() -> HomeRun {
        let run = Box::new(StackRun {
            node: WaitNode::default(),
            sp: 0,
            back: 0,
            waits: None,
            timed_out: false,
            timer: None,
            timed_run: std::ptr::null(),
            live_at: None,
            thread: 0,
            handoff: None,
            body: None,
            backing: StackBacking::Home,
            saved: None,
            foreign_sp: 0,
            task_tree: TaskTree::root(),
            cancel_ready: true,
            in_parked: false,
            // SAFETY: reading this thread's fiber has no precondition.
            #[cfg(rift_tsan)]
            fiber: unsafe { tsan::__tsan_get_current_fiber() },
            #[cfg(rift_tsan)]
            back_fiber: std::ptr::null_mut(),
        });
        HomeRun(NonNull::from(Box::leak(run)))
    }

    /// Frees a stack run that is not running and holds no body: one that finished, so the
    /// frame on its stack (`stack_run_main`'s) owns nothing.
    ///
    /// # Safety
    ///
    /// `run` came from `StackRun::make`, finished its last body, and no one else holds it.
    unsafe fn free(run: RunPtr) {
        // SAFETY: as the caller guarantees.
        let run = unsafe { Box::from_raw(run.0.as_ptr()) };
        debug_assert!(run.body.is_none() && run.waits.is_none() && run.live_at.is_none());
        // SAFETY: the fiber of a stack run that runs nowhere.
        #[cfg(rift_tsan)]
        unsafe {
            tsan::__tsan_destroy_fiber(run.fiber)
        };
        drop(run);
    }
}

/// The home run of a run on one thread (`StackRun::home`), which the run's caller holds
/// and frees after the run.
pub struct HomeRun(NonNull<StackRun>);

impl HomeRun {
    /// The home run, as the `Here` of the thread that called the run holds it.
    pub fn leave(&self) -> Leave {
        Leave(self.0)
    }
}

impl Drop for HomeRun {
    fn drop(&mut self) {
        // SAFETY: `home` leaked the box, and the run that used the home run returned:
        // it is in no list and runs nowhere.
        let run = unsafe { Box::from_raw(self.0.as_ptr()) };
        debug_assert!(run.waits.is_none() && run.live_at.is_none());
        drop(run);
    }
}

impl Leave {
    /// Whether this is the home run of a run on one thread (`StackRun::home`).
    fn is_home(self) -> bool {
        // SAFETY: the task that runs on the stack run holds it.
        unsafe { matches!((*self.0.as_ptr()).backing, StackBacking::Home) }
    }

    /// The lowest usable byte (above the guard page) of this stack run's stack, or `None`
    /// for a home run on the OS thread stack.
    fn stack_low(self) -> Option<usize> {
        // SAFETY: the task that runs on the stack run holds it.
        unsafe {
            match &(*self.0.as_ptr()).backing {
                StackBacking::Home => None,
                StackBacking::Dedicated(s) => Some(s.low()),
                StackBacking::Slot { low, .. } => Some(*low),
            }
        }
    }

    /// Swaps `StackRun::foreign_sp`, returning the previous value.
    fn swap_foreign_sp(self, sp: u64) -> u64 {
        // SAFETY: the task that runs on the stack run holds it exclusively.
        unsafe { std::mem::replace(&mut (*self.0.as_ptr()).foreign_sp, sp) }
    }

    /// The thread of the pool that runs this stack run (`StackRun::thread`).
    pub fn thread(self) -> usize {
        // SAFETY: the task that runs on the stack run holds it.
        unsafe { (*self.0.as_ptr()).thread }
    }

    /// Whether the time of the wait this stack run was resumed from ended
    /// (`StackRun::timed_out`), which this clears.
    fn take_timed_out(self) -> bool {
        // SAFETY: the task that runs on the stack run holds it.
        unsafe { std::mem::take(&mut (*self.0.as_ptr()).timed_out) }
    }

    /// Records the suspending task's subtree and cancelability on its `StackRun` before switch.
    fn set_task(self, tree: TaskTree, cancel_ready: bool) {
        // SAFETY: the task that runs on the stack run holds it exclusively.
        unsafe {
            (*self.0.as_ptr()).task_tree = tree;
            (*self.0.as_ptr()).cancel_ready = cancel_ready;
        }
    }

    /// Lets go of the task `set_task` recorded, once this stack run is resumed. The pool
    /// keeps a finished stack run as a spare, and a reference to its last task there would
    /// hide a cycle through that task from the cycle collector.
    fn clear_task(self) {
        // SAFETY: the task that runs on the stack run holds it exclusively.
        unsafe { (*self.0.as_ptr()).task_tree = TaskTree::root() };
    }

    /// Sets the timer of the wait this stack run is about to be suspended in, or clears
    /// it after the wait (`StackRun::timer`).
    fn set_timer(self, timer: Option<TimerId>) {
        // SAFETY: the task that runs on the stack run holds it.
        unsafe { (*self.0.as_ptr()).timer = timer };
    }

    /// `set_timer` for a `receive_within` of a task of `run`, with the run the thread of
    /// the timer delivers the stack run to (`StackRun::timed_run`); `None` clears both.
    fn set_timed(self, timed: Option<(TimerId, &Run<'_>)>) {
        let (timer, run) = match timed {
            Some((timer, run)) => (Some(timer), std::ptr::from_ref(run).cast()),
            None => (None, std::ptr::null()),
        };
        // SAFETY: the task that runs on the stack run holds it.
        unsafe {
            (*self.0.as_ptr()).timer = timer;
            (*self.0.as_ptr()).timed_run = run;
        }
    }

    /// Whether a thread resumed this stack run: false only for a home run that never
    /// waited.
    fn was_resumed(self) -> bool {
        // SAFETY: as in `is_home`.
        unsafe { (*self.0.as_ptr()).back != 0 }
    }

    /// Suspends the stack run this task runs on until what it waits for (`waits`) can go
    /// on or the run stops: switches to the thread that resumed it, which puts it in the
    /// list of waiters of the task or the channel (`Run::park`). Returns on the thread
    /// that resumes it.
    ///
    /// # Safety
    ///
    /// Called by the task that runs on this stack run, from a frame on its stack, which
    /// holds nothing tied to a thread across the switch (see the comment at the switch).
    /// A thread resumed it before (`was_resumed`).
    unsafe fn suspend(self, waits: Wait) {
        let me = self.0.as_ptr();
        // SAFETY: the stack run runs, so this thread holds it alone.
        unsafe { (*me).waits = Some(waits) };
        // SAFETY: what is live across this switch, in the frames of the stack run from
        // this one down to `stack_run_main`, or to the caller of the run for the home run
        // (in typed mode, the frames `rt_wait` and `nested_run` are in, or those of
        // `rt_channel`: `Here::wait_running` or `Here::channel_wait`,
        // `typed_rt::wait_pending`,
        // `wait_then_outcome`, the closure of `with_context` and its `catch_unwind`,
        // `rt_wait`, the machine code's frames and the entry stub's, `typed_rt::call`,
        // `run_on`, `nested_run` and the job's frames again for each job a `wait` runs
        // nested, then `vm::Machine::typed_call`, `run_typed_entry`, `Machine::run`,
        // `vm::run_job`, the `catch_unwind` of `vm::run_queued` or of the entry, and the
        // body; in `tir` mode, `Here::wait_running`, the loop of `tir::run` with its
        // `State` and `Env`, `Interpreter::call`, and `Machine::typed_call` down to the
        // body; in `off` mode, `Here::wait_running`, `Machine::wait_pending`,
        // `run_until_error`, `interpret`, and `Machine::run` down to the body; for a slow
        // effect, `Here::in_flight` and `Here::effect` with the effect's arguments and
        // the closure `unused`, which borrow the caller's frames, `vm::call_extern`,
        // and then `rt_extern` or `rt_value_extern` with the closure of `with_context`
        // in typed mode, the loop of `tir::run` in `tir` mode, or
        // `Machine::call_builtin` or `Machine::call_value` in `off` mode, down to the
        // body as above), and why none is tied to this thread:
        //
        // - `&Run`, `&Workspace`, `&Tables`, and `&EntryCode` name data that outlives the
        //   pool and that threads share (`Sync`); `Run` takes its locks only inside its
        //   methods, and no method is on these frames.
        // - The `Here` (`&mut dyn Effects` in each `Context` and `Machine`), the
        //   `Context`s, the `Machine`, its `Typed` and its `RunStack`s, the `Vec`s of
        //   arguments, the result slots, the counters, the last `Err`, the frames of
        //   machine code and their `SlotPtr`s are on this stack run's stacks or owned by
        //   its frames: no other thread reaches them while it is suspended, so each
        //   `&mut` stays unique.
        // - `Task`s, `Channel`s, `Value`s, `TaskId`s, `EntryCode`s, and `Stack`s are
        //   `Send`.
        // - No lock is held: `Mutex`es and `RwLock`s are taken only inside calls that
        //   return before this one, and no frame here holds a `RefCell` borrow.
        // - No thread-local: the only one these frames reach is the spare stacks of
        //   `RunStack`, through `RunStack::get` and `give_back`, which are not inlined and
        //   compute its address in each call, after this switch on the thread that
        //   resumed the stack run.
        // - A panic does not cross the switch: each runtime function catches its own, the
        //   job's and the entry's `catch_unwind` are on this stack, and `stack_run_main`
        //   is `extern "C"`.
        // - The home run's frames below the run (the caller's) wait in the call of the
        //   run, which returns only after the home run finished (`Run::hand_over`); a run
        //   on one thread never leaves the thread, so they are resumed on it.
        // - `back` is the `sp` the thread that resumed this stack run stored in its
        //   `switch`, on this thread, before it switched here.
        let m = unsafe {
            tsan_leave(me);
            switch::switch(&raw mut (*me).sp, (*me).back, SUSPENDED)
        };
        debug_assert_eq!(m, RESUME);
        // SAFETY: resumed, so this thread holds the stack run alone again; the list that
        // held it was taken (`Task::finish`, `Task::take_waiters`, a channel operation, or
        // `Channel::remove`).
        unsafe { (*me).waits = None };
    }
}

/// The first task that made the run stop (by its token, `Here::token`), and its error or
/// its panic, when it ran on a thread of the pool.
#[derive(Default)]
struct Cause {
    owner: Option<u64>,
    trap: Option<Trap>,
    panic: Option<Box<dyn Any + Send>>,
}

/// How many rounds `Run::wait_for` checks a task before it blocks: some microseconds,
/// less than a thread takes to block and be woken.
const SPINS: u32 = 1 << 12;

/// The token of the entry's task.
pub const ROOT: u64 = 0;

/// How many threads of a pool look for work at once before they sleep (`Run::spin`).
const SPINNERS: usize = 2;

/// Each unsuccessful round reads every worker queue. Limit those reads
/// when a few tasks exchange messages in a large pool. Workers waiting
/// for a slow effect still use the separate time limit below.
const SPIN_ROUNDS: u32 = 64;

/// How long a thread looks for work while slow effects are in flight (`Run::spin`).
const FLIGHT_SPIN: std::time::Duration = std::time::Duration::from_micros(50);

/// What a run shares between its tasks: the host, one effect at a time, the budget of
/// steps, and the queue of jobs.
pub struct Run<'h> {
    host: Mutex<&'h mut dyn Host>,
    /// The steps remaining in a run with a limit. Unused without a limit.
    budget: AtomicU64,
    /// The step limit, or `u64::MAX` for none.
    max_steps: u64,
    holders: Holders,
    /// The lock of `changed`.
    steps_lock: Mutex<()>,
    /// For a test: runs in `take_steps` between a take that found the budget empty and
    /// the comparison of the counts of `Holders`.
    #[cfg(test)]
    between_take_and_count: Mutex<Option<fn(&Run<'_>)>>,
    /// For a test: runs in `take_steps` between the comparison of the counts of `Holders`
    /// that found them equal and the take after it.
    #[cfg(test)]
    between_count_and_take: Mutex<Option<fn(&Run<'_>)>>,
    /// Steps came back, a task stopped holding steps, or the run is stopping.
    changed: Condvar,
    /// A task found the run over its limit.
    over: AtomicBool,
    /// The run is stopping: each task stops at its next chunk of steps, effect, or
    /// blocked `wait`.
    stopping: AtomicBool,
    /// The threads the run may use, the calling thread included.
    tasks: usize,
    pool: Mutex<Pool>,
    /// Each thread's ready stack runs, by the thread's index in the pool (the caller's
    /// thread is 0).
    queues: Arc<[Ready]>,
    /// The threads that run work they took (`next_work`) or the entry's task
    /// (`begin_work`), and the stack runs on the queues (see `settle`).
    running: AtomicUsize,
    /// The threads that sleep for work.
    sleepers: Arc<Sleepers>,
    /// The threads that look for work before they sleep (`spin`).
    spinning: AtomicUsize,
    /// How many jobs are on the queue, for a thread that looks for work without the
    /// pool's lock; set under it.
    jobs_len: AtomicUsize,
    /// A task finished, a thread finished a job, or the run is stopping.
    settled: Condvar,
    /// The threads of the pool started.
    started: AtomicBool,
    cause: Mutex<Cause>,
    next_token: AtomicU64,
    /// How many tasks block in `wait_for`.
    blocked: AtomicUsize,
    /// Jobs run on stack runs of their own, and a `wait` leaves its thread
    /// (`Run::with_stack_runs`).
    stack_runs: bool,
    /// A task that computes gives up its thread now and then (`Here::end_slice`).
    slices: bool,
    /// The host records or replays the order of channel operations
    /// (`Host::orders_channels`): each operation goes to it.
    orders: bool,
    /// For a host that records how a run stopped, or replays a trace of a run that did
    /// not end well (`Host::counts`): what the run keeps for it. `None` in every other
    /// run, whose tasks run without `Counted`. Behind a pointer: the fields of a `Run`
    /// that every run reads stay where they were before a run could count.
    counts: Option<Box<Counts>>,
    /// In a replay: a channel operation with no line left waits as a call that never
    /// ends (`Host::ends_waits`).
    ends_waits: bool,
    /// How the calls of the `net` effect are made (`Host::sockets`), read once.
    sockets: Sockets,
    /// The host observes what each task does (`Host::observes`, `rift trace`), read once.
    /// A run whose host does not tests this flag at a spawn and at the end of a task, and,
    /// when it records, at each channel operation.
    observes: bool,
    /// Every task waited and none could go on: the run stops, and each waiting task
    /// leaves with `EVERY_TASK_WAITS`.
    deadlocked: AtomicBool,
    /// The tasks that waited when every task waited, each with its call stack.
    waiting: Mutex<Vec<Waiting>>,
    /// On one thread: a task waited, so the queue is the pool's and the stack runs are on
    /// (`Here::suspend`). Only the run's one thread reads and writes it.
    switched: AtomicBool,
    /// The run has one thread and no task waited (`alone`): one flag for the paths that
    /// test both.
    alone: AtomicBool,
    /// On one thread, after `switched`: the stack run that runs the queue while the home
    /// run is suspended, or null.
    scheduler: AtomicPtr<StackRun>,
    /// The slow effects in flight (`Flight`), from their start until their task took
    /// their end, for a stop to abandon.
    flights: Mutex<Vec<Arc<Flight>>>,
    /// How many flights are in that list, for a thread that looks for work (`spin`).
    flying: AtomicUsize,
    /// How many threads are in a C function that the program called.
    in_c: AtomicUsize,
    /// Whether a thread went to sleep and left the host's output in its buffer
    /// (`next_work`), because nothing waited for the world then.
    unflushed: AtomicBool,
    /// How many tasks wait in a call that never ends, in a replay of a run that did not
    /// end well: an effect (`Begun::Never`), a `select` (`SelectTurn::Never`), a
    /// `receive_within` (`TimedReceive::Never`), a channel operation (`Turn::Never` in
    /// a run with `ends_waits`, counted in `Counted::try_channel` and never counted
    /// down: the wait ends with the run),
    /// or a task past the place where the recorded run stopped it (`Here::wait_past`).
    never: AtomicUsize,
    /// The sockets the run made (`Here::adopt`), which a stop closes, and how many of them
    /// lived when the list was last cut down.
    sockets_made: Mutex<(Vec<WeakSocket>, usize)>,
    /// Handle-scoped cycle collector for cyclic `Channel` and `Task` graphs.
    cycles: crate::cycle::Cycles,
    /// The entry's call returned (`entry_returned`).
    returned: AtomicBool,
    /// The entry returned `Unit` or `Ok` (`entry_returned`).
    returned_well: AtomicBool,
    /// A replay stopped because its trace ended while tasks waited on the network
    /// (`trace_ended`).
    trace_ended: AtomicBool,
    /// The entry returned while tasks waited on the network and nothing else could go on
    /// (`STRANDED`): the run stopped.
    stranded: AtomicBool,
    /// How many tasks wait with a timer set: in `sleep_ms`, or in a call with a time
    /// limit. Each counts in `running` as `SOCKET` too. A task counts here from before it
    /// counts there until after it was resumed.
    timed: AtomicU64,
    /// In a run that audits proofs (plan 097): answers with a report when a run-time
    /// error started at a site the engine proved (`stops::audit::judge`).
    judge: Option<Judge<'h>>,
    /// The first such report. The run panics with it when it ends (`vm::end_run`).
    defect: Mutex<Option<String>>,
    /// How many stack runs are aside (`Pool::aside`), for a thread that looks for work
    /// and for a task that asks whether another can run (`Here::gives_a_turn`).
    aside: AtomicUsize,
    /// The carriers whose job no thread took yet (`carry`), each with the task its job
    /// finishes. A pair leaves when a thread takes the carrier's job (`finishes`), and
    /// all leave when a stop drops the jobs on the queue (`next_work`).
    carriers: Mutex<Vec<(Task, Task)>>,
    /// How many carriers are in that list, for `finishes`.
    carried: AtomicUsize,
    /// The nodes of the `wait` arms of the run's `select`s.
    watch_nodes: WatchNodes,
    /// Fixed-reservation stack slot pool shared by all worker `StackRun`s of this run
    /// (`Plan 090 Step 3`).
    slots: StackSlots,
    /// Fast path: `false` until the first `cancel<T>` in this run, so runs without
    /// cancellation pay a single relaxed/acquire load.
    any_cancelled: AtomicBool,
    /// Whether the host is a `ReplayHost` (`host.replay_cancel(&root).is_some()`).
    replaying: bool,
    /// Stack runs currently parked in `Wait::Cancel(target)` waiting for `target.live() == 0`.
    cancel_waiters: Mutex<Vec<(TaskTree, RunPtr, usize)>>,
    /// Optional runtime capability sandbox read once from `Host::sandbox()`.
    sandbox: Option<Arc<crate::sandbox::Sandbox>>,
    /// Optional cooperative wall-clock timeout in milliseconds (live or replay).
    timeout_ms: Option<u64>,
    /// Set to `true` when the wall-clock timeout watchdog stops this run.
    timed_out: AtomicBool,
    /// Run-wide cancellation token signaled on timeout so single-threaded blocking effects stop.
    run_cancel: Cancel,
}

/// What judges each run-time error of a run that audits proofs.
pub type Judge<'h> = Box<dyn Fn(&Trap) -> Option<String> + Send + Sync + 'h>;

/// What one change of `Run::timed` adds to its high half, which counts the changes.
const TIMED_CHANGE: u64 = 1 << 32;

/// Sends a thread back to a stack run it took from the queue, or starts one.
fn resume_switch(run: &RunPtr) -> u64 {
    let p = run.0.as_ptr();
    // SAFETY: this thread took the stack run (from a queue, or as a spare or a new one
    // with a body set), so it holds it alone. Its `sp` is the one `prepare` made or the
    // one its last `switch` stored, and its stack is alive. The frames of this thread
    // stay as they are until the stack run switches back to `back`, with `SUSPENDED`
    // or `FINISHED`.
    unsafe {
        tsan_enter(p);
        switch::switch(&raw mut (*p).back, (*p).sp, RESUME)
    }
}

/// Locks `m`; a thread that panicked while it held the lock left what it guards whole,
/// and the panic reaches the caller of the run.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    crate::channel::lock(m)
}

impl<'h> Run<'h> {
    /// A run with `host`, the step limit `max_steps`, and up to `tasks` threads. The
    /// entry's task holds steps.
    pub fn new(host: &'h mut dyn Host, max_steps: Option<u64>, tasks: usize) -> Run<'h> {
        assert!(tasks >= 1, "a run uses at least one thread");
        let limit = host.step_limit(max_steps);
        let max_steps = limit.unwrap_or(u64::MAX);
        let counts = Counts::of(host.counts());
        let ends_waits = host.ends_waits();
        let orders = host.orders_channels();
        let sockets = host.sockets();
        let observes = host.observes();
        let replaying = host.replay_cancel(&TaskId::root()).is_some();
        let sandbox = host.sandbox();
        let timeout_ms = host.timeout_ms();
        Run {
            host: Mutex::new(host),
            budget: AtomicU64::new(max_steps),
            max_steps,
            counts,
            ends_waits,
            holders: Holders {
                limited: limit.is_some(),
                holding: AtomicU64::new(1),
                waiting: AtomicUsize::new(0),
            },
            steps_lock: Mutex::new(()),
            #[cfg(test)]
            between_take_and_count: Mutex::new(None),
            #[cfg(test)]
            between_count_and_take: Mutex::new(None),
            changed: Condvar::new(),
            over: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            tasks,
            pool: Mutex::new(Pool {
                jobs: VecDeque::new(),
                jobs_limit: LEAST_JOBS_LIMIT,
                left: Vec::new(),
                live: Vec::new(),
                spares: Vec::new(),
                closed: false,
                woken: 0,
                aside: Aside::default(),
            }),
            aside: AtomicUsize::new(0),
            queues: (0..tasks).map(|_| Ready::new()).collect(),
            running: AtomicUsize::new(0),
            sleepers: Arc::default(),
            spinning: AtomicUsize::new(0),
            jobs_len: AtomicUsize::new(0),
            settled: Condvar::new(),
            started: AtomicBool::new(false),
            cause: Mutex::new(Cause::default()),
            next_token: AtomicU64::new(ROOT + 1),
            blocked: AtomicUsize::new(0),
            stack_runs: false,
            slices: false,
            orders,
            sockets,
            observes,
            deadlocked: AtomicBool::new(false),
            waiting: Mutex::new(Vec::new()),
            switched: AtomicBool::new(false),
            alone: AtomicBool::new(tasks == 1),
            scheduler: AtomicPtr::new(std::ptr::null_mut()),
            flights: Mutex::new(Vec::new()),
            flying: AtomicUsize::new(0),
            in_c: AtomicUsize::new(0),
            unflushed: AtomicBool::new(false),
            never: AtomicUsize::new(0),
            sockets_made: Mutex::new((Vec::new(), 0)),
            cycles: crate::cycle::Cycles::new(),
            returned: AtomicBool::new(false),
            returned_well: AtomicBool::new(false),
            trace_ended: AtomicBool::new(false),
            stranded: AtomicBool::new(false),
            timed: AtomicU64::new(0),
            judge: None,
            defect: Mutex::new(None),
            carriers: Mutex::new(Vec::new()),
            carried: AtomicUsize::new(0),
            watch_nodes: WatchNodes::new(),
            slots: StackSlots::new(),
            any_cancelled: AtomicBool::new(false),
            replaying,
            cancel_waiters: Mutex::new(Vec::new()),
            sandbox,
            timeout_ms,
            timed_out: AtomicBool::new(false),
            run_cancel: Cancel::default(),
        }
    }

    /// Optional runtime capability sandbox attached to this run.
    pub fn sandbox(&self) -> Option<&crate::sandbox::Sandbox> {
        self.sandbox.as_deref()
    }

    /// Optional cooperative wall-clock timeout in milliseconds for this run.
    pub fn timeout_ms(&self) -> Option<u64> {
        self.timeout_ms
    }

    /// Whether the wall-clock timeout watchdog stopped this run.
    pub fn timed_out(&self) -> bool {
        self.timed_out.load(Ordering::Acquire)
    }

    /// Stops this run due to a wall-clock timeout, waking every parked task, cancelling
    /// in-flight effects and timers, and closing all sockets.
    pub fn stop_timeout(&self) {
        self.timed_out.store(true, Ordering::Release);
        self.run_cancel.stop();
        self.stopping.store(true, Ordering::Release);
        self.abandon_flights();
        self.close_sockets();
        poller::expire_owned(self.owner());
        {
            let _h = lock(&self.steps_lock);
            self.changed.notify_all();
        }
        let _p = lock(&self.pool);
        self.settled.notify_all();
    }

    /// The run with `judge` for the run-time errors of its tasks: a run that audits
    /// proofs.
    pub fn judged_by(mut self, judge: Judge<'h>) -> Run<'h> {
        self.judge = Some(judge);
        self
    }

    /// Whether the run audits proofs. A run that does not takes no lock for it.
    pub fn audits(&self) -> bool {
        self.judge.is_some()
    }

    /// In a run that audits proofs: judges `trap`, the run-time error that ended a task
    /// or the entry. A stop at a proved site is written to stderr now, since the task
    /// may be one nobody waits for and the run may go on for long, and kept for the
    /// end of the run.
    pub fn audit(&self, trap: &Trap) {
        let Some(report) = self.judge.as_ref().and_then(|judge| judge(trap)) else {
            return;
        };
        let mut defect = lock(&self.defect);
        if defect.is_none() {
            eprintln!("rift: {report}");
            *defect = Some(report);
        }
    }

    /// The first report of `audit`, if any.
    pub fn take_defect(&self) -> Option<String> {
        lock(&self.defect).take()
    }

    /// A task starts to wait with a timer set (`timed`).
    fn timed_enter(&self) {
        self.timed.fetch_add(TIMED_CHANGE + 1, Ordering::SeqCst);
    }

    /// A task that waited with a timer set was resumed, or did not wait after all.
    fn timed_leave(&self) {
        self.timed.fetch_add(TIMED_CHANGE - 1, Ordering::SeqCst);
    }

    /// A number that names this run among the runs of the process while it lives: the
    /// owner of its timers (`poller::set`, `poller::expire_owned`).
    fn owner(&self) -> usize {
        std::ptr::from_ref(self).addr()
    }

    /// This run with its jobs on stack runs when it has more than one thread and this
    /// process can switch stacks (`switch::available`), in every mode. This is the one
    /// place that decides it: a run without stack runs blocks a thread in a `wait` for a
    /// task that runs on another (`Here::wait_blocking`).
    pub fn with_stack_runs(mut self) -> Run<'h> {
        self.stack_runs = self.tasks > 1 && switch::available();
        self.slices = self.stack_runs;
        self
    }

    /// This run without slices (`Here::end_slice`): a task leaves its thread only where it
    /// waits. For a program that calls C, where a library can need one thread.
    pub fn without_slices(mut self) -> Run<'h> {
        self.slices = false;
        self
    }

    /// Whether jobs run on stack runs (`with_stack_runs`), or, on one thread, a task
    /// waited (`switched`).
    pub fn stack_runs(&self) -> bool {
        self.stack_runs || self.switched()
    }

    /// On one thread: whether a task waited, so the queue is the pool's (`Here::suspend`).
    pub fn switched(&self) -> bool {
        self.switched.load(Ordering::Relaxed)
    }

    /// Whether the run has one thread and no task waited yet (`switched`): no other
    /// thread or stack run reaches a task, and the queue is the entry's `Here`'s.
    #[inline]
    fn alone(&self) -> bool {
        self.alone.load(Ordering::Relaxed)
    }

    /// Whether the run stopped because every task waited.
    pub fn deadlocked(&self) -> bool {
        self.deadlocked.load(Ordering::Acquire)
    }

    /// Keeps a task that waited when every task waited.
    pub fn add_waiting(&self, w: Waiting) {
        lock(&self.waiting).push(w);
    }

    /// The tasks that waited when every task waited, by their ids.
    pub fn take_waiting(&self) -> Vec<Waiting> {
        let mut all = std::mem::take(&mut *lock(&self.waiting));
        all.sort_by(|a, b| a.task.cmp(&b.task));
        all
    }

    /// The `Here` of the entry's task, on the thread that runs it.
    pub fn root(&self) -> Here<'_, 'h> {
        self.root_with(false)
    }

    /// The `Here` of the entry's task. With `threads`, the run has other threads from its
    /// first `spawn` on (`starts_threads`).
    pub fn root_with(&self, threads: bool) -> Here<'_, 'h> {
        Here {
            run: self,
            levels: vec![Level {
                name: Name::Id(TaskId::root()),
                tree: TaskTree::root(),
                spawned: 0,
                channels: 0,
                sockets: 0,
                replay_cancel: None,
                cancel_ready: true,
            }],
            token: ROOT,
            opens_pool: threads,
            next: None,
            leave: None,
            queue: VecDeque::new(),
            queue_limit: LEAST_JOBS_LIMIT,
            serve: None,
            waited: None,
            ready_next: None,
            ready_aged: false,
            chunks: 0,
            slice_start: 0,
        }
    }

    /// The `Here` of the entry's task on one thread, on `home` (`StackRun::home`), which
    /// runs the queue with `serve` when a task first waits.
    pub fn root_alone<'r>(&'r self, home: &HomeRun, serve: &'r (dyn Fn() + Sync)) -> Here<'r, 'h> {
        let mut here = self.root_with(false);
        if switch::available() {
            here.leave = Some(home.leave());
            here.serve = Some(serve);
        }
        here
    }

    /// The `Here` of a thread that runs a job it took from the queue: it holds steps
    /// until it is dropped. `run_job` gives it the job's id.
    pub fn job_here(&self) -> Here<'_, 'h> {
        self.holders.hold();
        Here {
            run: self,
            levels: Vec::new(),
            token: self.next_token.fetch_add(1, Ordering::Relaxed),
            opens_pool: false,
            next: None,
            leave: None,
            queue: VecDeque::new(),
            queue_limit: LEAST_JOBS_LIMIT,
            serve: None,
            waited: None,
            ready_next: None,
            ready_aged: false,
            chunks: 0,
            slice_start: 0,
        }
    }

    /// The steps the run counted. Include every step taken and not given back, and
    /// one more when the run went over its limit, for the step that found it over.
    pub fn counted(&self) -> u64 {
        if !self.holders.limited {
            // The run joins all workers before it reads their total. A
            // worker that returned another worker's steps can be in debit.
            return self.queues.iter().fold(0u64, |total, queue| {
                total.wrapping_add(queue.steps.load(Ordering::Relaxed))
            });
        }
        let left = self.budget.load(Ordering::Acquire);
        self.max_steps - left + self.over.load(Ordering::Acquire) as u64
    }

    /// Whether each task's own steps are counted (`Host::counts`): the tasks then run
    /// with `Counted`.
    pub fn counts(&self) -> bool {
        self.counts.is_some()
    }

    /// The book of a run whose host records.
    fn book(&self) -> Option<&Mutex<Book>> {
        let counts = self.counts.as_ref()?;
        counts.records.then_some(&counts.book)
    }

    /// For a run whose host records: how its tasks stood when it stopped, once every
    /// task left. `failed` says the run ended with a run-time error. `None` also for a
    /// run that stopped with more tasks than a record lists (`MOST_LISTED`).
    pub fn take_stop(&self, failed: bool) -> Option<Stop> {
        let mut book = lock(self.book()?);
        let by = book.by.take().unwrap_or_else(TaskId::root);
        let mut tasks = std::mem::take(&mut book.stopped);
        let spawned = std::mem::take(&mut book.spawned);
        drop(book);
        let parts: u64 = (tasks.iter().map(|t| t.task.depth() as u64))
            .chain(spawned.values().map(|j| j.parent.depth() as u64 + 1))
            .sum();
        if tasks.len() + spawned.len() > MOST_LISTED || parts > MOST_ID_PARTS {
            return None;
        }
        // A task that was spawned and neither ended nor was stopped in its call had not
        // started.
        let started: HashSet<TaskId> = tasks.iter().map(|t| t.task.clone()).collect();
        for task in spawned.into_values().map(|j| j.id()) {
            if !started.contains(&task) {
                tasks.push(TaskStop {
                    task,
                    lines: 0,
                    spawned: 0,
                    steps: 0,
                    state: crate::host::NOT_STARTED.to_string(),
                    channel: None,
                    waits_for: None,
                    at: None,
                });
            }
        }
        // The task whose own error stopped the run came to that error.
        if failed
            && !self.over()
            && let Some(t) = tasks.iter_mut().find(|t| t.task == by)
            && t.state == crate::host::RUNNING
        {
            t.state = crate::host::ERRORED.to_string();
        }
        tasks.sort_by_cached_key(|t| t.task.parts());
        Some(Stop {
            step_limit: self.over().then_some(self.max_steps),
            by,
            steps: self.counted(),
            tasks,
        })
    }

    /// Whether the run is stopping.
    pub fn stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    /// Whether a task found the run over its limit.
    pub fn over(&self) -> bool {
        self.over.load(Ordering::Acquire)
    }

    /// Lets `start` start the other threads of the run, each when there is work for it,
    /// until the value this returns is dropped, which waits for a call that runs.
    ///
    /// # Safety
    ///
    /// The caller drops that value before anything that `start` borrows ends.
    pub unsafe fn starts_threads(&self, start: &StartThread<'_>) -> impl Drop + use<> {
        struct Stops(Arc<Sleepers>);
        impl Drop for Stops {
            fn drop(&mut self) {
                *lock(&self.0.start) = None;
            }
        }
        // SAFETY: only the lifetime changes. `start_one` calls it with the lock of
        // `Sleepers::start` held and keeps no copy, and `Stops` takes it out under that
        // lock, before what it borrows ends, as the caller guarantees.
        let start = unsafe {
            std::mem::transmute::<&StartThread<'_>, &'static StartThread<'static>>(start)
        };
        *lock(&self.sleepers.start) = Some(start);
        Stops(Arc::clone(&self.sleepers))
    }

    /// The run's first `spawn`: from here on a wakeup that finds no thread asleep starts
    /// one (`wake_one`).
    #[cold]
    #[inline(never)]
    fn open_pool(&self) {
        let absent = self.tasks - 1;
        self.sleepers.absent.store(absent, Ordering::SeqCst);
        self.sleepers.idle.fetch_add(absent, Ordering::SeqCst);
        self.started.store(true, Ordering::Release);
    }

    /// Wakes a thread that sleeps for work. When none sleeps that was not woken already,
    /// starts one, while the run has fewer threads than it may.
    #[inline]
    fn wake_one(&self, p: MutexGuard<'_, Pool>) {
        match self.sleepers.absent.load(Ordering::SeqCst) {
            0 => self.sleepers.work.notify_one(),
            absent => self.wake_or_start(p, absent),
        }
    }

    #[cold]
    #[inline(never)]
    fn wake_or_start(&self, mut p: MutexGuard<'_, Pool>, absent: usize) {
        let asleep = (self.sleepers.idle.load(Ordering::SeqCst)).saturating_sub(absent);
        if asleep > p.woken {
            p.woken += 1;
            self.sleepers.work.notify_one();
            return;
        }
        drop(p);
        if !self.sleepers.start_one(self.tasks) {
            // Another thread changed `absent` and `idle` meanwhile, or the system made no
            // thread: one that sleeps may have looked awake above. With the lock, so that
            // a thread that counted itself in `idle` waits already.
            let _p = lock(&self.pool);
            self.sleepers.work.notify_one();
        }
    }

    /// Whether the threads of the pool can run: a task was spawned, and the run has more
    /// than one thread.
    pub fn started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }

    /// Runs `f` with the host, which no other task uses meanwhile. A host that panicked
    /// before still serves: the panic reaches the caller of the run.
    pub fn host<R>(&self, f: impl FnOnce(&mut dyn Host) -> R) -> R {
        let mut host = lock(&self.host);
        f(&mut **host)
    }

    /// Up to `CHUNK` steps from the budget, or 0 when it is empty.
    fn take(&self) -> u64 {
        let mut left = self.budget.load(Ordering::Relaxed);
        loop {
            let n = left.min(CHUNK);
            if n == 0 {
                return 0;
            }
            match self.budget.compare_exchange_weak(
                left,
                left - n,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return n,
                Err(now) => left = now,
            }
        }
    }

    /// The next chunk for the task with token `token`, which holds steps (see the
    /// module's comment).
    fn take_steps(&self, token: u64) -> Result<u64, String> {
        if !self.stopping() {
            let n = self.take();
            if n > 0 {
                return Ok(n);
            }
            // On one thread no other task holds steps.
            if self.tasks == 1 {
                self.over.store(true, Ordering::Release);
                self.stop_by(token);
                return Err(self.limit_error());
            }
        }
        let mut g = lock(&self.steps_lock);
        let h = &self.holders;
        h.waiting.fetch_add(1, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        let result = loop {
            if self.stopping() {
                break Err(self.limit_error());
            }
            let n = self.take();
            if n > 0 {
                break Ok(n);
            }
            #[cfg(test)]
            let hook = *lock(&self.between_take_and_count);
            #[cfg(test)]
            if let Some(hook) = hook {
                // The other task's wakeup takes the lock this one holds.
                drop(g);
                hook(self);
                g = lock(&self.steps_lock);
            }
            // The three reads below, of `holding`, of the budget, and of `holding`
            // again, must happen in that order, and a processor may make two loads in
            // the other order: on arm64 a load that comes later in the code can read
            // before an earlier one. The budget read then came from before a task gave
            // its steps back, and the count from after it stopped holding: an empty
            // budget with the counts equal, in a run that had 820 steps left (plan
            // 094, from the log of such a run). A fence between the reads keeps them in
            // order.
            fence(Ordering::SeqCst);
            let holding = h.holding.load(Ordering::SeqCst);
            if h.waiting.load(Ordering::SeqCst) == Holders::count(holding) {
                fence(Ordering::SeqCst);
                #[cfg(test)]
                let hook = *lock(&self.between_count_and_take);
                #[cfg(test)]
                if let Some(hook) = hook {
                    hook(self);
                }
                // The steps a task gave back before it stopped holding (`Holders`).
                let n = self.take();
                if n > 0 {
                    break Ok(n);
                }
                // A task started or stopped to hold steps since the comparison: it may
                // have taken the steps this take did not find. Looked at again.
                fence(Ordering::SeqCst);
                if h.holding.load(Ordering::SeqCst) != holding {
                    continue;
                }
                self.over.store(true, Ordering::Release);
                h.waiting.fetch_sub(1, Ordering::SeqCst);
                drop(g);
                self.stop_by(token);
                return Err(self.limit_error());
            }
            g = self.changed.wait(g).unwrap_or_else(PoisonError::into_inner);
        };
        h.waiting.fetch_sub(1, Ordering::SeqCst);
        result
    }

    /// Puts `steps` back in the budget, and wakes the tasks that wait for steps.
    fn give_back(&self, steps: u64) {
        if steps == 0 {
            return;
        }
        self.budget.fetch_add(steps, Ordering::AcqRel);
        // On one thread no other task waits for steps.
        if self.tasks == 1 {
            return;
        }
        // A task that waits for steps counted itself, or sees the steps (`Holders`).
        fence(Ordering::SeqCst);
        if self.holders.waiting.load(Ordering::SeqCst) > 0 {
            let _g = lock(&self.steps_lock);
            self.changed.notify_all();
        }
    }

    /// A task stopped holding steps: it waits for another task, or it ended. On one
    /// thread the entry's task is the only one, and no task waits for steps after it.
    fn release(&self) {
        crate::loan::settle();
        if self.tasks == 1 || !self.holders.limited {
            return;
        }
        self.holders.let_go();
        // As in `give_back`.
        fence(Ordering::SeqCst);
        if self.holders.waiting.load(Ordering::SeqCst) > 0 {
            let _g = lock(&self.steps_lock);
            self.changed.notify_all();
        }
    }

    /// Makes the run stop, for the task with token `token` if no task did before. Each
    /// task that runs sees it at its next chunk of steps, effect, or wait; the stack runs
    /// that are parked are woken when the run settles (`settle_locked`).
    pub fn stop_by(&self, token: u64) {
        {
            let mut c = lock(&self.cause);
            c.owner.get_or_insert(token);
        }
        // On one thread no other task waits until one did (`switched`).
        if self.alone() {
            self.stopping.store(true, Ordering::Release);
            self.close_sockets();
            return;
        }
        self.stopping.store(true, Ordering::Release);
        self.abandon_flights();
        self.close_sockets();
        // Every timer of the run ends now. One set after this is set by a task that
        // then finds the run stopping, before it waits: the flag was set before this
        // took the lock of the timers, which the task took to set its timer.
        poller::expire_owned(self.owner());
        // Each lock is taken before its condition is told, so a thread that saw the run
        // not stopping and is about to wait is woken.
        {
            let _h = lock(&self.steps_lock);
            self.changed.notify_all();
        }
        let _p = lock(&self.pool);
        self.settled.notify_all();
    }

    /// The run settled (`settle_locked`) while stack runs live: no thread runs work and no
    /// stack run is ready, so each of them is parked, and none is resumed while this
    /// thread holds the pool's lock. Takes each out of the list it waits in and puts it on
    /// the queue of thread `at`; each leaves through its own stop path, as the run is
    /// stopping.
    fn wake_live(&self, p: &mut Pool, at: usize) {
        let mut woken: Vec<*mut StackRun> = Vec::new();
        for r in &p.live {
            let run = r.0.as_ptr();
            // SAFETY: every live stack run is parked, and none is resumed until this
            // function puts it on a queue, after this loop: what it waits for (`waits`)
            // stays as it is meanwhile.
            match unsafe { (*run).waits.as_ref() } {
                Some(Wait::Task(task)) => {
                    let mut node = task.take_waiters();
                    while !node.is_null() {
                        // SAFETY: this thread took the list, and holds its nodes; the
                        // next is read before an arm's node is given up.
                        let next = unsafe { WaitNode::next(node) };
                        // SAFETY: as above; an arm's node is claimed once, here.
                        match unsafe { WaitNode::is_arm(node) } {
                            false => woken.push(node.cast()),
                            true => woken
                                .extend(unsafe { claim_watch(node) }.map(|owner| owner.0.as_ptr())),
                        }
                        node = next;
                    }
                }
                // Its nodes stay where they are: the task takes them out when it goes
                // on (`Here::unregister`). A select with a time counts in `running`, so
                // this one has none, and no event claimed it: it would be on a queue.
                Some(Wait::Select { sel, .. }) => {
                    if sel.fire() {
                        woken.push(run);
                    }
                }
                // Unlinked once: a later `remove` of the node finds it in no list.
                Some(Wait::Channel { chan, .. }) => {
                    if chan.remove(run.cast()) {
                        woken.push(run);
                    }
                }
                // A flight counts in `running` until its stack run is on a queue.
                Some(Wait::Effect(_)) => {
                    unreachable!("a stack run in a slow effect lives when the run settled")
                }
                Some(Wait::Never) => woken.push(run),
                Some(Wait::Cancel(_)) => {
                    let mut cw = lock(&self.cancel_waiters);
                    if let Some(pos) = cw.iter().position(|(_, r, _)| r.0.as_ptr() == run) {
                        cw.swap_remove(pos);
                        woken.push(run);
                    }
                }
                // A socket waiter counts in `running` until its stack run is on a queue.
                Some(Wait::Socket { .. }) => {
                    unreachable!("a stack run that waits on a socket lives when the run settled")
                }
                // It went on a queue when it was parked, and counts there.
                Some(Wait::Yield) => {
                    unreachable!("a stack run that gave up its thread is on a queue")
                }
                // It counts in `running` until it is on a queue (`end_turn`).
                Some(Wait::Turn) => {
                    unreachable!("a stack run that gave a turn lives when the run settled")
                }
                None => unreachable!("a stack run that lives when the run settled waits"),
            }
        }
        for run in woken {
            // SAFETY: `run` came from a node or a `RunPtr`, so it is not null.
            self.queue_ready(at, RunPtr(unsafe { NonNull::new_unchecked(run) }));
        }
        // The pool's lock is held, as `push_ready` takes it to wake a thread.
        self.sleepers.work.notify_all();
    }

    /// Keeps `trap`, the error that stopped the job of the task with token `token`, when
    /// that task made the run stop.
    pub fn set_trap(&self, token: u64, trap: Trap) {
        let mut c = lock(&self.cause);
        if c.owner == Some(token) && c.trap.is_none() {
            c.trap = Some(trap);
        }
    }

    /// The task with token `token` panicked: keeps the first panic and stops the run.
    pub fn panicked(&self, token: u64, payload: Box<dyn Any + Send>) {
        lock(&self.cause).panic.get_or_insert(payload);
        self.stop_by(token);
    }

    /// The task that made the run stop, its error, and the first panic of a run.
    pub fn take_cause(&self) -> (Option<u64>, Option<Trap>, Option<Box<dyn Any + Send>>) {
        let mut c = lock(&self.cause);
        (c.owner, c.trap.take(), c.panic.take())
    }

    /// Puts `task`, which has a job, on the queue.
    fn push(&self, task: Task) {
        let mut p = lock(&self.pool);
        p.jobs.push_back(task);
        let started = if p.jobs.len() >= p.jobs_limit {
            let Pool {
                jobs, jobs_limit, ..
            } = &mut *p;
            take_started(jobs, jobs_limit)
        } else {
            Vec::new()
        };
        self.jobs_len.store(p.jobs.len(), Ordering::Relaxed);
        match self.sleepers.idle.load(Ordering::Relaxed) {
            0 => drop(p),
            _ => self.wake_one(p),
        }
        drop(started);
    }

    /// The next work for thread `me` of the pool, which counts as running (`running`)
    /// until it calls `end_work`: a stack run to resume first, as it holds a stack, the
    /// oldest on its own thread's queue, else on another thread's; else a task on the
    /// queue, the one put on it last for a thread of the pool (a task waits for its tasks
    /// in the order it spawned them most often, and a `wait` runs the job of the first
    /// itself), and the first for the thread that called the run (`until_done`). A thread
    /// that finds none looks for work a short while (`spin`), then sleeps. When the run is
    /// stopping, drops the jobs on the queue. `None` when the pool closed, or, with
    /// `until_done`, when no thread runs work and no stack run is left: every task the
    /// run spawned ran, or the run stopped.
    pub fn next_work(&self, me: usize, until_done: bool) -> Option<Work> {
        // Whether this thread flushed the host's output since it last slept.
        let mut flushed = false;
        loop {
            if self.queues[me].job_first.load(Ordering::Relaxed)
                && let Some(job) = self.job_for_a_slice(me, until_done)
            {
                return Some(job);
            }
            if let Some(run) = self.take_ready(me) {
                return Some(Work::Resume(run));
            }
            // This thread may sleep, and what it borrowed can be the last references of
            // values that hold a connection.
            crate::loan::settle();
            // Every stack run that was ready ran: the tasks that gave them a turn go on,
            // behind one job when one is queued. Before this thread spins or sleeps:
            // they count in `running`, and nothing else would put them on a queue.
            if self.aside.load(Ordering::Relaxed) != 0 {
                match self.end_turn(me, until_done) {
                    Some(job) => return Some(job),
                    None => continue,
                }
            }
            // With no job queued and a thread that runs work, the pool's lock has nothing
            // for this thread yet: it looks for work without it first.
            let quiet = self.jobs_len.load(Ordering::Relaxed) == 0
                && self.running.load(Ordering::Relaxed) > 0;
            if quiet && self.spin() {
                continue;
            }
            let mut p = lock(&self.pool);
            if self.stopping() && !p.jobs.is_empty() {
                let left = std::mem::take(&mut p.jobs);
                p.left.extend(left);
                self.jobs_len.store(0, Ordering::Relaxed);
                // The queue's jobs kept the run from its end: the thread that stopped
                // running last saw them and woke nobody (`end_work`). Under the lock.
                self.sleepers.work.notify_all();
                drop(p);
                if self.carried.load(Ordering::Acquire) != 0 {
                    self.drop_carriers();
                }
                continue;
            }
            let job = p.next_job(until_done);
            if let Some(task) = job {
                self.jobs_len.store(p.jobs.len(), Ordering::Relaxed);
                self.running.fetch_add(1, Ordering::AcqRel);
                return Some(Work::Job(task));
            }
            if self.settle_locked(&mut p, me) {
                continue;
            }
            if self.only_sockets(&p) {
                drop(p);
                self.strand_unless_ready();
                continue;
            }
            let rest = self.running.load(Ordering::Acquire) == 0 && p.live.is_empty();
            if p.closed || (until_done && rest) {
                return None;
            }
            if !quiet {
                drop(p);
                if self.spin() {
                    continue;
                }
                p = lock(&self.pool);
            }
            // About to sleep while effects are in flight or tasks wait on sockets: the run
            // may wait for the world with nothing else to do, so the output tasks wrote
            // goes out first (`flush_before_sleep`). Once per sleep, then the thread looks
            // again.
            // A C function can wait for the world too, such as one that shows a window. It
            // can be called after this thread slept, so this thread says that it leaves
            // the output, and the call writes it (`call_c`). This thread stores
            // `unflushed` and then reads `in_c`, and the call does the reverse, so one of
            // the two sees the other.
            let waits = self.waits_for_world();
            if !flushed && !waits {
                self.unflushed.store(true, Ordering::SeqCst);
            }
            if !flushed && (waits || self.in_c.load(Ordering::SeqCst) > 0) {
                drop(p);
                self.flush_before_sleep();
                flushed = true;
                continue;
            }
            // The rule of this sleep (plan 093). Under the pool's lock, after it counted
            // itself in `idle`, a thread sleeps only when no queue holds a stack run, no
            // job is queued, the pool is open, and the run has not settled for it
            // (`running` is not 0, or it is and this thread does not wait for the end and
            // no stack run lives). Each event that can make one of those false wakes a
            // sleeper: a job pushed (`push`, one thread when one sleeps), a stack run put
            // on a queue (`push_ready`, `deliver`: one thread when one sleeps and none
            // spins, which looks again before it sleeps), `running` falling to 0
            // (`end_work`: all, or `wake_live` through `settle_locked`), the pool closed
            // (`close`: all), and the jobs a stop drops (all: the thread that stopped
            // running last saw them queued and woke nobody). A stack run leaves
            // `Pool::live` only on a thread that runs work, which then ends it.
            //
            // Counted before the queues are looked at again, with a fence on both sides:
            // of a thread that puts a stack run on a queue (`push_ready`) and this one,
            // one sees the other.
            self.sleepers.idle.fetch_add(1, Ordering::SeqCst);
            fence(Ordering::SeqCst);
            let settled = self.running.load(Ordering::Acquire) == 0;
            let look_again = self.any_ready()
                || !p.jobs.is_empty()
                || p.closed
                || (settled && (until_done || !p.live.is_empty()));
            if !look_again {
                p = self
                    .sleepers
                    .work
                    .wait(p)
                    .unwrap_or_else(PoisonError::into_inner);
                p.woken = p.woken.saturating_sub(1);
                flushed = false;
            }
            self.sleepers.idle.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// A job for the thread of a task that ended its slice (`Here::end_slice`).
    #[cold]
    #[inline(never)]
    fn job_for_a_slice(&self, me: usize, until_done: bool) -> Option<Work> {
        self.queues[me].job_first.store(false, Ordering::Relaxed);
        let mut p = lock(&self.pool);
        if self.stopping() || p.live.len() >= MOST_LIVE_FOR_A_SLICE {
            return None;
        }
        let task = p.next_job(until_done)?;
        self.jobs_len.store(p.jobs.len(), Ordering::Relaxed);
        self.running.fetch_add(1, Ordering::AcqRel);
        Some(Work::Job(task))
    }

    /// The turn the tasks aside gave is over (`Wait::Turn`, `Pool::aside`): no stack run
    /// is ready on thread `me`. Puts every one of them on its queue, oldest first, where
    /// the count each holds in `running` is the queue's, and takes a job when one is
    /// queued and the run is not stopping: the job is the thread's next work, so it
    /// starts before the tasks that gave the turn go on. A task whose job was taken is no
    /// job: when `take_started` runs must not change the order. Out of line, for
    /// `next_work`.
    #[cold]
    #[inline(never)]
    fn end_turn(&self, me: usize, until_done: bool) -> Option<Work> {
        // Dropped after the lock is let go, as in `push`.
        let mut started = Vec::new();
        let mut p = lock(&self.pool);
        let mut job = None;
        while job.is_none() && !self.stopping() {
            let next = p.next_job(until_done);
            match next {
                Some(task) if task.has_job() => job = Some(task),
                Some(task) => started.push(task),
                None => break,
            }
        }
        self.jobs_len.store(p.jobs.len(), Ordering::Relaxed);
        for run in p.aside.take() {
            self.queues[me].push(run);
        }
        self.aside.store(0, Ordering::Release);
        let task = job?;
        self.running.fetch_add(1, Ordering::AcqRel);
        Some(Work::Job(task))
    }

    /// Writes the host's buffered output, before a thread of the run sleeps while slow
    /// effects are in flight. Takes the host's lock and no other: the caller holds none.
    ///
    /// Why no output stays in the buffer while the run sleeps. Only a thread that runs
    /// work writes output (an effect of the task it runs), and every thread that stops
    /// running work goes through `next_work` before it sleeps. A flight starts only on a
    /// thread that runs work (`Here::in_flight`). So when the run sleeps with an effect in
    /// flight, take the last thread that went to sleep: every other thread was asleep
    /// before it looked here, so every line they wrote was in the buffer, behind the
    /// host's lock, before this thread's flush, and no thread ran work after it to start
    /// a flight or write a line. That thread saw the flight in flight (a flight that
    /// started earlier counts in `flying` until its task took its end, which a running
    /// thread does), so it flushed. A line written after a flush comes from a thread that
    /// runs work, which looks here again before it sleeps. A failed write is reported by
    /// the next effect that writes, or by the end of the run. A task that waits on a
    /// socket is the same: it starts to wait on a thread that runs work, and counts in
    /// `running` (`SOCKET`) until it is on a queue, from which a thread that runs work
    /// takes it.
    #[cold]
    fn flush_before_sleep(&self) {
        let _ = self.host(|h| h.flush());
    }

    /// Calls a C function, which can wait for the world for as long as it wants. The
    /// output that a sleeping thread left in the host's buffer goes out first
    /// (`next_work`).
    fn call_c<T>(&self, call: impl FnOnce() -> T) -> T {
        self.in_c.fetch_add(1, Ordering::SeqCst);
        if self.unflushed.load(Ordering::SeqCst) && self.unflushed.swap(false, Ordering::SeqCst) {
            self.flush_before_sleep();
        }
        let result = call();
        self.in_c.fetch_sub(1, Ordering::Relaxed);
        result
    }

    /// Whether slow effects are in flight or tasks wait on sockets or for a time: the run
    /// waits for the world.
    fn waits_for_world(&self) -> bool {
        self.flying.load(Ordering::Relaxed) > 0 || self.running.load(Ordering::Relaxed) > LOW
    }

    /// `end_work`, then `next_work`.
    pub fn end_and_next_work(&self, me: usize, until_done: bool) -> Option<Work> {
        self.end_work(me);
        self.next_work(me, until_done)
    }

    /// A stack run that thread `me` can resume: the oldest on its own queue, else the
    /// oldest on another thread's, the next thread's first.
    fn take_ready(&self, me: usize) -> Option<RunPtr> {
        let n = self.queues.len();
        let run = (0..n).find_map(|i| self.queues[(me + i) % n].pop())?;
        let queue = &self.queues[me];
        let taken = queue.taken.load(Ordering::Relaxed);
        queue.taken.store(taken + 1, Ordering::Relaxed);
        if taken.is_multiple_of(TURNS_PER_MEASURE) && self.waits_for_world() {
            queue.turn_since.store(poller::now(), Ordering::Relaxed);
        }
        Some(run)
    }

    /// Whether a stack run is on a queue.
    fn any_ready(&self) -> bool {
        self.queues
            .iter()
            .any(|q| q.len.load(Ordering::Relaxed) > 0)
    }

    /// Looks for work for a short while (`SPIN_ROUNDS`), when fewer than `SPINNERS`
    /// threads do: true when there is some. A thread that wakes a stack run wakes no
    /// sleeping thread while one spins (`push_ready`); after it stops spinning, this
    /// thread looks once more before it sleeps (`next_work`), so no work waits for a
    /// thread while one sleeps.
    ///
    /// While slow effects are in flight it looks for up to `FLIGHT_SPIN`, also on one
    /// thread: a short system call (a read of a file in the cache) ends within it, and
    /// the task it makes ready is taken with no wakeup, which costs some microseconds.
    fn spin(&self) -> bool {
        if self.tasks == 1 && !self.waits_for_world() {
            return false;
        }
        if self.spinning.fetch_add(1, Ordering::SeqCst) >= SPINNERS {
            self.spinning.fetch_sub(1, Ordering::SeqCst);
            return false;
        }
        let found = || self.any_ready() || self.jobs_len.load(Ordering::Relaxed) > 0;
        let mut seen = false;
        for _ in 0..SPIN_ROUNDS {
            if found() {
                seen = true;
                break;
            }
            std::hint::spin_loop();
        }
        if !seen && self.waits_for_world() {
            let start = std::time::Instant::now();
            'spin: while start.elapsed() < FLIGHT_SPIN && self.waits_for_world() {
                for _ in 0..64 {
                    if found() {
                        seen = true;
                        break 'spin;
                    }
                    std::hint::spin_loop();
                }
            }
        }
        self.spinning.fetch_sub(1, Ordering::SeqCst);
        seen
    }

    /// The thread that called the run runs the entry's task: it counts as running until
    /// it calls `work_ended`.
    pub fn begin_work(&self) {
        self.running.fetch_add(1, Ordering::AcqRel);
    }

    /// Thread `me` finished the work `next_work` gave it, or the entry's task.
    pub fn work_ended(&self, me: usize) {
        self.end_work(me);
    }

    /// Thread `me` no longer runs work. When that leaves no thread that runs work and no
    /// stack run ready (`running` falls to 0), the run settles (`settle_locked`).
    fn end_work(&self, me: usize) {
        let since = self.queues[me].turn_since.load(Ordering::Relaxed);
        if since != 0 {
            self.queues[me].turn_since.store(0, Ordering::Relaxed);
            self.sleepers.measured(poller::now() - since);
        }
        let before = self.running.fetch_sub(1, Ordering::AcqRel);
        if before == 1 {
            let mut p = lock(&self.pool);
            if !self.settle_locked(&mut p, me) && p.live.is_empty() && p.jobs.is_empty() {
                // The thread that called the run waits for this (`next_work`).
                self.sleepers.work.notify_all();
            }
        } else if before & LOW == 1 && self.returned.load(Ordering::SeqCst) {
            // Only tasks that wait on sockets may be left after the entry returned.
            let p = lock(&self.pool);
            let strand = self.only_sockets(&p);
            drop(p);
            if strand {
                self.strand_unless_ready();
            }
        }
    }

    /// When the run is settled, no thread runs work, no stack run is on a queue, and no
    /// job is on the queue (`running` is 0, read under the pool's lock, and `jobs` is
    /// empty), while stack runs live: every one of them is parked. Then, when the run is
    /// stopping, each is woken to leave through its stop path, onto the queue of thread
    /// `me` (`wake_live`); otherwise every task waits and none can go on
    /// (`every_task_waits`), and each is woken to leave with `EVERY_TASK_WAITS`. True when
    /// it woke them.
    ///
    /// Why that is exact. `running` counts each thread from when it takes work
    /// (`next_work`, `begin_work`) until it ends it (`end_work`), and each stack run on a
    /// queue: a thread that puts one there counts it (`push_ready`) while it runs work
    /// itself, and a thread that takes one from a queue takes over its count. So a stack
    /// run woken and in transit (taken out of a list of waiters by a thread that runs, in
    /// `Here::ready_next` or `StackRun::handoff`) is counted through that thread. Only a
    /// thread that runs work starts a stack run, wakes one, or spawns a job, and a thread
    /// takes a job, the one way to start work with no count, under the pool's lock, as it
    /// counts itself. So while this thread holds the pool's lock and reads 0 with no job
    /// queued, no thread runs work, none is ready, and none can start: every live stack
    /// run is parked, and only a thread that runs can wake it. No report while a task can
    /// go on: it would be running, ready, or a job. A report when none can: the last
    /// thread to stop running counts `running` down to 0 and comes here.
    fn settle_locked(&self, p: &mut Pool, me: usize) -> bool {
        if self.running.load(Ordering::Acquire) != 0 || !p.jobs.is_empty() || p.live.is_empty() {
            return false;
        }
        if !self.stopping() {
            // In a replay, a task in a call that never ends (`Run::never`) waits as it
            // did when the recorded run ended: after the entry returned, the run stops as
            // the recorded one did (`strand`). Before the entry returned, nothing in the
            // run could have ended the wait: the trace ended there, as that of a run
            // stopped from outside does (`trace_ended`).
            let never = self.never.load(Ordering::SeqCst) > 0;
            if never && self.returned.load(Ordering::SeqCst) {
                self.stranded.store(true, Ordering::Release);
                self.stop_waiting();
            } else if never {
                self.trace_ended.store(true, Ordering::Release);
                self.stop_waiting();
            } else {
                self.every_task_waits();
            }
        }
        self.wake_live(p, me);
        true
    }

    /// Every task waits and none can go on: the run stops, each waiting task leaves with
    /// `EVERY_TASK_WAITS` (`wake_live`, by the caller), and the run's error lists them
    /// (`add_waiting`).
    #[cold]
    fn every_task_waits(&self) {
        self.deadlocked.store(true, Ordering::Release);
        self.stop_waiting();
    }

    /// Stops the run that settled with tasks that wait, under the pool's lock, which the
    /// caller holds: each waiting task is woken by the caller (`wake_live`).
    fn stop_waiting(&self) {
        {
            let mut c = lock(&self.cause);
            c.owner.get_or_insert(ROOT);
        }
        self.stopping.store(true, Ordering::Release);
        {
            let _h = lock(&self.steps_lock);
            self.changed.notify_all();
        }
        self.settled.notify_all();
    }

    /// Runs `body` on a stack run, a spare one or a new one, on thread `me` until it
    /// finishes or is suspended in a `wait` (`resume`). When no stack can be mapped,
    /// runs `body` on this thread's own stack.
    ///
    /// # Safety
    ///
    /// Everything `body` borrows outlives every stack run of the run: the caller takes
    /// work with `next_work` until it returns `None` with `until_done`, which it does
    /// only when no stack run is live, before any of it ends.
    pub unsafe fn start(&self, body: Body<'_>, me: usize) {
        let spare = lock(&self.pool).spares.pop();
        let Some(run) = spare.or_else(|| {
            self.slots
                .acquire()
                .map(|(id, slot, low, top)| StackRun::make_in_slot(id, slot, low, top))
                .or_else(StackRun::make_dedicated)
        }) else {
            return body(None);
        };
        // SAFETY: only the lifetime changes; the caller guarantees that `body` runs and
        // is dropped while what it borrows lives.
        let body = unsafe { std::mem::transmute::<Body<'_>, Body<'static>>(body) };
        // SAFETY: a spare or a new stack run is held by this thread alone.
        unsafe { (*run.0.as_ptr()).body = Some(body) };
        self.make_live(&mut lock(&self.pool), run.0);
        self.resume(run, me);
    }

    /// Puts `run`, which starts and which this thread holds, in `Pool::live`.
    fn make_live(&self, p: &mut Pool, run: NonNull<StackRun>) {
        // SAFETY: this thread holds the stack run, and the pool's lock guards `live_at`.
        unsafe { (*run.as_ptr()).live_at = Some(p.live.len()) };
        p.live.push(RunPtr(run));
    }

    /// Acquires exclusive ownership of `run`'s shared stack slot before switching onto it
    /// (`Plan 090 Step 3`). Evicts any different parked task occupying the slot into its
    /// compact heap buffer, and restores `run`'s saved bytes if `run` was previously
    /// evicted or freshly prepared.
    ///
    /// Returns `None` if another thread is actively executing on the same slot: in that
    /// case `(run, me)` is queued on `slot.waiters` with its `running` count preserved,
    /// so the worker thread does not block and `on_park_slot` / `retire` will re-enqueue
    /// `run` as soon as the slot is free.
    fn try_enter_slot(&self, run: RunPtr, me: usize) -> Option<RunPtr> {
        let ptr = run.0;
        let r = ptr.as_ptr();
        // SAFETY: `backing` never changes between construction and `StackRun::free`, and
        // `run` stays alive until it runs again and retires. ArenaState::slots
        // retains the mutex for the entire run, including a transfer to a waiter.
        let (slot, low, top) = match unsafe { &(*r).backing } {
            StackBacking::Home | StackBacking::Dedicated(_) => return Some(run),
            StackBacking::Slot { slot, low, top, .. } => (slot.as_ref(), *low, *top),
        };
        let mut st = lock(slot);
        match st.holder {
            None => {
                st.holder = Some(SlotHolder::Running(ptr));
            }
            Some(SlotHolder::Parked(other)) if other == ptr => {
                // Fast path: this task's live stack bytes are still resident in the slot.
                st.holder = Some(SlotHolder::Running(ptr));
                drop(st);
                // SAFETY: this thread now holds the slot and `run` exclusively.
                debug_assert!(unsafe { (*r).saved.is_none() });
                return Some(run);
            }
            Some(SlotHolder::Parked(other)) => {
                // Evict the parked slot-mate into its compact heap buffer under the slot
                // lock before taking the slot for `run`.
                let op = other.as_ptr();
                // SAFETY: `other` is `Parked` in this slot and we hold `slot`'s lock, so
                // no other thread can resume `other` or touch `[save_from .. top)`.
                unsafe {
                    let osp = (*op).sp;
                    let save_from = if (low..=top as usize).contains(&(osp as usize)) {
                        osp
                    } else {
                        debug_assert!(
                            (low..=top as usize).contains(&((*op).foreign_sp as usize)),
                            "foreign_sp must lie inside the slot when sp is on RunStack"
                        );
                        (*op).foreign_sp
                    };
                    st.min_sp = st.min_sp.min(save_from as usize);
                    (*op).saved = Some((save_from, save_stack_bytes(save_from, top)));
                }
                st.holder = Some(SlotHolder::Running(ptr));
            }
            Some(SlotHolder::Running(_)) => {
                // Keep `running` elevated while `(run, me)` waits in `slot.waiters`, so
                // the run cannot settle prematurely; `on_park_slot` / `retire` transfers
                // this count back to a ready queue via `push_ready_transfer`.
                self.running.fetch_add(1, Ordering::AcqRel);
                st.waiters.push_back((run, me));
                return None;
            }
        }
        drop(st);
        // SAFETY: this thread now holds `run` and its slot exclusively; restore saved
        // bytes (either from a prior eviction or initial `prepare_saved`).
        unsafe {
            if let Some((save_from, buf)) = (*r).saved.take() {
                restore_stack_bytes(save_from, top, &buf);
            }
        }
        Some(run)
    }

    /// Releases `ptr`'s shared stack slot after `Run::park` finishes. Keeps `ptr`
    /// resident (zero copy) when no other task waits for the slot; otherwise saves `ptr`'s
    /// live bytes `[save_from .. top)` and wakes the next slot-mate.
    fn on_park_slot(&self, ptr: NonNull<StackRun>) {
        let r = ptr.as_ptr();
        // SAFETY: `backing` is immutable and `ptr` cannot be resumed or freed while this
        // thread still holds `SlotHolder::Running(ptr)` on its slot. Only the
        // mutex is borrowed across unlock. ArenaState::slots keeps it alive
        // even if another worker immediately resumes and retires this task.
        let (slot, low, top) = match unsafe { &(*r).backing } {
            StackBacking::Home | StackBacking::Dedicated(_) => return,
            StackBacking::Slot { slot, low, top, .. } => (slot.as_ref(), *low, *top),
        };
        let wake = {
            let mut st = lock(slot);
            debug_assert!(matches!(st.holder, Some(SlotHolder::Running(h)) if h == ptr));
            // SAFETY: this thread still holds `SlotHolder::Running(ptr)` on this slot.
            let (sp, fsp) = unsafe { ((*r).sp, (*r).foreign_sp) };
            let save_from = if (low..=top as usize).contains(&(sp as usize)) {
                sp
            } else {
                debug_assert!(
                    (low..=top as usize).contains(&(fsp as usize)),
                    "foreign_sp must lie inside the slot when sp is on RunStack"
                );
                fsp
            };
            st.min_sp = st.min_sp.min(save_from as usize);
            match st.waiters.pop_front() {
                None => {
                    st.holder = Some(SlotHolder::Parked(ptr));
                    None
                }
                Some((w, w_me)) if w.0 == ptr => {
                    // `ptr` was already woken while `self.park` ran; keep it resident.
                    st.holder = Some(SlotHolder::Parked(ptr));
                    Some((w, w_me))
                }
                Some((w, w_me)) => {
                    // Evict `ptr` immediately so the waiting slot-mate can run next.
                    // SAFETY: `ptr` is suspended and this thread holds its slot lock.
                    unsafe {
                        (*r).saved = Some((save_from, save_stack_bytes(save_from, top)));
                    }
                    st.holder = None;
                    Some((w, w_me))
                }
            }
        };
        if let Some((w, w_me)) = wake {
            self.push_ready_transfer(w_me, w);
        }
    }

    /// Resumes `run` on thread `me`, a stack run this thread took (`next_work` or
    /// `start`), until it finishes or is suspended again; then frees it for the next job,
    /// or puts it in the list of waiters of what it waits for (`park`).
    ///
    /// Then it resumes the stack run that one handed off (`StackRun::handoff`), and so on.
    pub fn resume(&self, run: RunPtr, me: usize) {
        let mut run = run;
        // Bound both direct wakes and retries so other work gets a turn.
        const MAX_PARK_HANDOFFS: usize = 32;
        let mut handoffs = 0;
        loop {
            // Remove the entry on the worker that parked this stack run before
            // changing its thread number. Cancellation holds the same lock
            // while it unlinks waiters, so it cannot see the address reused.
            // SAFETY: this worker owns the dequeued or handed-off stack run.
            if let Some(previous) = unsafe {
                let r = run.0.as_ptr();
                (*r).in_parked.then_some((*r).thread)
            } {
                lock(&self.queues[previous].parked).remove(run.addr());
                // SAFETY: exclusive ownership of `run` as above.
                unsafe { (*run.0.as_ptr()).in_parked = false };
            }
            let Some(entered) = self.try_enter_slot(run, me) else {
                return;
            };
            run = entered;
            let ptr = run.0;
            // SAFETY: `try_enter_slot` gave this thread exclusive ownership of `run` and
            // its stack slot, with `run`'s bytes resident in `[sp .. top)`.
            unsafe { (*ptr.as_ptr()).thread = me };
            let m = resume_switch(&run);
            // SAFETY: the stack run switched back, so this thread holds it until it is
            // parked or retired below.
            let mut next = unsafe { (*ptr.as_ptr()).handoff.take() };
            match m {
                SUSPENDED => {
                    let keep = next.is_none()
                        && self.tasks > 1
                        && !self.orders
                        && handoffs < MAX_PARK_HANDOFFS;
                    if let Some(ready) = self.park(run, me, keep) {
                        debug_assert!(keep);
                        next = Some(ready);
                        handoffs += 1;
                    }
                    self.on_park_slot(ptr);
                }
                FINISHED => self.retire(run),
                m => unreachable!("a stack run switched back with {m}"),
            }
            match next {
                Some(n) => run = n,
                None => return,
            }
        }
    }

    /// Puts `run`, which was just suspended in a `wait` or a channel operation, in the
    /// list of waiters of what it waits for, now that this thread is back on its own
    /// stack: no other thread can resume a stack run whose registers are still being
    /// saved. When it can go on already (the task finished, or the operation can go on),
    /// it goes on the queue of thread `me` at once. A stack run parked while the run is
    /// stopping is woken when the run settles (`settle_locked`), as is any other.
    /// When `keep` is true, the caller can run a sender woken by a receiver
    /// or retry an operation that became ready during the stack switch.
    fn park(&self, run: RunPtr, me: usize, keep: bool) -> Option<RunPtr> {
        let r = run.0.as_ptr();
        let addr = r as usize;
        // SAFETY: the stack run is suspended and this thread holds it exclusively until
        // it is linked into a wait list below; `waits`, `task_tree`, and `cancel_ready`
        // were written by `Here::suspend_with` before switching.
        let (waits, task_tree, cancel_ready) = unsafe {
            (
                (*r).waits.as_ref().expect("a stack run waits"),
                std::mem::take(&mut (*r).task_tree),
                (*r).cancel_ready,
            )
        };
        match waits {
            // It only gave up its thread: to the end of the queue.
            Wait::Yield => {
                self.push_ready(me, run);
                return None;
            }
            // Aside until this thread finds no stack run ready (`end_turn`), behind the
            // ones aside already, and counted as on a queue from now on, while this
            // thread still counts as running: the run does not settle meanwhile.
            Wait::Turn => {
                self.running.fetch_add(1, Ordering::AcqRel);
                let mut p = lock(&self.pool);
                let aside = p.aside.push(run);
                self.aside.store(aside, Ordering::Release);
                return None;
            }
            _ => {}
        }
        // Link and register under one worker's lock. A resume must remove
        // this registration before the stack run can park on another worker.
        let mut p = lock(&self.queues[me].parked);
        if cancel_ready && self.any_cancelled.load(Ordering::Acquire) && task_tree.is_cancelled() {
            match waits {
                Wait::Effect(flight) => {
                    let flight = Arc::clone(flight);
                    let _ = flight.abandon();
                    drop(p);
                    self.deliver_flight(&flight, me, run);
                }
                Wait::Socket { .. } => {
                    drop(p);
                    self.deliver_socket(me, run);
                }
                _ => {
                    drop(p);
                    self.push_ready(me, run);
                }
            }
            return None;
        }
        // Set `in_parked = true` BEFORE linking (while this thread holds `run` exclusively),
        // so a worker resuming `run` takes this lock before reusing the node.
        // SAFETY: exclusive ownership of `run` before linking it into any wait list.
        unsafe { (*r).in_parked = true };
        let mut extra_wake = channel::Woken(std::ptr::null_mut());
        let linked = match waits {
            // SAFETY: the node of a suspended stack run that waits for `task` and is in
            // no list. It stays alive until the list is taken: a stack run is freed only
            // after it finished.
            Wait::Task(task) => match unsafe { task.push_waiter(r.cast()) } {
                true => Ok(ParkedKind::Task(task.clone())),
                false => Err(WakeAction::Ready(me, run)),
            },
            // SAFETY: as for a task: the node is in no list, and the stack run lives
            // until it is unlinked (by an operation of the channel or `remove`).
            &Wait::Channel {
                ref chan,
                kind,
                turn,
            } => {
                let (ok, woken) = unsafe {
                    match (*r).timer {
                        None => chan.park(r.cast(), kind, turn),
                        Some(timer) => chan.park_timed(r.cast(), timer),
                    }
                };
                extra_wake = woken;
                match ok {
                    true => Ok(ParkedKind::Channel(Leave(run.0))),
                    false => Err(WakeAction::Ready(me, run)),
                }
            }
            Wait::Effect(flight) => {
                let flight = Arc::clone(flight);
                match flight.park(run, me) {
                    Ok(()) => Ok(ParkedKind::Effect(flight)),
                    Err(run) => Err(WakeAction::Flight(flight, me, run)),
                }
            }
            // Woken when the run settles while stopping (`wake_live`) or on `cancel`.
            Wait::Never => Ok(ParkedKind::Never(run)),
            Wait::Select { sel, arms } => {
                // SAFETY: the arms are in a frame of the suspended stack run, which this
                // thread holds: nothing changes them until the stack run is resumed, and
                // it is resumed only after this function put it on a queue or set
                // `ARMED` (see `Selecting`).
                let arms = unsafe { &**arms };
                let (ok, woken) = Selecting::link(sel, arms);
                extra_wake = woken;
                match ok {
                    true => Ok(ParkedKind::Select(Arc::clone(sel))),
                    false => Err(WakeAction::Ready(me, run)),
                }
            }
            Wait::Socket {
                socket,
                dir,
                waiting,
            } => {
                let parked = net::Parked {
                    run,
                    at: me,
                    owner: net::RunRef::of(self),
                };
                // SAFETY: as for `waits` above: the suspended stack run's timer does not
                // change while this thread holds it.
                let timer = unsafe { (*r).timer };
                match socket.clone().park(*dir, *waiting, parked, timer) {
                    Ok(()) => Ok(ParkedKind::Socket(socket.clone(), *dir)),
                    Err(parked) => Err(WakeAction::Socket(parked)),
                }
            }
            Wait::Cancel(target) => {
                let mut cw = lock(&self.cancel_waiters);
                if target.live() == 0 || self.stopping() {
                    Err(WakeAction::Ready(me, run))
                } else {
                    cw.push((target.clone(), run, me));
                    Ok(ParkedKind::Cancel)
                }
            }
            Wait::Yield | Wait::Turn => unreachable!("handled above"),
        };
        match linked {
            Ok(kind) => {
                p.insert(
                    addr,
                    ParkedEntry {
                        task_tree,
                        cancel_ready,
                        kind,
                    },
                );
                drop(p);
            }
            Err(action) => {
                // Never linked, so we still hold `run` exclusively; clear `in_parked` before waking.
                // SAFETY: linking failed so no other thread holds `run`.
                unsafe { (*r).in_parked = false };
                drop(p);
                if keep
                    && matches!(waits, Wait::Channel { .. })
                    && let WakeAction::Ready(_, ready) = action
                {
                    debug_assert!(extra_wake.0.is_null());
                    return Some(ready);
                }
                self.apply_wake(action);
            }
        }
        self.wake_or_keep(extra_wake, me, keep)
    }

    /// Whether a slow effect of a task on a stack run leaves its thread while it waits
    /// (`Here::effect`): once another task can run meanwhile. On one thread that is from
    /// the first wait on (`switched`), so the one-thread order of a run in which no task
    /// waited stays the order the program fixes; on more, from the first `spawn` on
    /// (`started`), so a program that never spawns makes its effects on its own thread.
    fn overlaps(&self) -> bool {
        self.switched() || self.started()
    }

    /// Starts `flight`, counted in `running` (see `Flight`), unless the run is stopping.
    /// Called by a thread that runs work, which counts in `running` itself meanwhile.
    fn board(&self, flight: &Arc<Flight>) -> bool {
        let mut all = lock(&self.flights);
        // Read under the list's lock, which `stop_by` takes after it set the flag: a
        // flight in the list is abandoned, one not put in it sees the flag.
        if self.stopping()
            || (flight.cancel_ready
                && self.any_cancelled.load(Ordering::Acquire)
                && flight.task_tree.is_cancelled())
        {
            return false;
        }
        flight.slot.store(all.len(), Ordering::Relaxed);
        all.push(Arc::clone(flight));
        self.flying.store(all.len(), Ordering::Relaxed);
        match flight.sleeps {
            true => {
                self.timed_enter();
                self.running.fetch_add(SOCKET, Ordering::AcqRel);
            }
            false => {
                self.running.fetch_add(1, Ordering::AcqRel);
            }
        }
        true
    }

    /// Takes `flight`, whose task took its end, out of the list.
    fn unboard(&self, flight: &Flight) {
        let mut all = lock(&self.flights);
        let i = flight.slot.load(Ordering::Relaxed);
        debug_assert!(std::ptr::eq(&*all[i], flight));
        all.swap_remove(i);
        self.flying.store(all.len(), Ordering::Relaxed);
        if let Some(moved) = all.get(i) {
            moved.slot.store(i, Ordering::Relaxed);
        }
        if flight.sleeps {
            self.timed_leave();
        }
    }

    /// The run stops: each slow effect in flight is abandoned, and a task parked in one is
    /// made ready, to leave through its stop path. Its call may go on; it owns what it
    /// uses, and drops its end.
    fn abandon_flights(&self) {
        let all = lock(&self.flights);
        for flight in all.iter() {
            if let Some((run, at)) = flight.abandon() {
                self.deliver_flight(flight, at, run);
            }
        }
    }

    /// Puts `run`, the stack run of the task of `flight`, whose call or sleep ended or was
    /// abandoned, on the queue of thread `at`: the flight's count in `running` becomes
    /// the queue's (`deliver`, or `deliver_socket` for a sleep).
    fn deliver_flight(&self, flight: &Flight, at: usize, run: RunPtr) {
        match flight.sleeps {
            true => self.deliver_socket(at, run),
            false => self.deliver(at, run),
        }
    }

    /// Puts `run`, the stack run of a task whose slow effect ended or was abandoned, on
    /// the queue of thread `at`, where the flight's count in `running` becomes the queue's,
    /// and wakes a thread that sleeps for work when none looks for it. The thread that
    /// calls it may be a thread for blocking calls, which runs no work, so it wakes one
    /// on every thread count.
    fn deliver(&self, at: usize, run: RunPtr) {
        self.queues[at].push(run);
        self.wake_for_ready();
    }

    /// Puts `run`, the stack run of a task that waited on a socket or for a time, on the
    /// queue of thread `at`: its count in `running` goes from `SOCKET` to the queue's 1 in
    /// one step, then `deliver`. The poller, a task that closed the socket or gave up a
    /// turn, or a stop calls it, under the lock the task was parked under
    /// (`net::Socket::park`, `Flight`).
    pub(crate) fn deliver_socket(&self, at: usize, run: RunPtr) {
        self.running.fetch_sub(SOCKET - 1, Ordering::AcqRel);
        self.queues[at].push(run);
        // As in `wake_for_ready`.
        fence(Ordering::SeqCst);
        let idle = self.sleepers.idle.load(Ordering::SeqCst);
        if idle == 0 || self.spinning.load(Ordering::SeqCst) > 0 || self.leave_to_awake(idle) {
            return;
        }
        self.wake_one(lock(&self.pool));
    }

    /// On the thread of the poller, leaves what is ready to the threads that are awake, or
    /// to the one woken a moment ago when all slept (`LeftReady`). False when the caller
    /// must wake a thread.
    fn leave_to_awake(&self, idle: usize) -> bool {
        if !self.sleepers.turns_are_short() {
            return false;
        }
        let leave = |left: &mut Vec<LeftReady>| {
            let now = poller::now();
            let known = left.iter().position(|l| l.is_of(&self.queues));
            let at = known.unwrap_or_else(|| {
                left.push(LeftReady::new(&self.queues, &self.sleepers, now));
                left.len() - 1
            });
            idle < self.tasks || !left[at].wakes(now)
        };
        poller::with_left(leave).unwrap_or(false)
    }

    /// Keeps `s`, a socket a task of the run made, in the run's list, which a stop closes
    /// (`close_sockets`). Read under the list's lock, which `close_sockets` takes after
    /// the stop flag is set: a socket in the list is closed by the stop, and one made
    /// after it sees the flag and is closed here.
    fn adopt(&self, s: &Socket) {
        let mut made = lock(&self.sockets_made);
        if self.stopping() {
            drop(made);
            s.close();
            return;
        }
        let (list, lived) = &mut *made;
        // The sockets freed since are let go of when the list has doubled.
        if list.len() >= 2 * *lived + 64 {
            list.retain(|w| w.upgrade().is_some());
            *lived = list.len();
        }
        list.push(s.downgrade());
    }

    /// The run stops: every socket it made is closed, so each task that waits on one is
    /// woken and leaves through its stop path. `vm::end_run` calls it too when every
    /// task ended: a socket that values in a cycle still hold (a message that holds the
    /// channel it was sent on) is never freed, and must not stay open after the run.
    pub(crate) fn close_sockets(&self) {
        let made = std::mem::take(&mut lock(&self.sockets_made).0);
        for s in made.iter().filter_map(WeakSocket::upgrade) {
            s.close();
        }
    }

    /// The run is over and no task runs: frees the jobs that a stop left on a queue,
    /// with their arguments. A task whose job has not started can be in a channel that
    /// the job takes as an argument, a cycle of counted values that nothing else frees
    /// (plan 108). No task is left to wait for one of these tasks, and a task never
    /// leaves its run, so no program sees a task without its job.
    pub(crate) fn drop_jobs_left(&self) {
        let (left, queued) = {
            let mut p = lock(&self.pool);
            (std::mem::take(&mut p.left), std::mem::take(&mut p.jobs))
        };
        for task in left.into_iter().chain(queued) {
            drop(task.take_job());
        }
    }

    /// Reclaims any remaining unreachable `Channel`/`Task` cycles once no task is running.
    pub(crate) fn collect_cycles_at_end(&self) -> usize {
        self.cycles.collect_at_end()
    }

    /// The entry's call ended: `well` when it returned `Unit` or `Ok`, not when it
    /// stopped with a run-time error or returned `Err`. From now on, when nothing but
    /// tasks that wait on the network is left, the run stops (`strand`); its error is
    /// `STRANDED` only after an entry that ended well (`stranded`), and else the entry's
    /// own.
    pub fn entry_returned(&self, well: bool) {
        self.returned_well.store(well, Ordering::SeqCst);
        self.returned.store(true, Ordering::SeqCst);
    }

    /// Whether the run stopped because its entry returned well while tasks waited on
    /// the network (`STRANDED`). After an entry that ended with an error, the run stops
    /// the same way and reports that error.
    pub fn stranded(&self) -> bool {
        self.stranded.load(Ordering::Acquire) && self.returned_well.load(Ordering::SeqCst)
    }

    /// Whether the run stopped the tasks that waited on the network after the entry
    /// returned, well or not (`strand`): their errors are not the run's.
    pub fn strand_stopped(&self) -> bool {
        self.stranded.load(Ordering::Acquire)
    }

    /// Whether a replay stopped because its trace ended while tasks waited on the
    /// network and the entry had not returned (`TRACE_ENDED`): the recorded run was
    /// ended from outside there.
    pub fn trace_ended(&self) -> bool {
        self.trace_ended.load(Ordering::Acquire)
    }

    /// Whether only tasks that wait on the network or for a time are left after the entry
    /// returned, and the run does not wait for them: read under the pool's lock, as
    /// `settle_locked` reads `running`, so it is exact in the same way (those waiters
    /// count in the high half of `running`).
    ///
    /// The run waits for a timer (plan 094): a sleep ends, and a call with a time limit
    /// returns, so after an entry that ended well the run goes on while any timer is set
    /// (`timed`), and the task whose timer comes runs. When it stops running, its thread
    /// looks here again (`end_work`). After an entry that ended with an error the run
    /// does not wait for a time either: it stops, and its error is the entry's.
    ///
    /// `timed` and `running` are two words, read as one. `timed` holds the count of the
    /// tasks that wait with a timer in its low half and the number of its changes in its
    /// high half (`timed_enter`, `timed_leave`). It is read before and after `running`.
    /// When the two reads are equal, no task started or stopped to count between them, so
    /// the count belongs to the `running` that was read: a task counts in `timed` from
    /// before it counts in `running` as a waiter until after it was resumed, so with a
    /// count of 0 no waiter of `running` has a timer. When the two reads differ, a task
    /// changed the count meanwhile, and the answer is false: that task runs on a thread
    /// (it is about to wait, or was just resumed), and the thread looks here again when it
    /// stops running (`end_work`). Two reads in one order are not enough either way: with
    /// `running` first, a task resumed and gone from `timed` between the reads was
    /// stranded while it ran; with `timed` first, a task that started to wait between
    /// them was.
    fn only_sockets(&self, p: &Pool) -> bool {
        let before = self.timed.load(Ordering::SeqCst);
        let r = self.running.load(Ordering::SeqCst);
        let timed = self.timed.load(Ordering::SeqCst);
        if before != timed {
            return false;
        }
        r != 0
            && r & LOW == 0
            && p.jobs.is_empty()
            && self.returned.load(Ordering::SeqCst)
            && !self.stopping()
            && !(timed & (TIMED_CHANGE - 1) > 0 && self.returned_well.load(Ordering::SeqCst))
    }

    /// The entry returned and only tasks that wait on the network are left: the run does
    /// not wait for them. It stops, which closes every socket, and each waiting task
    /// leaves and is listed in the run's error.
    #[cold]
    fn strand(&self) {
        self.stranded.store(true, Ordering::Release);
        self.stop_by(ROOT);
    }

    /// `strand`, unless a task that waits on a socket can go on already, or within
    /// `SETTLE_MS`: the system may hold a change the poller has not reported, such as the
    /// end of a stream whose other end the entry closed as it returned, which reaches the
    /// other end of a loopback connection a moment later. Each such task is woken, and
    /// the run goes on; it strands when the last of them waits again with nothing ready.
    ///
    /// The rule for the list of a live run (plan 093). Each time no task runs after the
    /// entry returned, the run looks at the descriptors the waiting tasks wait for, for up
    /// to `SETTLE_MS`. A look that finds one ready wakes its task, and the next look has
    /// the whole window again. A look that finds none reads `only_sockets` again under
    /// the pool's lock and stops the run only when no task was made ready meanwhile
    /// (before plan 093 such a task, already on a queue, was stopped and listed); the run
    /// then lists every task that still waits, in the order of task ids. So a task is not
    /// listed when the system reports its event within `SETTLE_MS` of the last look that
    /// found one, and the run waits at most `SETTLE_MS` after the last change it saw. No
    /// window makes the list exact: the system delivers the end of a stream through its
    /// own threads, and on a loaded machine it may report one later than the window, even
    /// one this process caused before the entry returned; such a task is listed. A
    /// recording fixes the list: a listed task's call has no line in the trace, so a
    /// replay lists the same tasks on any thread count.
    ///
    /// A descriptor is read here without the socket's lock, after the task that waits on
    /// it may have been woken and closed it: `poll` of a number the system gave to a new
    /// file only wakes a task that finds its socket closed, or tries again.
    #[cold]
    fn strand_unless_ready(&self) {
        let pause = PAUSE_BEFORE_LOOK_MS.load(Ordering::Relaxed);
        if pause > 0 {
            std::thread::sleep(std::time::Duration::from_millis(pause));
        }
        let made: Vec<Socket> = (lock(&self.sockets_made).0.iter())
            .filter_map(WeakSocket::upgrade)
            .collect();
        let mut waits: Vec<(&Socket, Dir)> = Vec::new();
        let mut fds: Vec<(crate::poller::RawSock, Dir)> = Vec::new();
        for s in &made {
            for (dir, fd) in s.waited_for() {
                waits.push((s, dir));
                fds.push((fd, dir));
            }
        }
        if !fds.is_empty() {
            let ready = crate::poller::poll_ready(&fds, SETTLE_MS);
            if ready.iter().any(|&r| r) {
                for (&(s, dir), is_ready) in waits.iter().zip(ready) {
                    if is_ready {
                        s.ready(dir);
                    }
                }
                return;
            }
        }
        // A task made ready since `only_sockets` was read (by the poller, or by a task
        // that closed a socket or gave up a turn) is no longer in the sockets read above:
        // it counts in `running` again, and the run goes on. Its thread looks again when
        // it stops running.
        if self.only_sockets(&lock(&self.pool)) {
            self.strand();
        }
    }

    /// Schedule the waiters from a channel. On a worker that can take a
    /// handoff, keep the first ordinary stack run under the worker's
    /// existing running count. A single thread always uses FIFO order.
    #[inline]
    fn wake_or_keep(&self, woken: Woken, at: usize, keep: bool) -> Option<RunPtr> {
        if woken.0.is_null() {
            return None;
        }
        // SAFETY: `woken.0` is not null, and the operation gave its nodes to this thread.
        // An arm's node is no stack run to keep: `wake_list` claims its select.
        if self.tasks == 1 || !keep || unsafe { WaitNode::is_arm(woken.0) } {
            self.wake_list(at, woken.0);
            return None;
        }
        // SAFETY: the operation unlinked the nodes and gave them to this thread; the
        // first one's `next` is read before any of them is on the queue.
        let rest = unsafe { WaitNode::next(woken.0) };
        // A normal send or receive wakes just one task.
        if !rest.is_null() {
            self.wake_list(at, rest);
        }
        // SAFETY: `woken.0` is not null.
        Some(RunPtr(unsafe { NonNull::new_unchecked(woken.0.cast()) }))
    }

    /// Puts the stack runs of a list of waiters that this thread took on the queue of
    /// thread `at`. The node of an arm of a `select` (`WaitNode::is_arm`) stands for the
    /// stack run of its select, which goes on the queue when this thread claims the
    /// select (`claim_arm`).
    fn wake_list(&self, at: usize, head: *mut WaitNode) {
        let mut node = head;
        while !node.is_null() {
            // SAFETY: this thread took the list, and the stack run of `node` is not on a
            // queue yet; its `next` is read before it is.
            let next = unsafe { WaitNode::next(node) };
            // SAFETY: `node` is not null, and this thread holds it.
            match unsafe { WaitNode::is_arm(node) } {
                false => {
                    self.push_ready(at, RunPtr(unsafe { NonNull::new_unchecked(node.cast()) }))
                }
                // SAFETY: an arm's node that this thread holds, claimed once, here.
                true => unsafe { self.wake_arm(at, node) },
            }
            node = next;
        }
    }

    /// `wake_list` for `node`, the node of an arm of a `select`: puts the stack run of
    /// its select on the queue of thread `at` when this thread claims the select. Out of
    /// line, so that the loop of `wake_list` keeps the one test in the code of a `send`
    /// and a `receive`.
    ///
    /// # Safety
    ///
    /// As for `claim_arm`.
    #[cold]
    #[inline(never)]
    unsafe fn wake_arm(&self, at: usize, node: *mut WaitNode) {
        // SAFETY: as the caller guarantees.
        if let Some(run) = unsafe { claim_arm(node) } {
            self.push_ready(at, run);
        }
    }

    /// Puts `run`, a suspended stack run that this thread holds and that is in no list,
    /// on the queue of thread `at`, counted in `running`, and wakes a thread that sleeps
    /// for work when none looks for it (`spin`).
    fn push_ready(&self, at: usize, run: RunPtr) {
        self.queue_ready(at, run);
        if self.tasks == 1 {
            return;
        }
        self.wake_for_ready();
    }

    /// Wakes a thread that sleeps for the stack run this thread put on a queue, when none
    /// looks for work.
    #[inline]
    fn wake_for_ready(&self) {
        // As in `next_work`: this thread put the run on the queue and then looks at the
        // spinning and sleeping threads, which count themselves and then look at the
        // queues.
        fence(Ordering::SeqCst);
        if self.spinning.load(Ordering::SeqCst) == 0
            && self.sleepers.idle.load(Ordering::SeqCst) > 0
        {
            self.wake_one(lock(&self.pool));
        }
    }

    /// `push_ready` without waking a thread.
    fn queue_ready(&self, at: usize, run: RunPtr) {
        // Counted first: this thread runs work, or the run settled and this thread holds
        // the pool's lock, so `running` does not reach 0 meanwhile.
        self.running.fetch_add(1, Ordering::AcqRel);
        self.queues[at].push(run);
    }

    /// Like `push_ready`, transferring a `running` count already held for `run` while it
    /// waited for a shared stack slot (`try_enter_slot`).
    fn push_ready_transfer(&self, at: usize, run: RunPtr) {
        self.queues[at].push(run);
        if self.tasks == 1 {
            return;
        }
        self.wake_for_ready();
    }

    /// A stack run finished its body: out of `Pool::live`, and kept for the next job, or
    /// freed. The home run (`StackRun::home`), whose caller holds it, is neither.
    fn retire(&self, run: RunPtr) {
        let mut p = lock(&self.pool);
        let r = run.0.as_ptr();
        // SAFETY: the stack run finished and this thread holds it; the pool's lock guards
        // `live_at`.
        let i = unsafe { (*r).live_at.take() }.expect("a stack run that finished lived");
        p.live.swap_remove(i);
        if let Some(moved) = p.live.get(i) {
            // SAFETY: as above, for the stack run moved into place `i`.
            unsafe { (*moved.0.as_ptr()).live_at = Some(i) };
        }
        // SAFETY: `backing` is immutable and this thread holds `run` alone.
        match unsafe { &(*r).backing } {
            StackBacking::Home => {}
            StackBacking::Dedicated(_) => {
                drop(p);
                // SAFETY: the stack run finished and this thread holds it alone.
                unsafe { StackRun::free(run) };
            }
            StackBacking::Slot { id, slot, top, .. } => {
                let id = *id;
                let slot = Arc::clone(slot);
                let top = *top as usize;
                if p.spares.len() < self.tasks && self.slots.can_keep_spare(id) {
                    let mut st = lock(&slot);
                    if st.waiters.is_empty() {
                        // Unshared slot with no waiters: keep in `p.spares` with its
                        // `stack_run_main` frame still resident (zero copies on reuse).
                        st.holder = Some(SlotHolder::Parked(run.0));
                        drop(st);
                        p.spares.push(run);
                        return;
                    }
                }
                drop(p);
                let (wake, min_sp) = {
                    let mut st = lock(&slot);
                    debug_assert!(matches!(st.holder, Some(SlotHolder::Running(h)) if h == run.0));
                    st.holder = None;
                    let min_sp = st.min_sp;
                    st.min_sp = top;
                    let wake = st.waiters.pop_front();
                    (wake, min_sp)
                };
                // SAFETY: `holder` is `None` and `run` has finished executing.
                unsafe { self.slots.release_binding(id, min_sp) };
                // SAFETY: the stack run finished and this thread holds it alone.
                unsafe { StackRun::free(run) };
                if let Some((w, w_me)) = wake {
                    self.push_ready_transfer(w_me, w);
                }
            }
        }
    }

    /// Closes the pool: its threads leave.
    pub fn close(&self) {
        let mut p = lock(&self.pool);
        p.closed = true;
        self.sleepers.work.notify_all();
    }

    /// Waits on this thread until the clock of the timers (`poller::now`) is at
    /// `deadline`, or the run is stopping (`Err`): for a `sleep_ms` of a task with no
    /// stack run to suspend. A stop tells `settled` under the pool's lock.
    fn wait_until(&self, deadline: u64, caller: &TaskTree, cancel_ready: bool) -> Result<(), bool> {
        let mut p = lock(&self.pool);
        loop {
            if self.stopping() {
                return Err(false);
            }
            if cancel_ready && self.any_cancelled.load(Ordering::Acquire) && caller.is_cancelled() {
                return Err(true);
            }
            let now = poller::now();
            if now >= deadline {
                return Ok(());
            }
            let left = std::time::Duration::from_nanos(deadline - now);
            p = (self.settled.wait_timeout(p, left))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Waits until `task` finished, or the run is stopping (`Err(false)`), or `caller` is
    /// cancelled (`Err(true)`). A task's job is often short, so this first checks for
    /// `SPINS` rounds before it blocks.
    fn wait_for(&self, task: &Task, caller: &TaskTree, cancel_ready: bool) -> Result<(), bool> {
        for _ in 0..SPINS {
            if task.is_finished() {
                return Ok(());
            }
            if self.stopping() {
                return Err(false);
            }
            if cancel_ready && self.any_cancelled.load(Ordering::Acquire) && caller.is_cancelled() {
                return Err(true);
            }
            std::hint::spin_loop();
        }
        let mut p = lock(&self.pool);
        // Counted before the outcome is read, with a fence on both sides: of a `finish`
        // and this wait, one sees the other (`finish`).
        self.blocked.fetch_add(1, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        let r = loop {
            if task.is_finished() {
                break Ok(());
            }
            if self.stopping() {
                break Err(false);
            }
            if cancel_ready && self.any_cancelled.load(Ordering::Acquire) && caller.is_cancelled() {
                break Err(true);
            }
            p = self.settled.wait(p).unwrap_or_else(PoisonError::into_inner);
        };
        self.blocked.fetch_sub(1, Ordering::SeqCst);
        r
    }

    /// Sets the outcome of `task` and wakes the tasks that wait for it. With none blocked
    /// in `wait_for`, it takes no lock: a waiter counts itself in `blocked` before it reads
    /// the outcome, and this reads `blocked` after it sets the outcome, so either the
    /// waiter sees the outcome or this sees the waiter.
    ///
    /// Then it puts the stack runs that waited for `task` on the queue: `Task::finish`
    /// closed the task's list of waiters and gave this thread every node in it.
    ///
    /// The stack runs go on the queue of thread `at`, the thread that runs the task that
    /// finished.
    ///
    /// On one thread no task blocks, and until a task waited (`switched`) no stack run
    /// waits, so it only sets the outcome, with plain stores (`Task::finish_alone`).
    pub fn finish(&self, task: &Task, outcome: Outcome, at: usize) {
        if let Outcome::Done(ref v) = outcome
            && crate::value::is_container(v)
        {
            self.cycles.register_task(task);
        }
        if let Outcome::Failed(trap) = &outcome {
            self.audit(trap);
        }
        if self.observes {
            self.host(|h| {
                h.observe(
                    &TaskId::root(),
                    Seen::Returned {
                        task,
                        outcome: &outcome,
                    },
                )
            });
        }
        if self.alone() {
            // SAFETY: the run has one thread, this one, and a task never leaves the run
            // that made it (its entry returns `Unit` or `Result<Unit, Text>`, an example
            // or a law `Bool`: `vm::find_entry`), so no other thread reaches the task.
            unsafe { task.finish_alone(outcome) };
            task.release_live_quiet();
            return;
        }
        let waiters = task.finish(outcome);
        let ended_subtrees: Vec<TaskTree> =
            task.release_live().into_iter().map(TaskTree::of).collect();
        fence(Ordering::SeqCst);
        if self.blocked.load(Ordering::SeqCst) > 0 {
            let _p = lock(&self.pool);
            self.settled.notify_all();
        }
        self.wake_waiters(at, waiters);
        if !ended_subtrees.is_empty() {
            self.wake_cancel_waiters(&ended_subtrees, at);
        }
    }

    /// Peeks the real task carried by `task` without removing the carrier entry.
    fn peek_carried(&self, task: &Task) -> Task {
        if self.carried.load(Ordering::Acquire) == 0 {
            return task.clone();
        }
        let all = lock(&self.carriers);
        all.iter()
            .find(|(c, _)| c.as_ptr() == task.as_ptr())
            .map(|(_, real)| real.clone())
            .unwrap_or_else(|| task.clone())
    }

    /// Wakes every stack run parked in `Wait::Cancel(target)` whose `target` is in `ended`.
    fn wake_cancel_waiters(&self, ended: &[TaskTree], at: usize) {
        let mut wakes: Vec<(RunPtr, usize)> = Vec::new();
        {
            let mut cw = lock(&self.cancel_waiters);
            let mut i = 0;
            while i < cw.len() {
                if ended.iter().any(|e| e == &cw[i].0) {
                    let (_, run, thread) = cw.swap_remove(i);
                    wakes.push((run, thread));
                } else {
                    i += 1;
                }
            }
        }
        for (run, thread) in wakes {
            let _ = thread;
            self.push_ready(at, run);
        }
    }

    /// Cancels `root` and every descendant under it: marks `root` cancelled, drops
    /// pending jobs in the subtree (except non-`BeforeStart` jobs in replay), abandons
    /// in-flight slow effects/sleeps under `root`, wakes every parked task under `root`,
    /// and notifies any blocking waiters.
    fn cancel_subtree(&self, root: &TaskTree, at: usize) {
        root.mark_cancelled();
        self.any_cancelled.store(true, Ordering::SeqCst);
        // 1. Cancel pending jobs in `Pool::jobs` under `root`.
        let mut pending: Vec<Task> = Vec::new();
        {
            let mut p = lock(&self.pool);
            let mut keep = VecDeque::with_capacity(p.jobs.len());
            while let Some(t) = p.jobs.pop_front() {
                let candidate = !t.is_spawned() || root.contains(&TaskTree::of(t.clone()));
                if candidate {
                    pending.push(t);
                } else {
                    keep.push_back(t);
                }
            }
            p.jobs = keep;
            self.jobs_len.store(p.jobs.len(), Ordering::Relaxed);
        }
        for t in pending {
            let real = if t.is_spawned() {
                t.clone()
            } else {
                let peeked = self.peek_carried(&t);
                if !peeked.is_spawned() || !root.contains(&TaskTree::of(peeked)) {
                    self.push(t);
                    continue;
                }
                self.finishes(t.clone())
            };
            let should_drop = match (self.replaying, real.task_id()) {
                (true, Some(id)) => {
                    self.host(|h| h.replay_cancel(&id)) == Some(ReplayCancel::BeforeStart)
                }
                _ => true,
            };
            if should_drop {
                if let Some(job) = t.take_job() {
                    let id = job.id.id();
                    drop(job);
                    if let Some(book) = self.book() {
                        lock(book).spawned.remove(&(real.as_ptr() as usize));
                    }
                    self.host(|h| h.task_cancelled(&id, None));
                    self.finish(&real, Outcome::Cancelled, at);
                }
            } else {
                // In replay, this task actually ran in the recorded run; put it back so
                // it runs its recorded steps (or to completion).
                self.push(t);
            }
        }
        // 2. Abandon slow effects & sleeps in flight under `root` (kills child processes).
        let mut flight_wakes: Vec<(Arc<Flight>, usize, RunPtr)> = Vec::new();
        {
            let all = lock(&self.flights);
            for flight in all.iter() {
                if flight.cancel_ready
                    && root.contains(&flight.task_tree)
                    && let Some((run, thread)) = flight.abandon()
                {
                    flight_wakes.push((Arc::clone(flight), thread, run));
                }
            }
        }
        for (flight, thread, run) in flight_wakes {
            self.deliver_flight(&flight, thread, run);
        }
        // 3. Only cancellation needs a snapshot across workers. Take all
        // parked locks in worker order before unlinking a node. Normal park
        // and resume operations take only one. Wake outside the locks.
        let mut wakes = Vec::new();
        {
            let mut parked: Vec<_> = self.queues.iter().map(|q| lock(&q.parked)).collect();
            for (at, p) in parked.iter_mut().enumerate() {
                p.drain_cancelled(root, |addr, kind| {
                    self.unlink_parked_locked(addr, at, kind, &mut wakes);
                });
            }
        }
        for action in wakes {
            self.apply_wake(action);
        }
        // 4. Wake any blocking waits (`wait_for`, `wait_until`, `wait_for_live`) and threads
        // waiting on `steps_lock`.
        {
            let _h = lock(&self.steps_lock);
            self.changed.notify_all();
        }
        let _p = lock(&self.pool);
        self.settled.notify_all();
    }

    fn unlink_parked_locked(
        &self,
        addr: usize,
        at: usize,
        kind: ParkedKind,
        wakes: &mut Vec<WakeAction>,
    ) {
        match kind {
            ParkedKind::Task(task) => {
                for round in 0..64u32 {
                    let mut node = task.take_waiters();
                    let mut found = false;
                    while !node.is_null() {
                        // SAFETY: this thread took the waiter list and holds its nodes.
                        let next = unsafe { WaitNode::next(node) };
                        if node.addr() == addr {
                            found = true;
                            // The address identifies this task's stack run.
                            // Keep the pointer from the list that owned it.
                            let ptr = NonNull::new(node.cast()).expect("a linked waiter");
                            wakes.push(WakeAction::Ready(at, RunPtr(ptr)));
                        // SAFETY: `node` came from `task.take_waiters()` and is in no list.
                        } else if !unsafe { task.push_waiter(node) } {
                            wakes.push(WakeAction::TaskNode(at, node));
                        }
                        node = next;
                    }
                    if found || task.is_finished() || self.stopping() {
                        break;
                    }
                    if round < 32 {
                        std::hint::spin_loop();
                    } else {
                        std::thread::yield_now();
                    }
                }
            }
            ParkedKind::Channel(leave) => {
                let ptr = leave.0.as_ptr();
                debug_assert_eq!(ptr.addr(), addr);
                // SAFETY: Run::park installed the registration under the
                // worker's parked lock. We still hold it. Even if a peer
                // already unlinked this node, Run::resume must acquire
                // that lock before the task can clear its wait or retire.
                let Some(Wait::Channel { chan, .. }) = (unsafe { (*ptr).waits.as_ref() }) else {
                    unreachable!("a parked channel operation retains its wait")
                };
                if chan.remove(ptr.cast()) {
                    wakes.push(WakeAction::Ready(at, RunPtr(leave.0)));
                }
            }
            ParkedKind::Select(sel) => {
                if sel.fire() {
                    let owner = sel.owner();
                    debug_assert_eq!(owner.addr(), addr);
                    wakes.push(WakeAction::Ready(at, owner));
                }
            }
            ParkedKind::Socket(socket, dir) => {
                if let Some(parked) = socket.cancel_waiter(dir, addr) {
                    wakes.push(WakeAction::Socket(parked));
                }
            }
            ParkedKind::Effect(flight) => {
                if let Some((run, thread)) = flight.abandon() {
                    wakes.push(WakeAction::Flight(flight, thread, run));
                }
            }
            ParkedKind::Never(run) => {
                wakes.push(WakeAction::Ready(at, run));
            }
            ParkedKind::Cancel => {
                let mut cw = lock(&self.cancel_waiters);
                if let Some(pos) = cw.iter().position(|(_, r, _)| r.addr() == addr) {
                    let (_, run, thread) = cw.swap_remove(pos);
                    wakes.push(WakeAction::Ready(thread, run));
                }
            }
        }
    }

    fn apply_wake(&self, action: WakeAction) {
        match action {
            WakeAction::Ready(at, run) => self.push_ready(at, run),
            WakeAction::Flight(flight, at, run) => self.deliver_flight(&flight, at, run),
            WakeAction::Socket(parked) => {
                // SAFETY: `parked` was taken out of its socket under its lock.
                unsafe { parked.wake() };
            }
            WakeAction::TaskNode(at, node) => {
                // SAFETY: `node` was taken from a task's list whose push failed on finish.
                unsafe { self.wake_waiter(at, node) };
            }
        }
    }

    /// Blocking wait (for platforms without stack switching) until `target.live() == 0`,
    /// the run stops, or `caller` itself is cancelled.
    fn wait_for_live(
        &self,
        target: &TaskTree,
        caller: &TaskTree,
        cancel_ready: bool,
    ) -> Result<(), bool> {
        for _ in 0..SPINS {
            if target.live() == 0 {
                return Ok(());
            }
            if self.stopping() {
                return Err(false);
            }
            if cancel_ready && caller.is_cancelled() {
                return Err(true);
            }
            std::hint::spin_loop();
        }
        let mut p = lock(&self.pool);
        self.blocked.fetch_add(1, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        let r = loop {
            if target.live() == 0 {
                break Ok(());
            }
            if self.stopping() {
                break Err(false);
            }
            if cancel_ready && caller.is_cancelled() {
                break Err(true);
            }
            p = self.settled.wait(p).unwrap_or_else(PoisonError::into_inner);
        };
        self.blocked.fetch_sub(1, Ordering::SeqCst);
        r
    }

    /// Puts the stack runs of a list of waiters of a task, which this thread took, on the
    /// queue of thread `at`: each stack run in the list, and for the node of an arm of a
    /// `select` the stack run of its select, when this claims it (`wake_waiter`).
    fn wake_waiters(&self, at: usize, head: *mut WaitNode) {
        let mut node = head;
        while !node.is_null() {
            // SAFETY: this thread took the list, and the stack run of `node` is not on a
            // queue yet; its `next` is read before it is, and before an arm's node is
            // given up.
            let next = unsafe { WaitNode::next(node) };
            // SAFETY: this thread took the list `node` was in and does not push it again.
            unsafe { self.wake_waiter(at, node) };
            node = next;
        }
    }

    /// Puts the stack run that `node` stands for on the queue of thread `at`: its own, or
    /// for the node of an arm of a `select`, the one of its select when this claims it.
    ///
    /// # Safety
    ///
    /// This thread took the list of a task that `node` was in, and does not push the node
    /// again.
    #[inline(always)]
    unsafe fn wake_waiter(&self, at: usize, node: *mut WaitNode) {
        // SAFETY: as the caller guarantees.
        if unsafe { WaitNode::is_arm(node) } {
            // SAFETY: as the caller guarantees.
            unsafe { self.wake_watch(at, node) };
            return;
        }
        // SAFETY: `node` is not null.
        self.push_ready(at, RunPtr(unsafe { NonNull::new_unchecked(node.cast()) }));
    }

    /// `wake_waiter` for the node of an arm of a `select`, out of the path of a task
    /// that only stack runs wait for.
    ///
    /// # Safety
    ///
    /// As for `wake_waiter`.
    #[cold]
    #[inline(never)]
    unsafe fn wake_watch(&self, at: usize, node: *mut WaitNode) {
        // SAFETY: as the caller guarantees.
        if let Some(owner) = unsafe { claim_watch(node) } {
            self.push_ready(at, owner);
        }
    }

    /// Keeps `job`, the job of `task`, which has not started, in a task of its own, the
    /// carrier, which goes on the queue in its place: `task` then has a list of waiters,
    /// which a `select` that waits for it needs (`Here::select`; a stack run waits only
    /// for a task whose job a thread took, `value::TaskData`). The thread that runs the
    /// carrier's job finishes `task` (`finishes`).
    ///
    /// The pair is kept in the run and not in the job: a field of `Job` for it cost a
    /// `spawn` and a `wait` of a program with no `select` 0.2% more instructions (one
    /// million spawn-then-wait pairs, typed mode).
    fn carry(&self, task: &Task, job: Job) -> Task {
        let carrier = Task::pending(job);
        let mut all = lock(&self.carriers);
        all.push((carrier.clone(), task.clone()));
        self.carried.store(all.len(), Ordering::Release);
        carrier
    }

    /// The task that the job taken from `task` finishes: `task` itself, or, when `task`
    /// is a carrier (`carry`), the task the job was spawned as. A run with no carrier
    /// whose job is still to be taken pays one load.
    pub fn finishes(&self, task: Task) -> Task {
        if self.carried.load(Ordering::Acquire) == 0 {
            return task;
        }
        self.carried_by(task)
    }

    #[cold]
    #[inline(never)]
    fn carried_by(&self, task: Task) -> Task {
        let mut all = lock(&self.carriers);
        let Some(i) = (all.iter()).position(|(carrier, _)| carrier.as_ptr() == task.as_ptr())
        else {
            return task;
        };
        let (_, real) = all.swap_remove(i);
        self.carried.store(all.len(), Ordering::Release);
        real
    }

    /// A stop dropped the jobs on the queue, the carriers among them: their pairs go
    /// too, so that no task is kept for a job that will not run. A carrier whose job a
    /// thread took before is not in the list. Out of line, for `next_work`.
    #[cold]
    #[inline(never)]
    fn drop_carriers(&self) {
        let mut all = lock(&self.carriers);
        let dropped = std::mem::take(&mut *all);
        self.carried.store(0, Ordering::Release);
        drop(all);
        drop(dropped);
    }

    /// On one thread, the stack run that will run the queue (`start_scheduler`): always a
    /// dedicated stack, since the scheduler stays active while resuming every other stack
    /// run of the run. `None` when no stack could be mapped.
    fn scheduler_stack(&self) -> Option<RunPtr> {
        StackRun::make_dedicated()
    }

    /// Frees an unused dedicated scheduler stack.
    fn give_spare(&self, s: RunPtr) {
        // SAFETY: `s` came from `scheduler_stack` and never ran.
        unsafe { StackRun::free(s) };
    }

    /// On one thread: the home run `home`, which runs on this thread's own stack, must
    /// wait. The stack run `s` (`scheduler_stack`) starts to run the queue with `serve`,
    /// which first parks the home run, and this thread switches to it. Returns when the
    /// scheduler resumes the home run.
    ///
    /// # Safety
    ///
    /// Called by the task that runs on the home run, from a frame on this thread's stack,
    /// as for `Leave::suspend`, after the queue became the pool's (`Here::suspend`).
    /// `serve` and everything it borrows live until the run's caller called `hand_over`,
    /// which returns only when no stack run is live.
    unsafe fn start_scheduler(
        &self,
        s: RunPtr,
        home: Leave,
        waits: Wait,
        serve: &(dyn Fn() + Sync),
    ) {
        debug_assert!(self.tasks == 1 && home.is_home() && !home.was_resumed());
        let me = home.0.as_ptr();
        // SAFETY: the home run runs, so this thread holds it.
        unsafe { (*me).waits = Some(waits) };
        let home_ptr = RunPtr(home.0);
        let body: Body<'_> = Box::new(move |_| {
            let next = self.park(home_ptr, 0, false);
            debug_assert!(next.is_none());
            serve();
        });
        // SAFETY: only the lifetime changes; the caller guarantees that `body` runs and
        // is dropped while what it borrows lives.
        let body = unsafe { std::mem::transmute::<Body<'_>, Body<'static>>(body) };
        let sp = s.0.as_ptr();
        // SAFETY: a spare or a new stack run is held by this thread alone.
        unsafe { (*sp).body = Some(body) };
        self.scheduler.store(sp, Ordering::Relaxed);
        self.make_live(&mut lock(&self.pool), home.0);
        // SAFETY: as for `Leave::suspend`; the scheduler's `sp` is the one `prepare` made
        // or its last `switch` stored, and it starts its body, which parks the home run
        // and resumes it (`Run::resume`, which stores its own `sp` in the home run's
        // `back`) when what it waits for can go on.
        let m = unsafe {
            tsan_enter(sp);
            switch::switch(&raw mut (*me).sp, (*sp).sp, RESUME)
        };
        debug_assert_eq!(m, RESUME);
        // SAFETY: resumed, so this thread holds the home run again.
        unsafe { (*me).waits = None };
    }

    /// On one thread: the home run `home` finished what it ran on the thread's own stack
    /// (the entry, or a job left when the entry returned). When a task waited and the
    /// scheduler runs the queue, this switches back to it, which runs the queue to its end,
    /// and returns when it did; then no stack run is live.
    pub fn hand_over(&self, home: &HomeRun) {
        let s = self.scheduler.swap(std::ptr::null_mut(), Ordering::Relaxed);
        if s.is_null() {
            return;
        }
        let me = home.0.as_ptr();
        // SAFETY: the scheduler resumed the home run (`Run::resume` stored its `sp` in
        // the home run's `back`) and waits there; it gets `FINISHED`, retires the home
        // run, and runs the queue until no work and no stack run is left, then its body
        // ends and `stack_run_main` switches to the `sp` this stores in its `back`.
        let m = unsafe {
            debug_assert!((*me).back != 0, "the scheduler resumed the home run");
            tsan_leave(me);
            switch::switch(&raw mut (*s).back, (*me).back, FINISHED)
        };
        debug_assert_eq!(m, FINISHED);
        // SAFETY: the scheduler finished its body, and this thread holds it.
        unsafe { (*me).back = 0 };
        // SAFETY: `s` is the dedicated scheduler stack from `scheduler_stack`, now finished.
        unsafe { StackRun::free(RunPtr(NonNull::new_unchecked(s))) };
    }

    fn limit_error(&self) -> String {
        format!("the program ran more than {} steps", self.max_steps)
    }
}

impl Drop for Run<'_> {
    /// Frees the spare stack runs and breaks any remaining unreachable handle cycles.
    /// Every stack run finished before the run returned.
    fn drop(&mut self) {
        self.cycles.collect_at_end();
        poller::forget_left(|left| left.is_of(&self.queues));
        let p = self.pool.get_mut().unwrap_or_else(PoisonError::into_inner);
        assert!(
            p.live.is_empty()
                && self
                    .queues
                    .iter()
                    .all(|q| q.len.load(Ordering::Relaxed) == 0)
                && self.scheduler.get_mut().is_null(),
            "a stack run outlived its run"
        );
        debug_assert!(
            (self.flights.get_mut())
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty(),
            "a slow effect outlived its run's list"
        );
        for run in std::mem::take(&mut p.spares) {
            // SAFETY: a spare finished its last body, and the pool alone held it.
            unsafe { StackRun::free(run) };
        }
    }
}

/// A task that runs on a thread, the one it started with or one nested in the task below
/// it by a `wait` that runs its job: its name, and how many spawns it has made.
struct Level {
    name: Name,
    tree: TaskTree,
    spawned: u32,
    /// How many channels it made.
    channels: u32,
    /// How many listeners and connections it made (`crate::net::SocketId`).
    sockets: u32,
    /// In a replay: how this task fared with respect to `cancel` in the recorded run.
    replay_cancel: Option<ReplayCancel>,
    /// Whether cancellation may stop this task now (`true` in live runs; in replay,
    /// `false` for `NotCancelled` or while `taken < cap` for `AtSteps(cap)`).
    cancel_ready: bool,
}

/// Which task a `Level` is: one whose id is made (the entry, or a job whose id was read),
/// or a job's task, whose id is made only when an effect or a `spawn` reads it, so a job
/// that does neither allocates nothing for its id.
enum Name {
    Id(TaskId),
    Job(JobId),
}

/// What one thread of a run keeps: the run, and the tasks that run nested on the thread,
/// the one it started with first. It holds steps of the run while it lives.
pub struct Here<'r, 'h> {
    run: &'r Run<'h>,
    levels: Vec<Level>,
    /// Which task this is when the run stops (`Cause`): `ROOT` for the entry's.
    token: u64,
    /// The next `spawn` is the run's first, from which on the pool can start threads
    /// (`Run::root_with`).
    opens_pool: bool,
    /// The newest job this thread spawned, which is not on the queue yet: no thread of
    /// the pool was woken for it (`Effects::spawn_job`).
    next: Option<Task>,
    /// The stack run the task runs on, which a `wait` in machine code suspends
    /// (`Effects::wait_running`).
    leave: Option<Leave>,
    /// On one thread, the run's queue: the tasks spawned before `next`, oldest first.
    /// Only this thread reads it, so it takes no lock (`next_queued`), until a task waits
    /// (`Run::switched`).
    queue: VecDeque<Task>,
    /// The length of `queue` at which `enqueue` takes the started tasks out
    /// (`take_started`).
    queue_limit: usize,
    /// On one thread, for the `Here` of the thread that called the run: runs the queue on
    /// a stack run when a task first waits (`Run::start_scheduler`).
    serve: Option<&'r (dyn Fn() + Sync)>,
    /// The task that waited and what it waited for, when every task waited: its call
    /// stack goes to the run's error (`Run::add_waiting`).
    waited: Option<(TaskId, Waits)>,
    /// On more than one thread, the stack run the last channel operation of this task
    /// woke, out of the channel's list and on no queue yet: the thread runs it when this
    /// task is suspended or ends (`StackRun::handoff`), as a thread hands a blocked
    /// goroutine's partner to itself; it goes on the run's queue when this task takes
    /// steps, makes an effect, or wakes another.
    ready_next: Option<RunPtr>,
    /// `ready_next` was set before the last chunk of steps this task took.
    ready_aged: bool,
    /// The chunks of steps this task took since it last looked at the clock
    /// (`end_slice`), or since it last waited.
    chunks: u32,
    /// The time of its first look at the clock since it last waited, or 0.
    slice_start: u64,
}

/// A `Here` moves between threads with the stack run whose frames hold it.
const _: () = {
    const fn send<T: Send>() {}
    send::<Here<'static, 'static>>();
    send::<Job>();
    send::<Task>();
    send::<Value>();
    send::<Stack>();
    send::<Body<'static>>();
};

impl Here<'_, '_> {
    /// The id of the task that runs.
    pub fn id(&self) -> TaskId {
        match self.levels.last() {
            Some(level) => match &level.name {
                Name::Id(id) => id.clone(),
                Name::Job(j) => j.id(),
            },
            None => TaskId::root(),
        }
    }

    /// `id`, which a job's task makes once and keeps.
    fn kept_id(&mut self) -> TaskId {
        let Some(level) = self.levels.last_mut() else {
            return TaskId::root();
        };
        if let Name::Job(j) = &level.name {
            level.name = Name::Id(j.id());
        }
        match &level.name {
            Name::Id(id) => id.clone(),
            Name::Job(_) => unreachable!("the id was made above"),
        }
    }

    pub fn token(&self) -> u64 {
        self.token
    }

    /// The task runs on `leave`, or on its thread's own stack with `None`.
    pub fn on_stack_run(&mut self, leave: Option<Leave>) {
        self.leave = leave;
    }

    /// The task that waited when every task waited, and what it waited for.
    pub fn waited(&mut self) -> Option<(TaskId, Waits)> {
        self.waited.take()
    }

    /// Puts `task` on the queue: on more than one thread the run's, which wakes a thread
    /// of the pool; on one thread this thread's own, until a task waited.
    fn enqueue(&mut self, task: Task) {
        if self.run.alone() {
            self.queue.push_back(task);
            if self.queue.len() >= self.queue_limit {
                drop(take_started(&mut self.queue, &mut self.queue_limit));
            }
        } else {
            self.run.push(task);
        }
    }

    /// Suspends the stack run of this task until what it waits for can go on (`waits`),
    /// or the run stops. On one thread, the home run's first wait starts the scheduler
    /// first (`Run::start_scheduler`): the tasks this thread queued move to the pool's
    /// queue, oldest first. `Err` when no stack could be mapped for that.
    ///
    /// # Safety
    ///
    /// As for `Leave::suspend`: this task runs on `leave`, and the caller's frame is on
    /// its stack.
    unsafe fn suspend(&mut self, leave: Leave, waits: Wait) -> Result<(), ()> {
        let s = self.scheduler_for(leave)?;
        // SAFETY: as the caller guarantees.
        unsafe { self.suspend_with(leave, waits, s) };
        Ok(())
    }

    /// What `suspend` of `leave` needs first: nothing for a stack run that a thread resumed
    /// before, or the stack of the scheduler that the home run's first wait starts. `Err`
    /// when no stack could be mapped for it: the run stays as it is.
    fn scheduler_for(&self, leave: Leave) -> Result<Option<RunPtr>, ()> {
        if leave.was_resumed() {
            return Ok(None);
        }
        self.run.scheduler_stack().map(Some).ok_or(())
    }

    /// The runtime subtree handle of the currently running task.
    fn tree(&self) -> TaskTree {
        self.levels
            .last()
            .map_or_else(TaskTree::root, |l| l.tree.clone())
    }

    /// Whether the currently running task (or an ancestor) is cancelled and ready to stop.
    #[inline]
    fn is_cancelled(&self) -> bool {
        if !self.run.any_cancelled.load(Ordering::Acquire) {
            return false;
        }
        let Some(level) = self.levels.last() else {
            return false;
        };
        if !level.cancel_ready {
            return false;
        }
        level.tree.is_cancelled()
    }

    #[inline]
    fn cancel_ready(&self) -> bool {
        self.levels.last().is_none_or(|l| l.cancel_ready)
    }

    /// In a replay: suspends this task (`BeforeStart` or `AtSteps(cap)`) until `cancel`
    /// marks it cancelled (or the run stops).
    pub(crate) fn wait_for_cancel(&mut self) -> Result<(), String> {
        if self.is_cancelled() {
            return Err(TASK_CANCELLED.into());
        }
        if self.run.stopping() {
            return Err(STOPPED_WAITING.into());
        }
        let Some(leave) = self.leave else {
            // Blocking fallback when no stack switching is available.
            let caller = self.tree();
            crate::loan::settle();
            let mut p = lock(&self.run.pool);
            self.run.blocked.fetch_add(1, Ordering::SeqCst);
            fence(Ordering::SeqCst);
            let r = loop {
                if caller.is_cancelled() {
                    break Err(TASK_CANCELLED.into());
                }
                if self.run.stopping() {
                    break Err(STOPPED_WAITING.into());
                }
                p = self
                    .run
                    .settled
                    .wait(p)
                    .unwrap_or_else(PoisonError::into_inner);
            };
            self.run.blocked.fetch_sub(1, Ordering::SeqCst);
            return r;
        };
        self.publish();
        self.run.release();
        let r = loop {
            if self.is_cancelled() {
                break Err(TASK_CANCELLED.into());
            }
            if self.run.stopping() {
                break Err(STOPPED_WAITING.into());
            }
            // SAFETY: this task runs on `leave`, and this frame is on its stack.
            if unsafe { self.suspend(leave, Wait::Never) }.is_err() {
                break Err(NO_STACK.into());
            }
        };
        self.run.holders.hold();
        r
    }

    /// `suspend`, with the stack `scheduler_for` gave.
    ///
    /// # Safety
    ///
    /// As for `suspend`.
    unsafe fn suspend_with(&mut self, leave: Leave, waits: Wait, s: Option<RunPtr>) {
        self.chunks = 0;
        self.slice_start = 0;
        leave.set_task(self.tree(), self.cancel_ready());
        let Some(s) = s else {
            if let Some(r) = self.ready_next.take() {
                // SAFETY: this task runs on `leave`, so this thread holds it.
                unsafe { (*leave.0.as_ptr()).handoff = Some(r) };
            }
            // SAFETY: as the caller guarantees.
            unsafe { leave.suspend(waits) };
            leave.clear_task();
            return;
        };
        let serve = self
            .serve
            .expect("the home run of a run on one thread can start the scheduler");
        self.publish();
        {
            let mut p = lock(&self.run.pool);
            p.jobs.append(&mut self.queue);
            self.run.jobs_len.store(p.jobs.len(), Ordering::Relaxed);
        }
        self.run.switched.store(true, Ordering::Relaxed);
        self.run.alone.store(false, Ordering::Relaxed);
        // SAFETY: as the caller guarantees; the queue is the pool's; `serve` lives until
        // the caller of the run calls `hand_over` (`vm::run_alone`).
        unsafe { self.run.start_scheduler(s, leave, waits, serve) };
        leave.clear_task();
    }

    /// Notes what this task waited for when the run stopped because every task waited, or
    /// because the entry returned while tasks waited on the network.
    fn note_waiting(&mut self, waits: Waits) {
        if self.run.deadlocked() || self.run.stranded() || self.run.trace_ended() {
            self.waited = Some((self.id(), waits));
        }
    }

    /// The error `message` of a call that the run, which is stopping, does not start: of
    /// an effect (`Effects::effect`), of a channel operation (`Effects::channel`), and of
    /// a `select` (`select_turn`). These three are every place where a call is refused
    /// for a stop; every other test of `Run::stopping` in a call ends a wait
    /// (`stopped_waiting`). In a run whose host records, the refusal is noted for the
    /// record of the stop (`Book::refused`), where `Counted` finds it: the text of the
    /// error does not say it.
    #[cold]
    #[inline(never)]
    fn refuse(&mut self, message: &str) -> String {
        if let Some(book) = self.run.book() {
            lock(book).refused.insert((self.token, self.levels.len()));
        }
        message.into()
    }

    /// The error of a wait that ended because the run stopped.
    fn stopped_waiting(&mut self, waits: Waits) -> String {
        self.note_waiting(waits);
        match self.run.deadlocked() {
            true => EVERY_TASK_WAITS.into(),
            false => STOPPED_WAITING.into(),
        }
    }

    /// Tries `op` on `c` at `turn`, and wakes the waiters it lets go on. Records the
    /// operation when the run records.
    fn attempt(&mut self, c: &Channel, op: Op, turn: Turn) -> Tried {
        self.track(c, &op);
        self.try_channel(c, op, turn, false)
    }

    /// Gives the channel to the cycle collector before the first value that can hold a
    /// reference is sent on it. Every path to a send calls this first: `channel`, whose
    /// buffered transfer does not go through `try_channel`, and `attempt`.
    #[inline]
    fn track(&self, c: &Channel, op: &Op) {
        if let Op::Send(v) = op
            && crate::value::is_container(v)
            && c.mark_registered()
        {
            self.run.cycles.register_channel(c);
        }
    }

    /// Only the first attempt of an ordinary live transfer may back off.
    /// Timed receives, select arms and retries after a wake use `attempt`.
    fn try_channel(&mut self, c: &Channel, op: Op, turn: Turn, backoff: bool) -> Tried {
        let kind = op.kind();
        let (a, woken) =
            c.attempt_with_backoff(op, turn, self.run.orders && turn != Turn::Any, backoff);
        self.finish_channel(c, kind, turn, a, woken)
    }

    fn finish_channel(
        &mut self,
        c: &Channel,
        kind: Kind,
        turn: Turn,
        a: Attempt,
        woken: Woken,
    ) -> Tried {
        self.wake(woken);
        match a {
            Attempt::Done(d) => {
                if self.run.orders {
                    self.record(c, kind, d.n);
                    if self.run.observes && kind == Kind::Receive {
                        self.observe(Seen::Received(d.received.as_ref()));
                    }
                }
                Tried::Done(d.received)
            }
            Attempt::Failed(message, n) => {
                if self.run.orders {
                    self.record(c, kind, n);
                }
                Tried::Failed(message.into())
            }
            Attempt::Waits(op) => Tried::Waits(Pending { op, turn }),
            Attempt::Diverged { n } => {
                let id = self.kept_id();
                let Turn::At(recorded) = turn else {
                    unreachable!("only an operation with a turn diverges")
                };
                let message = self
                    .run
                    .host(|h| h.channel_diverged(&id, c.id(), kind, recorded, n));
                self.run.stop_by(self.token);
                Tried::Failed(message)
            }
        }
    }

    /// The thread of the pool this task runs on: the queue the stack runs it wakes go to.
    fn thread(&self) -> usize {
        self.leave.map_or(0, Leave::thread)
    }

    /// Puts the stack runs a channel operation woke on this thread's queue. On more than
    /// one thread, the first of them is kept in `ready_next` instead, with no lock taken,
    /// and the one kept before goes on the queue.
    ///
    /// In its callers, as it was while `attempt` was the only one: as a call, each
    /// operation that wakes nobody paid for the call (the channels benchmark, part a,
    /// 1.3% more instructions).
    #[inline(always)]
    fn wake(&mut self, woken: Woken) {
        if woken.0.is_null() {
            return;
        }
        let at = self.thread();
        let Some(first) = self.run.wake_or_keep(woken, at, self.leave.is_some()) else {
            return;
        };
        if let Some(before) = self.ready_next.replace(first) {
            self.run.push_ready(at, before);
        }
        self.ready_aged = false;
    }

    /// Puts the stack run kept in `ready_next` on this thread's queue.
    fn publish_ready(&mut self) {
        if let Some(r) = self.ready_next.take() {
            self.run.push_ready(self.thread(), r);
        }
    }

    /// Writes operation `kind` with number `n` of `c` to the host, which records it.
    fn record(&mut self, c: &Channel, kind: Kind, n: u64) {
        let id = self.kept_id();
        let ended = self.run.host(|h| {
            h.channel_done(&id, c.id(), kind, n);
            h.ended()
        });
        if ended {
            self.run.stop_by(self.token);
        }
    }

    /// Puts the job kept in `next` on the queue.
    fn publish(&mut self) {
        if let Some(task) = self.next.take() {
            self.enqueue(task);
        }
    }

    /// `publish`, for the caller of a run on one thread once the entry returned
    /// (`vm::run_alone`).
    pub fn publish_next(&mut self) {
        self.publish();
    }

    /// `wait_running` on a thread that has no stack run to suspend: the thread blocks
    /// until `task` finishes. Only a run without stack runs (`Run::stack_runs`) gets here,
    /// on a platform without stack switching (`switch::available`); this goes when the
    /// switch is ported there.
    fn wait_blocking(&mut self, task: &Task) -> Result<(), String> {
        // On one thread a task waits for one that runs only after a task waited in a
        // channel operation, which needs stack runs; a job then runs on its own stack
        // run unless the system gave no stack for it.
        if self.run.tasks == 1 {
            return Err(NO_STACK.into());
        }
        self.publish();
        self.run.release();
        let caller = self.tree();
        let r = self.run.wait_for(task, &caller, self.cancel_ready());
        self.run.holders.hold();
        match r {
            Ok(()) => Ok(()),
            Err(true) => Err(TASK_CANCELLED.into()),
            Err(false) => Err("the run stopped while the task waited".to_string()),
        }
    }

    /// On one thread, the oldest task on the queue, whose job the thread runs unless a
    /// `wait` took it: the jobs left when the entry returned, then the jobs those spawn,
    /// in the order of their spawns.
    pub fn next_queued(&mut self) -> Option<Task> {
        debug_assert_eq!(self.run.tasks, 1, "a run on one thread has its queue here");
        self.publish();
        self.queue.pop_front()
    }
}

impl Drop for Here<'_, '_> {
    /// The job kept in `next` goes on the queue: a job that nothing waits for still runs.
    /// On one thread the queue is this one's, and the jobs left on it go to the run,
    /// which drops them when it ends (`Run::drop_jobs_left`): the run stopped.
    fn drop(&mut self) {
        self.publish();
        if !self.queue.is_empty() {
            lock(&self.run.pool).left.extend(self.queue.drain(..));
        }
        if let Some(r) = self.ready_next.take() {
            match self.leave {
                // SAFETY: this task runs on `leave`, so this thread holds it; it is about
                // to finish, and the thread resumes `r` next.
                Some(leave) => unsafe { (*leave.0.as_ptr()).handoff = Some(r) },
                None => self.run.push_ready(self.thread(), r),
            }
        }
        self.run.release();
    }
}

impl Here<'_, '_> {
    /// Whether work other than this task exists while the run does not overlap yet
    /// (`Run::overlaps`): on one thread before any task waited, a job on this thread's
    /// queue. (No task waits, no stack run is ready, and no effect is in flight then; on
    /// more threads, before the first `spawn`, the entry's task is alone.) A waiting effect
    /// (`Slow::Waits`) leaves the thread then, so the jobs run while it waits.
    fn other_work(&self) -> bool {
        self.run.alone() && (self.next.is_some() || !self.queue.is_empty())
    }

    /// Runs `perform`, the call of a slow effect, on a thread for blocking calls while
    /// this task's stack run `leave` is suspended (`Flight`). This task holds no steps
    /// meanwhile: `unused` gives back the ones it did not count. `Ok(None)` when the run
    /// stopped first: the call's end is dropped. On one thread, the home run's first
    /// suspension starts the scheduler, as the first `wait` that must suspend does;
    /// `Err` with `perform` when no stack could be mapped for it, to run here.
    fn in_flight(
        &mut self,
        leave: Leave,
        perform: Perform,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Option<Result<Value, String>>, Perform> {
        self.in_flight_until(leave, perform, None, unused)
    }

    /// `in_flight`, for a call with a time limit: when the clock of the timers is at
    /// `deadline` before the call ended, the flight ends with `Unit` and the call's own
    /// end is dropped (`Flight`).
    fn in_flight_until(
        &mut self,
        leave: Leave,
        perform: Perform,
        deadline: Option<u64>,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Option<Result<Value, String>>, Perform> {
        // On one thread the home run's first wait starts the scheduler, which needs a
        // stack: without one the call runs here.
        let Ok(scheduler) = self.scheduler_for(leave) else {
            return Err(perform);
        };
        let flight = Arc::new(Flight {
            sleeps: false,
            task_tree: self.tree(),
            cancel_ready: self.cancel_ready(),
            state: Mutex::new(FlightState::Running),
            cancel: Cancel::default(),
            run: NonNull::from(self.run).cast(),
            slot: AtomicUsize::new(0),
        });
        if !self.run.board(&flight) {
            if let Some(s) = scheduler {
                self.run.give_spare(s);
            }
            return Ok(None);
        }
        // As `wait_running`: a task that waits holds no steps.
        self.give_back(unused());
        self.publish();
        self.run.release();
        let call = Arc::clone(&flight);
        blocking::submit(Box::new(move || call.perform(perform)));
        // A timer that cannot be set leaves the call without its limit.
        let timer = deadline.and_then(|at| {
            let target: Arc<dyn Expires> = flight.clone();
            poller::set(at, self.run.owner(), target, 0, 0).ok()
        });
        // SAFETY: this task runs on `leave`, and this frame is on its stack; see the
        // comment in `Leave::suspend` for what is live across the switch.
        unsafe { self.suspend_with(leave, Wait::Effect(Arc::clone(&flight)), scheduler) };
        self.run.holders.hold();
        let ended = flight.take();
        self.run.unboard(&flight);
        if let Some(id) = timer {
            poller::cancel(id);
        }
        match ended {
            None => Ok(None),
            Some(Ok(result)) => Ok(Some(result)),
            // The call panicked: the panic is this task's, as if the call ran here.
            Some(Err(payload)) => resume_unwind(payload),
        }
    }

    /// Runs `perform` on the blocking pool when a wall-clock timeout is active and the
    /// task cannot suspend its own stack, so non-cancellable host calls (e.g. `read_line()`)
    /// cannot hold the execution thread past the deadline.
    fn perform_with_timeout(&self, perform: Perform) -> Result<Result<Value, String>, String> {
        type DoneSlot = Mutex<Option<std::thread::Result<Result<Value, String>>>>;
        let done: Arc<(DoneSlot, Condvar)> = Arc::new((Mutex::new(None), Condvar::new()));
        let cancel = Arc::new(Cancel::default());
        let done_bg = Arc::clone(&done);
        let cancel_bg = Arc::clone(&cancel);
        blocking::submit(Box::new(move || {
            let res =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| perform.run(&cancel_bg)));
            let (m, cv) = &*done_bg;
            *lock(m) = Some(res);
            cv.notify_all();
        }));
        let (m, cv) = &*done;
        let mut guard = lock(m);
        loop {
            if let Some(res) = guard.take() {
                return match res {
                    Ok(v) => Ok(v),
                    Err(payload) => resume_unwind(payload),
                };
            }
            if self.run.stopping.load(Ordering::Acquire) {
                cancel.stop();
                return Err(STOPPED_IN_AN_EFFECT.into());
            }
            let (ng, _) = cv
                .wait_timeout(guard, std::time::Duration::from_millis(20))
                .unwrap_or_else(|e| e.into_inner());
            guard = ng;
        }
    }

    /// Performs `perform`, the part of a slow effect that waits for the world, without the
    /// host: other tasks make effects meanwhile. A task on a stack run leaves its thread
    /// too, once another task can run (`Run::overlaps`) or a wall-clock timeout is active.
    /// `Err` when the run stopped first: the error that stops the task.
    fn perform_slow(
        &mut self,
        perform: Perform,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Result<Value, String>, String> {
        // The call can take long, also on this thread.
        crate::loan::settle();
        let has_timeout = self.run.timeout_ms().is_some();
        let leaves = match perform.kind() {
            Slow::Fs => self.run.overlaps() || has_timeout,
            Slow::Waits => self.run.overlaps() || self.other_work() || has_timeout,
        };
        Ok(match self.leave {
            Some(leave) if leaves => match self.in_flight(leave, perform, unused) {
                Ok(Some(result)) => result,
                Ok(None) => {
                    if self.is_cancelled() {
                        return Err(TASK_CANCELLED.into());
                    }
                    return Err(STOPPED_IN_AN_EFFECT.into());
                }
                Err(perform) if has_timeout => return self.perform_with_timeout(perform),
                Err(perform) => perform.run(&self.run.run_cancel),
            },
            _ if has_timeout => return self.perform_with_timeout(perform),
            // Nothing else could run meanwhile (or the task has no stack run of its own,
            // on a platform without stack switching): the call runs to its end on this
            // thread, and a stop takes effect after it.
            _ => perform.run(&self.run.run_cancel),
        })
    }

    /// `sleep_ms(ms)` (plan 094): the task leaves its thread for at least `ms`
    /// milliseconds; with `ms` of 0 or less it gives up its thread once. With `record`,
    /// the host writes the trace line when the sleep ended (`Host::end`), as for a slow
    /// effect. `Err` when the run stopped while the task slept.
    fn sleep(
        &mut self,
        args: &[Value],
        record: bool,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Value, String> {
        if let Some(sb) = self.run.sandbox() {
            sb.check_effect_allowed(SLEEP_MS)?;
        }
        let ms = args[0].as_int();
        let deadline = poller::deadline(ms);
        // On a stack run; a task without one waits on its thread until the run stops.
        if deadline == poller::NEVER && self.leave.is_some() {
            return self.sleep_for_ever(unused);
        }
        match ms <= 0 {
            true => self.give_up_thread(unused),
            false => self.sleep_until(deadline, unused)?,
        }
        let result = Ok(Value::Unit);
        if record {
            let id = self.kept_id();
            let ended = self.run.host(|h| {
                h.end(&id, SLEEP_MS, args, &result);
                h.ended()
            });
            if ended {
                self.run.stop_by(self.token);
            }
        }
        result
    }

    /// Gives up the thread once: the task goes to the end of its thread's queue of ready
    /// tasks, and the ones before it run first. Before another task can run (on one
    /// thread before any task waited, on more before the first `spawn`) no task is ready,
    /// and the task goes on at once.
    fn give_up_thread(&mut self, unused: &mut dyn FnMut() -> u64) {
        let Some(leave) = self.leave else {
            return;
        };
        if !self.run.overlaps() || !leave.was_resumed() {
            return;
        }
        // As `wait_running`: a task that is not on a thread holds no steps, so that a
        // task that waits for steps does not wait for this one.
        self.give_back(unused());
        self.publish();
        self.run.release();
        // SAFETY: this task runs on `leave`, and this frame is on its stack; see the
        // comment in `Leave::suspend` for what is live across the switch. A thread
        // resumed `leave` before, so no scheduler has to start.
        unsafe { self.suspend_with(leave, Wait::Yield, None) };
        self.run.holders.hold();
    }

    /// Gives up the thread when this task has computed for `SLICE` since it last waited and
    /// a task is ready on the thread or a job is queued: without this, tasks that compute
    /// on every thread would keep each of those from going on. True when it did.
    ///
    /// Only on more than one thread, where no order of the tasks is promised: a run on one
    /// thread has the order its program fixes. A task that is ready on another thread's
    /// queue is left to that thread, whose task ends its slice too.
    #[cold]
    #[inline(never)]
    fn end_slice(&mut self) -> bool {
        self.chunks = 0;
        if !self.run.slices {
            return false;
        }
        let now = poller::now();
        if self.slice_start == 0 {
            self.slice_start = now;
            return false;
        }
        if now - self.slice_start < SLICE {
            return false;
        }
        let queue = &self.run.queues[self.thread()];
        let job = self.run.jobs_len.load(Ordering::Relaxed) > 0;
        if !job && queue.len.load(Ordering::Relaxed) == 0 {
            return false;
        }
        // A job and the tasks on the queue have the thread in turn, so neither keeps the
        // other from it.
        if job && queue.job_turn.fetch_xor(true, Ordering::Relaxed) {
            queue.job_first.store(true, Ordering::Relaxed);
        }
        self.give_up_thread(&mut || 0);
        true
    }

    /// Suspends the task until the clock of the timers is at `deadline`: a flight with no
    /// call, which its timer ends (`Flight`). The task holds no steps meanwhile, and no
    /// thread: on one thread, the home run's first wait starts the scheduler. A task with
    /// no stack run to suspend waits on its thread (`Run::wait_until`). `Err` when the run
    /// stopped first.
    fn sleep_until(
        &mut self,
        deadline: u64,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<(), String> {
        const STOPPED: &str = STOPPED_SLEEPING;
        let stack = (self.leave).and_then(|leave| Some((leave, self.scheduler_for(leave).ok()?)));
        let Some((leave, scheduler)) = stack else {
            // As `wait_running`: a task that waits holds no steps.
            self.give_back(unused());
            self.publish();
            self.run.release();
            let _ = self.run.host(|h| h.flush());
            let caller = self.tree();
            let slept = self.run.wait_until(deadline, &caller, self.cancel_ready());
            self.run.holders.hold();
            return match slept {
                Ok(()) => Ok(()),
                Err(true) => Err(TASK_CANCELLED.into()),
                Err(false) => Err(STOPPED.into()),
            };
        };
        let flight = Arc::new(Flight {
            sleeps: true,
            task_tree: self.tree(),
            cancel_ready: self.cancel_ready(),
            state: Mutex::new(FlightState::Running),
            cancel: Cancel::default(),
            run: NonNull::from(self.run).cast(),
            slot: AtomicUsize::new(0),
        });
        if !self.run.board(&flight) {
            if let Some(s) = scheduler {
                self.run.give_spare(s);
            }
            if self.is_cancelled() {
                return Err(TASK_CANCELLED.into());
            }
            return Err(STOPPED.into());
        }
        self.give_back(unused());
        self.publish();
        self.run.release();
        let target: Arc<dyn Expires> = flight.clone();
        let timer = poller::set(deadline, self.run.owner(), target, 0, 0);
        // The poller cannot start: the flight ends with that error, which stops the task.
        if let Err(e) = &timer {
            flight.end(Ok(Err(e.clone())));
        }
        // SAFETY: this task runs on `leave`, and this frame is on its stack; see the
        // comment in `Leave::suspend` for what is live across the switch.
        unsafe { self.suspend_with(leave, Wait::Effect(Arc::clone(&flight)), scheduler) };
        self.run.holders.hold();
        let ended = flight.take();
        self.run.unboard(&flight);
        // A stop that abandoned the flight left its timer set, unless it took it out.
        if let Ok(id) = timer {
            poller::cancel(id);
        }
        match ended {
            None if self.is_cancelled() => Err(TASK_CANCELLED.into()),
            None => Err(STOPPED.into()),
            Some(Ok(result)) => result.map(|_| ()),
            Some(Err(payload)) => resume_unwind(payload),
        }
    }

    /// `receive_within(channel, ms)` (plan 094): `Ok` with what a `receive` gives, or
    /// `Err("timed out")` when no value came and the channel was not closed within `ms`
    /// milliseconds; with `ms` of 0 or less, what is there now.
    ///
    /// A run that records writes which happened (`Here::attempt` writes the `receive`
    /// with its number, `Host::channel_timed_out` the line without one), and a replay
    /// follows the line (`Host::timed_receive`): it takes its turn as a `receive` does,
    /// or returns `Err` at once, and sets no timer.
    ///
    /// The wait, and the race between the time and a value. The task tries under the
    /// channel's lock (`Channel::attempt`); when it would wait it sets a timer of the
    /// poller whose target is the channel, with its stack run's node, and is suspended
    /// and parked in the channel's list of receivers, unless a value came or the timer
    /// is gone by then (`Channel::park_timed`). Two events take it out of the list, each
    /// under the channel's lock, so one of them does and the other finds it gone: an
    /// operation that lets a receiver go on (a send, a close), and the time
    /// (`ChannelData::expired`). Whichever woke it, the task tries again under the lock
    /// first: a value that is there is taken, so a send that woke this task is never
    /// left for a receiver nobody woke. When it would wait again it looks at the clock:
    /// a deadline that has passed gives `Err("timed out")`, and else it waits again with
    /// a new timer for the same deadline. A timed-out call takes no value and no place
    /// in the channel's order: the next `receive` gets the next value.
    ///
    /// | event                         | the task is in the list              | it is not |
    /// |-------------------------------|--------------------------------------|-----------|
    /// | a send or a close (`attempt`) | out of the list, on a queue          | nothing   |
    /// | the time (`expired`)          | out of the list, timed out, on a queue | nothing |
    /// | park, a value there or the timer gone | (not linked) on a queue      |           |
    ///
    /// The task counts in `Run::running` as `SOCKET` and in `Run::timed` from before the
    /// timer is set, so the run does not settle and reports no `every task is waiting`
    /// while the timer is set. The thread that takes the task out for the time moves that
    /// count to the queue's (`wake_timed_out`); a channel operation counts the queue's
    /// place itself, so the task gives its `SOCKET` back when it was not timed out. A
    /// stop tells the timer at once (`poller::expire_owned`).
    fn receive_within(
        &mut self,
        args: &[Value],
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Value, String> {
        let c = &*crate::vm::as_channel(&args[0]);
        let ms = args[1].as_int();
        let turn = match self.run.orders {
            false => Turn::Any,
            // A limit too far for the clock is no limit: the call is a `receive`, for the
            // host that records or replays too, so that the record of a stop and its
            // replay name the call the same way.
            true if poller::deadline(ms) == poller::NEVER => {
                return match self.channel(c, Op::Receive) {
                    Tried::Done(v) => Ok(received(v)),
                    Tried::Failed(message) => Err(message),
                    Tried::Waits(pending) => {
                        self.give_back(unused());
                        self.channel_wait(c, pending).map(received)
                    }
                };
            }
            true => {
                let id = self.kept_id();
                let (how, ended) = self.run.host(|h| (h.timed_receive(&id, c.id()), h.ended()));
                if ended {
                    self.run.stop_by(self.token);
                }
                match how? {
                    TimedReceive::Receive(turn) => turn,
                    TimedReceive::TimedOut => return Ok(err(net::TIMED_OUT)),
                    TimedReceive::Never => return self.never(RECEIVE_WITHIN, unused),
                }
            }
        };
        let pending = match self.attempt(c, Op::Receive, turn) {
            Tried::Done(v) => return Ok(received(v)),
            Tried::Failed(message) => return Err(message),
            Tried::Waits(pending) => pending,
        };
        // A replay follows its line: the call got a value or the close, at its turn.
        let deadline = poller::deadline(ms);
        // Also a limit too far for the clock (`poller::NEVER`): the call is a `receive`,
        // which is listed when every task waits.
        if turn != Turn::Any || deadline == poller::NEVER {
            self.give_back(unused());
            return self.channel_wait(c, pending).map(received);
        }
        let got = match poller::now() >= deadline {
            true => None,
            false => self.receive_until(c, deadline, unused)?,
        };
        match got {
            Some(v) => Ok(received(v)),
            None => {
                if self.run.orders {
                    let id = self.kept_id();
                    let ended = self.run.host(|h| {
                        h.channel_timed_out(&id, c.id());
                        h.ended()
                    });
                    if ended {
                        self.run.stop_by(self.token);
                    }
                }
                Ok(err(net::TIMED_OUT))
            }
        }
    }

    /// Waits for a value of `c`, or its close, until the clock of the timers is at
    /// `deadline` (`receive_within`, whose comment has the states): what a `receive`
    /// gives, or `None` when the time ended first. `Err` when the run stopped first.
    fn receive_until(
        &mut self,
        c: &Channel,
        deadline: u64,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Option<Option<Value>>, String> {
        let Some(leave) = self.leave else {
            return Err(NO_STACK.into());
        };
        if self.is_cancelled() {
            return Err(TASK_CANCELLED.into());
        }
        // As `wait_running`: a task that waits holds no steps.
        self.give_back(unused());
        self.publish();
        self.run.release();
        let node: *mut WaitNode = leave.0.as_ptr().cast();
        let r = loop {
            if poller::now() >= deadline {
                break Ok(None);
            }
            self.run.timed_enter();
            let set = poller::set(deadline, self.run.owner(), c.expires(), node.addr(), 0);
            let timer = match set {
                Ok(timer) => timer,
                Err(e) => {
                    self.run.timed_leave();
                    break Err(e);
                }
            };
            // After the timer is set: a stop that came before tells no timer set after
            // it (`Run::stop_by`).
            if self.run.stopping() {
                poller::cancel(timer);
                self.run.timed_leave();
                break Err(self.stopped_waiting(Waits::Receive));
            }
            if self.is_cancelled() {
                poller::cancel(timer);
                self.run.timed_leave();
                break Err(TASK_CANCELLED.into());
            }
            // Counted while this thread still counts as running (see `SOCKET`).
            self.run.running.fetch_add(SOCKET, Ordering::AcqRel);
            let wait = Wait::Channel {
                chan: c.clone(),
                kind: Kind::Receive,
                turn: Turn::Any,
            };
            leave.set_timed(Some((timer, self.run)));
            // SAFETY: this task runs on `leave`, and this frame is on its stack; see the
            // comment in `Leave::suspend` for what is live across the switch.
            let suspended = unsafe { self.suspend(leave, wait) };
            leave.set_timed(None);
            if suspended.is_err() {
                self.run.running.fetch_sub(SOCKET, Ordering::AcqRel);
                poller::cancel(timer);
                self.run.timed_leave();
                break Err(NO_STACK.into());
            }
            // First, under the channel's lock: the thread that woke this task for the
            // time holds that lock until it is done with the run (`wake_timed_out`).
            let tried = self.attempt(c, Op::Receive, Turn::Any);
            if !leave.take_timed_out() {
                self.run.running.fetch_sub(SOCKET, Ordering::AcqRel);
            }
            self.run.timed_leave();
            poller::cancel(timer);
            match tried {
                Tried::Done(v) => break Ok(Some(v)),
                Tried::Failed(message) => break Err(message),
                Tried::Waits(_) if self.run.stopping() => {
                    break Err(self.stopped_waiting(Waits::Receive));
                }
                Tried::Waits(_) if self.is_cancelled() => {
                    break Err(TASK_CANCELLED.into());
                }
                Tried::Waits(_) => {}
            }
        };
        self.run.holders.hold();
        r
    }

    /// A call `name` that never ends (`Begun::Never`): the task waits until the run stops,
    /// and then leaves through its stop path.
    fn never(&mut self, name: &str, unused: &mut dyn FnMut() -> u64) -> Result<Value, String> {
        let waits = match (name, crate::host::slow(name)) {
            (SLEEP_MS, _) => Waits::Time(SLEEP_MS),
            (RECEIVE_WITHIN, _) => Waits::Time(RECEIVE_WITHIN),
            (_, Some((slow, _))) => Waits::Effect(slow),
            _ if net::is_net(name) => net::waits(name),
            // An effect that cannot wait: the task ran past the place where the
            // recorded run stopped it.
            _ => Waits::Past,
        };
        self.run.never.fetch_add(1, Ordering::SeqCst);
        let r = self.wait_for_the_stop(waits, unused);
        self.run.never.fetch_sub(1, Ordering::SeqCst);
        r
    }

    /// In a replay that follows the record of a stop: this task is at the place where
    /// the recorded run stopped it (`Counted`). It waits until the run stops, as a call
    /// that never ends. It holds no steps it did not count.
    #[cold]
    fn wait_past(&mut self) -> Result<Value, String> {
        self.run.never.fetch_add(1, Ordering::SeqCst);
        let r = self.wait_for_the_stop(Waits::Past, &mut || 0);
        self.run.never.fetch_sub(1, Ordering::SeqCst);
        r
    }

    /// A `sleep_ms` whose time is too far for the clock (`poller::NEVER`): a wait that
    /// nothing in the run can end. The task waits as a task in a channel operation that
    /// cannot go on: it counts nowhere, so it does not keep the run alive after the entry
    /// returned, and when every task waits it is listed with `sleep_ms`. It leaves when
    /// the run stops. A live run and a replay both come here: the sleep has no line in a
    /// trace, as it never ended.
    fn sleep_for_ever(&mut self, unused: &mut dyn FnMut() -> u64) -> Result<Value, String> {
        self.wait_for_the_stop(Waits::Time(SLEEP_MS), unused)
    }

    /// Suspends the task until the run stops, in a wait for `waits` that never ends.
    fn wait_for_the_stop(
        &mut self,
        waits: Waits,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Value, String> {
        let Some(leave) = self.leave else {
            return Err(NO_STACK.into());
        };
        if self.is_cancelled() {
            return Err(TASK_CANCELLED.into());
        }
        // As `wait_running`: a task that waits holds no steps.
        self.give_back(unused());
        self.publish();
        self.run.release();
        let r = loop {
            if self.run.stopping() {
                break Err(self.stopped_waiting(waits));
            }
            if self.is_cancelled() {
                break Err(TASK_CANCELLED.into());
            }
            // SAFETY: this task runs on `leave`, and this frame is on its stack; see the
            // comment in `Leave::suspend` for what is live across the switch.
            if unsafe { self.suspend(leave, Wait::Never) }.is_err() {
                break Err(NO_STACK.into());
            }
        };
        self.run.holders.hold();
        r
    }

    /// The id of the next socket this task makes.
    fn next_socket(&mut self) -> SocketId {
        let maker = self.kept_id();
        let level = self.levels.last_mut().expect("a task runs");
        level.sockets += 1;
        SocketId {
            maker,
            k: level.sockets,
        }
    }

    /// Makes call `name` of the `net` effect with `args` on real sockets, without the
    /// host's lock; with `record`, the host writes its trace line (`Host::end`). An
    /// operation that would wait suspends the task until the poller says its socket may go
    /// on (`socket_op`). `Err` with the error that stops the task: a `max` below 1, or the
    /// run stopped while the task waited.
    fn net(
        &mut self,
        name: &str,
        args: &[Value],
        record: bool,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Value, String> {
        if let Some(sb) = self.run.sandbox() {
            sb.check_effect_allowed(name)?;
        }
        // A call with a time limit is the call without one, with a deadline for all of
        // it (plan 094): the last argument is the time in milliseconds.
        // A limit too far for the clock (`poller::NEVER`) is no limit: the call is the one
        // without it, so a task in it is listed when every task waits or the entry
        // returned, as no timer would ever end its wait.
        let within =
            |ms: &Value| Some(poller::deadline(ms.as_int())).filter(|&at| at != poller::NEVER);
        let (call, deadline) = match name {
            "net_accept_within" => ("net_accept", within(&args[1])),
            "net_connect_within" => ("net_connect", within(&args[1])),
            "net_read_within" => ("net_read", within(&args[2])),
            "net_write_within" => ("net_write", within(&args[2])),
            "udp_recv_within" => ("udp_recv", within(&args[2])),
            "tls_connect_within" => ("tls_connect", within(&args[2])),
            "tls_accept_within" => ("tls_accept", within(&args[3])),
            "unix_connect_within" => ("unix_connect", within(&args[1])),
            _ => (name, None),
        };
        let result = match call {
            "net_read" => {
                let max = args[1].as_int();
                if max < 1 {
                    return Err(net::bad_max(name, max));
                }
                let c = &*as_socket(&args[0]);
                let res = if c.is_tls() {
                    self.tls_drive(name, c, Dir::Read, deadline, unused, |s| {
                        s.read(max as usize)
                    })?
                } else {
                    let read = |fd| net::read(fd, max as usize);
                    self.socket_op(name, c, Dir::Read, deadline, unused, read)?
                };
                match res {
                    Ok(b) => Ok(ok(Value::Bytes(b))),
                    Err(e) => Ok(err(&e)),
                }
            }
            "net_write" => {
                let c = &*as_socket(&args[0]);
                let data = args[1].as_bytes().as_slice();
                let mut at = 0;
                let res = if c.is_tls() {
                    self.tls_drive(name, c, Dir::Write, deadline, unused, |s| {
                        s.write_all(data, &mut at)
                    })?
                } else {
                    let write = |fd| {
                        while at < data.len() {
                            match net::write(fd, &data[at..]) {
                                Io::Done(n) => at += n,
                                Io::Again => return Io::Again,
                                Io::Failed(e) => return Io::Failed(e),
                            }
                        }
                        Io::Done(())
                    };
                    self.socket_op(name, c, Dir::Write, deadline, unused, write)?
                };
                match res {
                    Ok(()) => Ok(ok(Value::Unit)),
                    Err(e) => Ok(err(&e)),
                }
            }
            "net_accept" => {
                let l = &*as_socket(&args[0]);
                let id = self.next_socket();
                match self.socket_op(name, l, Dir::Read, deadline, unused, net::accept)? {
                    Ok(fd) => {
                        let c = self.adopt(Socket::new(id, net::Kind::Conn, fd));
                        Ok(ok(Value::handle(c)))
                    }
                    Err(e) => Ok(err(&e)),
                }
            }
            "net_close" | "net_close_listener" | "udp_close" => {
                as_socket(&args[0]).close();
                Ok(Value::Unit)
            }
            "net_close_write" => {
                as_socket(&args[0]).close_write();
                Ok(Value::Unit)
            }
            _ => self.net_other(call, name, args, deadline, unused),
        };
        if record && !matches!(&result, Err(e) if left_a_wait(e)) {
            self.record_net_end(name, args, &result);
        }
        result
    }

    #[cold]
    #[inline(never)]
    fn record_net_end(&mut self, name: &str, args: &[Value], result: &Result<Value, String>) {
        let id = self.kept_id();
        let ended = self.run.host(|h| {
            h.end(&id, name, args, result);
            h.ended()
        });
        if ended {
            self.run.stop_by(self.token);
        }
    }

    /// Less frequent network operations (`net_listen`, `net_connect`, UDP, TLS handshake,
    /// Unix sockets), kept out of `Here::net`'s stack frame so idle connections waiting
    /// in `net_read` save minimal stack bytes.
    #[inline(never)]
    fn net_other(
        &mut self,
        call: &str,
        name: &str,
        args: &[Value],
        deadline: Option<u64>,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Value, String> {
        match call {
            "net_listen" => self.net_listen(args[0].as_text(), unused),
            "net_connect" => self.net_connect(name, args[0].as_text(), deadline, unused),
            "unix_listen" => self.unix_listen(args[0].as_text()),
            "unix_connect" => self.unix_connect(name, args[0].as_text(), deadline, unused),
            "net_listener_address" | "udp_address" => {
                Ok(Value::text(&as_socket(&args[0]).address(false)))
            }
            "net_peer_address" => Ok(Value::text(&as_socket(&args[0]).address(true))),
            "tls_protocol" => Ok(Value::text(&as_socket(&args[0]).tls_protocol())),
            "tls_group" => Ok(Value::text(&as_socket(&args[0]).tls_group())),
            "udp_bind" => self.udp_bind(args[0].as_text(), unused),
            "udp_send" => {
                let s = &*as_socket(&args[0]);
                let target = args[1].as_text();
                let data = args[2].as_bytes().as_slice();
                if let Some(sb) = self.run.sandbox() {
                    sb.check_outbound_target(name, target, None)?;
                }
                match self.addresses(target, None, unused)? {
                    Found::Addresses(addrs) => {
                        let addrs = match self.run.sandbox() {
                            Some(sb) => sb.filter_outbound_addrs(name, target, None, addrs)?,
                            None => addrs,
                        };
                        let dest = addrs[0];
                        let send = |fd| net::udp_send(fd, &dest, data);
                        match self.socket_op(name, s, Dir::Write, None, unused, send)? {
                            Ok(n) => Ok(ok(Value::Int(n as i64))),
                            Err(e) => Ok(err(&e)),
                        }
                    }
                    Found::Failed(e) => Ok(err(&e)),
                    Found::TimedOut => unreachable!("a search without a time limit ends"),
                }
            }
            "udp_recv" => {
                let max = args[1].as_int();
                if max < 1 {
                    return Err(net::bad_max(name, max));
                }
                let s = &*as_socket(&args[0]);
                let recv = |fd| net::udp_recv(fd, max as usize);
                match self.socket_op(name, s, Dir::Read, deadline, unused, recv)? {
                    Ok((data, from)) => Ok(ok(Value::Record(
                        vec![Value::Bytes(data), Value::text(&from)].into(),
                    ))),
                    Err(e) => Ok(err(&e)),
                }
            }
            "tls_connect" => self.tls_connect(
                name,
                args[0].as_text(),
                args[1].as_text(),
                None,
                deadline,
                unused,
            ),
            "tls_connect_with_ca" => self.tls_connect(
                name,
                args[0].as_text(),
                args[1].as_text(),
                Some(args[2].as_text()),
                deadline,
                unused,
            ),
            "tls_upgrade" | "tls_upgrade_with_ca" => {
                let id = self.next_socket();
                match as_socket(&args[0]).take_for_tls() {
                    Ok(fd) => {
                        let conn = self.adopt(Socket::new(id, net::Kind::Conn, fd));
                        self.tls_client(
                            name,
                            conn,
                            args[1].as_text(),
                            args.get(2).map(Value::as_text),
                            None,
                            unused,
                        )
                    }
                    Err(e) => Ok(err(&e)),
                }
            }
            "tls_accept" => {
                let l = &*as_socket(&args[0]);
                let raw_cert = args[1].as_text();
                let raw_key = args[2].as_text();
                let (cert_path, key_path) = match self.run.sandbox() {
                    Some(sb) => (
                        sb.confine_path(name, raw_cert, false)?
                            .to_string_lossy()
                            .into_owned(),
                        sb.confine_path(name, raw_key, false)?
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    None => (raw_cert.to_string(), raw_key.to_string()),
                };
                let id = self.next_socket();
                match self.socket_op(name, l, Dir::Read, deadline, unused, net::accept)? {
                    Ok(fd) => {
                        let c = self.adopt(Socket::new(id, net::Kind::Conn, fd));
                        match crate::tls::TlsSession::server(c.fd(), &cert_path, &key_path) {
                            Err(e) => {
                                c.close();
                                Ok(err(&e))
                            }
                            Ok(session) => {
                                c.attach_tls(session);
                                match self.tls_drive(
                                    name,
                                    &c,
                                    Dir::Read,
                                    deadline,
                                    unused,
                                    |s| s.handshake_server(),
                                )? {
                                    Ok(()) => Ok(ok(Value::handle(c))),
                                    Err(e) => {
                                        c.close();
                                        if deadline.is_some_and(|at| poller::now() >= at) {
                                            Ok(err(net::TIMED_OUT))
                                        } else {
                                            Ok(err(&e))
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => Ok(err(&e)),
                }
            }
            other => unreachable!("`{other}` is not a function of the network"),
        }
    }

    /// `net_listen(address)`: a listener on the first address that `address` names on
    /// which one can be made.
    fn net_listen(
        &mut self,
        address: &str,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Value, String> {
        if let Some(sb) = self.run.sandbox() {
            sb.check_listen_allowed("net_listen", address)?;
        }
        let id = self.next_socket();
        let addrs = match self.addresses(address, None, unused)? {
            Found::Addresses(a) => a,
            Found::Failed(e) => return Ok(err(&e)),
            Found::TimedOut => unreachable!("a search without a time limit ends"),
        };
        let mut last = String::new();
        for a in &addrs {
            match net::listen(a) {
                Ok(fd) => {
                    let l = self.adopt(Socket::new(id, net::Kind::Listener, fd));
                    return Ok(ok(Value::handle(l)));
                }
                Err(e) => last = e,
            }
        }
        Ok(err(&format!("cannot listen on `{address}`: {last}")))
    }

    /// `net_connect(address)`, or `net_connect_within` with `deadline` (`name` says
    /// which): a connection to the first address that `address` names that takes it. The
    /// task waits while each connection is made. The deadline covers the search for a
    /// name and every address tried: when it has passed, the result is
    /// `Err("timed out")`, and the connection that was being made is closed.
    fn net_connect(
        &mut self,
        name: &str,
        address: &str,
        deadline: Option<u64>,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Value, String> {
        if let Some(sb) = self.run.sandbox() {
            sb.check_outbound_target(name, address, None)?;
        }
        let id = self.next_socket();
        let addrs = match self.addresses(address, deadline, unused)? {
            Found::Addresses(a) => a,
            Found::Failed(e) => return Ok(err(&e)),
            Found::TimedOut => return Ok(err(net::TIMED_OUT)),
        };
        let addrs = match self.run.sandbox() {
            Some(sb) => sb.filter_outbound_addrs(name, address, None, addrs)?,
            None => addrs,
        };
        let mut last = String::new();
        for a in &addrs {
            let (fd, done) = match net::connect(a) {
                Ok(made) => made,
                Err(e) => {
                    last = e;
                    continue;
                }
            };
            let c = self.adopt(Socket::new(id.clone(), net::Kind::Conn, fd));
            let made = match done {
                true => Ok(()),
                false => self.socket_op(name, &c, Dir::Write, deadline, unused, net::connected)?,
            };
            match made {
                Ok(()) => return Ok(ok(Value::handle(c))),
                Err(e) => {
                    c.close();
                    if deadline.is_some_and(|at| poller::now() >= at) {
                        return Ok(err(net::TIMED_OUT));
                    }
                    last = e;
                }
            }
        }
        Ok(err(&format!("cannot connect to `{address}`: {last}")))
    }

    /// `unix_listen(path)`: a non-blocking `AF_UNIX` stream listener bound to `path`.
    fn unix_listen(&mut self, path: &str) -> Result<Value, String> {
        let resolved = match self.run.sandbox() {
            Some(sb) => sb
                .resolve_unix_socket_path("unix_listen", path, true)?
                .to_string_lossy()
                .into_owned(),
            None => path.to_string(),
        };
        let id = self.next_socket();
        match net::unix_listen(&resolved) {
            Ok(fd) => {
                let l = self.adopt(Socket::new(id, net::Kind::Listener, fd));
                Ok(ok(Value::handle(l)))
            }
            Err(e) => Ok(err(&format!("cannot listen on `{path}`: {e}"))),
        }
    }

    /// `unix_connect(path)`, or `unix_connect_within` with `deadline`: a non-blocking
    /// `AF_UNIX` stream connection to `path`.
    fn unix_connect(
        &mut self,
        name: &str,
        path: &str,
        deadline: Option<u64>,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Value, String> {
        let resolved = match self.run.sandbox() {
            Some(sb) => sb
                .resolve_unix_socket_path(name, path, false)?
                .to_string_lossy()
                .into_owned(),
            None => path.to_string(),
        };
        let id = self.next_socket();
        let (fd, done) = match net::unix_connect(&resolved) {
            Ok(made) => made,
            Err(e) => return Ok(err(&format!("cannot connect to `{path}`: {e}"))),
        };
        let c = self.adopt(Socket::new(id, net::Kind::Conn, fd));
        let made = match done {
            true => Ok(()),
            false => self.socket_op(name, &c, Dir::Write, deadline, unused, net::connected)?,
        };
        match made {
            Ok(()) => Ok(ok(Value::handle(c))),
            Err(e) => {
                c.close();
                if deadline.is_some_and(|at| poller::now() >= at) {
                    Ok(err(net::TIMED_OUT))
                } else {
                    Ok(err(&format!("cannot connect to `{path}`: {e}")))
                }
            }
        }
    }

    /// `udp_bind(address)`: a UDP socket bound to the first address that `address` names.
    fn udp_bind(
        &mut self,
        address: &str,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Value, String> {
        if let Some(sb) = self.run.sandbox() {
            sb.check_listen_allowed("udp_bind", address)?;
        }
        let id = self.next_socket();
        let addrs = match self.addresses(address, None, unused)? {
            Found::Addresses(a) => a,
            Found::Failed(e) => return Ok(err(&e)),
            Found::TimedOut => unreachable!("a search without a time limit ends"),
        };
        let mut last = String::new();
        for a in &addrs {
            match net::udp_bind(a) {
                Ok(fd) => {
                    let s = self.adopt(Socket::new(id, net::Kind::Udp, fd));
                    return Ok(ok(Value::handle(s)));
                }
                Err(e) => last = e,
            }
        }
        Ok(err(&format!("cannot bind UDP `{address}`: {last}")))
    }

    /// `tls_connect` / `tls_connect_within` / `tls_connect_with_ca`: connects TCP to
    /// `address`, attaches a verified TLS client session for `server_name`, and completes
    /// the non-blocking TLS handshake within `deadline`.
    fn tls_connect(
        &mut self,
        name: &str,
        address: &str,
        server_name: &str,
        ca_file: Option<&str>,
        deadline: Option<u64>,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Value, String> {
        let resolved_ca = match (self.run.sandbox(), ca_file) {
            (Some(sb), Some(ca)) => Some(
                sb.confine_path(name, ca, false)?
                    .to_string_lossy()
                    .into_owned(),
            ),
            (_, Some(ca)) => Some(ca.to_string()),
            (_, None) => None,
        };
        if let Some(sb) = self.run.sandbox() {
            sb.check_outbound_target(name, address, Some(server_name))?;
        }
        let id = self.next_socket();
        let addrs = match self.addresses(address, deadline, unused)? {
            Found::Addresses(a) => a,
            Found::Failed(e) => return Ok(err(&e)),
            Found::TimedOut => return Ok(err(net::TIMED_OUT)),
        };
        let addrs = match self.run.sandbox() {
            Some(sb) => sb.filter_outbound_addrs(name, address, Some(server_name), addrs)?,
            None => addrs,
        };
        let mut last = String::new();
        for a in &addrs {
            let (fd, done) = match net::connect(a) {
                Ok(made) => made,
                Err(e) => {
                    last = e;
                    continue;
                }
            };
            let c = self.adopt(Socket::new(id.clone(), net::Kind::Conn, fd));
            let made = match done {
                true => Ok(()),
                false => self.socket_op(name, &c, Dir::Write, deadline, unused, net::connected)?,
            };
            match made {
                Ok(()) => {
                    return self.tls_client(
                        name,
                        c,
                        server_name,
                        resolved_ca.as_deref(),
                        deadline,
                        unused,
                    );
                }
                Err(e) => {
                    c.close();
                    if deadline.is_some_and(|at| poller::now() >= at) {
                        return Ok(err(net::TIMED_OUT));
                    }
                    last = e;
                }
            }
        }
        Ok(err(&format!("cannot connect to `{address}`: {last}")))
    }

    fn tls_client(
        &mut self,
        name: &str,
        conn: Socket,
        server_name: &str,
        ca_file: Option<&str>,
        deadline: Option<u64>,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Value, String> {
        let resolved_ca = match (self.run.sandbox(), ca_file) {
            (Some(sb), Some(ca)) => Some(
                sb.confine_path(name, ca, false)?
                    .to_string_lossy()
                    .into_owned(),
            ),
            (_, Some(ca)) => Some(ca.to_string()),
            (_, None) => None,
        };
        let ca_ref = resolved_ca.as_deref();
        let session = self.socket_op(name, &conn, Dir::Write, deadline, unused, |fd| {
            match crate::tls::TlsSession::client(fd, server_name, ca_ref) {
                Ok(session) => Io::Done(session),
                Err(e) => Io::Failed(e),
            }
        })?;
        let session = match session {
            Ok(session) => session,
            Err(e) => {
                conn.close();
                return Ok(err(&e));
            }
        };
        conn.attach_tls(session);
        match self.tls_drive(name, &conn, Dir::Write, deadline, unused, |s| {
            s.handshake_client()
        })? {
            Ok(()) => Ok(ok(Value::handle(conn))),
            Err(e) => {
                conn.close();
                if deadline.is_some_and(|at| poller::now() >= at) {
                    Ok(err(net::TIMED_OUT))
                } else {
                    Ok(err(&e))
                }
            }
        }
    }

    /// Drives a non-blocking TLS operation that may need either `Dir::Read` or `Dir::Write`
    /// readiness from the poller (`SSL_ERROR_WANT_READ` / `SSL_ERROR_WANT_WRITE`).
    fn tls_drive<T>(
        &mut self,
        name: &str,
        socket: &Socket,
        mut wait_dir: Dir,
        deadline: Option<u64>,
        unused: &mut dyn FnMut() -> u64,
        mut step: impl FnMut(&mut crate::tls::TlsSession) -> crate::tls::TlsIo<T>,
    ) -> Result<Result<T, String>, String> {
        loop {
            let outcome =
                self.socket_op(name, socket, wait_dir, deadline, unused, |_fd| match socket
                    .with_tls(&mut step)
                {
                    Some(crate::tls::TlsIo::Done(v)) => Io::Done(Ok(v)),
                    Some(crate::tls::TlsIo::WantRead) => {
                        if wait_dir == Dir::Read {
                            Io::Again
                        } else {
                            Io::Done(Err(Dir::Read))
                        }
                    }
                    Some(crate::tls::TlsIo::WantWrite) => {
                        if wait_dir == Dir::Write {
                            Io::Again
                        } else {
                            Io::Done(Err(Dir::Write))
                        }
                    }
                    Some(crate::tls::TlsIo::Failed(e)) => Io::Failed(e),
                    None => Io::Failed("missing TLS session".into()),
                })?;
            match outcome {
                Ok(Ok(v)) => return Ok(Ok(v)),
                Ok(Err(next_dir)) => wait_dir = next_dir,
                Err(e) => return Ok(Err(e)),
            }
        }
    }

    /// The addresses that `address` names: a literal at once, or a name from the system's
    /// resolver on a thread for blocking calls, never on this task's thread, for no
    /// longer than until `deadline`: the resolver's call cannot be ended, so its result
    /// is dropped when the time ends first.
    fn addresses(
        &mut self,
        address: &str,
        deadline: Option<u64>,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Found, String> {
        let name = match net::address(address) {
            Ok(net::Address::Literal(a)) => return Ok(Found::Addresses(vec![a])),
            Ok(net::Address::Name(n)) => n,
            Err(e) => return Ok(Found::Failed(e)),
        };
        if deadline.is_some_and(|at| poller::now() >= at) {
            return Ok(Found::TimedOut);
        }
        // The addresses come back as texts, which a `Perform` can give.
        let perform = Perform::new(Slow::Waits, move |_| {
            Ok(match net::resolve(&name) {
                Ok(addrs) => ok(Value::List(
                    addrs.iter().map(|a| Value::text(&a.to_string())).collect(),
                )),
                Err(e) => err(&e),
            })
        });
        let found = match self.leave {
            Some(leave) => match self.in_flight_until(leave, perform, deadline, unused) {
                Ok(Some(found)) => found?,
                Ok(None) => return Err(self.stopped_waiting(net::waits("net_listen"))),
                Err(perform) => blocking_here(perform, deadline)?,
            },
            None => blocking_here(perform, deadline)?,
        };
        Ok(match found {
            Value::Variant(0, Some(f)) => Found::Addresses(
                (f[0].as_list().iter())
                    .filter_map(|a| a.as_text().parse().ok())
                    .collect(),
            ),
            Value::Variant(_, Some(f)) => Found::Failed(f[0].as_text().to_string()),
            // The timer ended the flight (`Flight`).
            Value::Unit => Found::TimedOut,
            other => unreachable!("the resolver gives a `Result`, not {other:?}"),
        })
    }

    /// Puts `s`, a socket this task made, in the run's list of sockets, which a stop
    /// closes. A socket made while the run stops is closed at once.
    fn adopt(&mut self, s: Socket) -> Socket {
        self.run.adopt(&s);
        s
    }

    /// Operation `name` on direction `dir` of `socket`: takes its turn, then tries
    /// `attempt` until it is done, waiting for the descriptor between tries, for no
    /// longer than until `deadline` in all (a call with a time limit, plan 094).
    /// `Ok(Err)` with the message the program gets (the operation failed, the socket is
    /// closed, or `timed out`); `Err` when the run stopped while the task waited.
    fn socket_op<T>(
        &mut self,
        name: &str,
        socket: &Socket,
        dir: Dir,
        deadline: Option<u64>,
        unused: &mut dyn FnMut() -> u64,
        mut attempt: impl FnMut(crate::poller::RawSock) -> Io<T>,
    ) -> Result<Result<T, String>, String> {
        let closed = || Ok(Err(socket.kind().closed().to_string()));
        let timed_out = || Ok(Err(net::TIMED_OUT.to_string()));
        let write_closed = || Ok(Err(net::WRITE_CLOSED.to_string()));
        let (ticket, mut ticks) = match socket.acquire(dir) {
            net::Acquired::Owner { ticket, ticks } => (ticket, ticks),
            net::Acquired::Closed => return closed(),
            net::Acquired::WriteClosed => return write_closed(),
            net::Acquired::Busy { ticket } => {
                let turn = SocketWait::Turn(ticket);
                let waited = self.socket_wait(name, socket, dir, turn, ticket, deadline, unused);
                let (now, owned) = socket.resumed(dir, ticket);
                match (&waited, &now) {
                    (Ok(Waited::Go), net::Resumed::Go(ticks)) if owned => (ticket, *ticks),
                    _ => {
                        if owned {
                            socket.release(dir, ticket);
                        }
                        return match (waited?, now) {
                            (Waited::Failed(e), _) | (_, net::Resumed::Broken(e)) => Ok(Err(e)),
                            (_, net::Resumed::Closed) => closed(),
                            (_, net::Resumed::WriteClosed) => write_closed(),
                            // It holds no turn and the socket is open: the time of its
                            // wait ended.
                            (_, net::Resumed::Go(_)) => timed_out(),
                        };
                    }
                }
            }
        };
        let done = loop {
            match attempt(socket.fd()) {
                Io::Done(v) => break Ok(Ok(v)),
                Io::Failed(e) => break Ok(Err(e)),
                Io::Again => {}
            }
            let ready = SocketWait::Ready(ticks);
            match self.socket_wait(name, socket, dir, ready, ticket, deadline, unused) {
                Err(stopped) => break Err(stopped),
                Ok(Waited::TimedOut) => break timed_out(),
                Ok(Waited::Failed(e)) => break Ok(Err(e)),
                Ok(Waited::Go) => {}
            }
            match socket.resumed(dir, ticket).0 {
                net::Resumed::Go(t) => ticks = t,
                net::Resumed::Closed => break closed(),
                net::Resumed::WriteClosed => break write_closed(),
                net::Resumed::Broken(e) => break Ok(Err(e)),
            }
        };
        // A close by another task while the call was in the system wins: the call may
        // have seen its `shutdown` as the end of the stream.
        // A write that failed as `net_close_write` shut the writing side failed for that.
        match (socket.release(dir, ticket), done) {
            (net::Released::Closed, Ok(Ok(_))) => closed(),
            (net::Released::WriteClosed, Ok(Err(_))) => write_closed(),
            (_, done) => done,
        }
    }

    /// Waits for `waiting` in direction `dir` of `socket`. A task on a stack run leaves
    /// its thread once another task can run (as a slow effect that waits for the world
    /// does): it is counted in `Run::running` as a socket waiter (`SOCKET`), suspended,
    /// and parked in the socket (`Run::park`), and the poller, the task that gives up the
    /// turn, or a close makes it ready. Else the task waits on its thread: in `poll` for
    /// the descriptor, or for its turn. `Err` when the run stopped meanwhile.
    ///
    /// With `deadline` (a call with a time limit, plan 094) the wait ends when the clock
    /// of the timers is there: a timer of the poller, whose target is the socket with
    /// `dir` and `ticket`, the operation's, wakes the parked task as timed out (the table
    /// on `net::Socket`). A deadline that has passed ends the wait before it starts. The
    /// task counts in `Run::timed` while it waits, so the run goes on after its entry
    /// returned (`Run::only_sockets`).
    #[allow(clippy::too_many_arguments)]
    fn socket_wait(
        &mut self,
        name: &str,
        socket: &Socket,
        dir: Dir,
        waiting: SocketWait,
        ticket: u64,
        deadline: Option<u64>,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Waited, String> {
        if deadline.is_some_and(|at| poller::now() >= at) {
            return Ok(Waited::TimedOut);
        }
        let leaves = self.run.overlaps() || self.other_work();
        let scheduler = match self.leave {
            Some(leave) if leaves => self.scheduler_for(leave).ok().map(|s| (leave, s)),
            _ => None,
        };
        let Some((leave, scheduler)) = scheduler else {
            // Nothing else could run, and the entry returned: the run does not wait for
            // this task, as for a task that waits on the poller (`Run::strand`). A wait
            // with a time limit ends, and the run waits for it.
            if !leaves && deadline.is_none() && self.run.returned.load(Ordering::SeqCst) {
                self.run.strand();
                return Err(self.stopped_waiting(net::waits(name)));
            }
            // Nothing else could run (or the task has no stack run): the output written
            // so far goes out before this thread sleeps in the system.
            let _ = self.run.host(|h| h.flush());
            crate::loan::settle();
            match waiting {
                SocketWait::Ready(_) => net::wait_fd(socket.wait_fd(dir), dir, deadline),
                SocketWait::Turn(ticket) => {
                    socket.wait_turn(dir, ticket, deadline);
                }
            }
            return match self.run.stopping() {
                true => Err(self.stopped_waiting(net::waits(name))),
                false => Ok(Waited::Go),
            };
        };
        if self.is_cancelled() {
            if let Some(s) = scheduler {
                self.run.give_spare(s);
            }
            return Err(TASK_CANCELLED.into());
        }
        // As `wait_running`: a task that waits holds no steps.
        self.give_back(unused());
        self.publish();
        self.run.release();
        let timer = match deadline {
            None => None,
            Some(at) => {
                // Counted before the timer is set and until after the task was resumed
                // (`Run::timed`).
                self.run.timed_enter();
                match poller::set(at, self.run.owner(), socket.expires(), dir as usize, ticket) {
                    Ok(id) => Some(id),
                    Err(e) => {
                        self.run.timed_leave();
                        self.run.holders.hold();
                        // The stack of the scheduler that this wait would have started.
                        if let Some(s) = scheduler {
                            self.run.give_spare(s);
                        }
                        return Ok(Waited::Failed(e));
                    }
                }
            }
        };
        // Counted while this thread still counts as running (see `SOCKET`).
        self.run.running.fetch_add(SOCKET, Ordering::AcqRel);
        let wait = Wait::Socket {
            socket: socket.clone(),
            dir,
            waiting,
        };
        if timer.is_some() {
            leave.set_timer(timer);
        }
        // SAFETY: this task runs on `leave`, and this frame is on its stack; see the
        // comment in `Leave::suspend` for what is live across the switch.
        unsafe { self.suspend_with(leave, wait, scheduler) };
        self.run.holders.hold();
        let timed_out = match timer {
            None => false,
            Some(id) => {
                leave.set_timer(None);
                self.run.timed_leave();
                // Another event woke the task: its timer goes out of the table.
                poller::cancel(id);
                leave.take_timed_out()
            }
        };
        match (self.run.stopping(), self.is_cancelled(), timed_out) {
            (true, _, _) => Err(self.stopped_waiting(net::waits(name))),
            (false, true, _) => Err(TASK_CANCELLED.into()),
            (false, false, true) => Ok(Waited::TimedOut),
            (false, false, false) => Ok(Waited::Go),
        }
    }
}

/// How a wait in a socket ended (`Here::socket_wait`).
enum Waited {
    /// The task may try its operation again, or look whether it holds its turn.
    Go,
    /// The time of a call with a time limit ended.
    TimedOut,
    /// The timer could not be set: the message of the poller, which cannot start.
    Failed(String),
}

/// What the search for the addresses of a name gave (`Here::addresses`).
enum Found {
    Addresses(Vec<std::net::SocketAddr>),
    /// The message the program gets.
    Failed(String),
    /// The time of a `net_connect_within` ended first.
    TimedOut,
}

/// Runs `perform` on a thread for blocking calls and waits for it on this thread, which
/// has no stack run to suspend, for no longer than until `deadline`: `Unit` when the
/// time ended first, as a flight with a time limit ends (`Flight`).
fn blocking_here(perform: Perform, deadline: Option<u64>) -> Result<Value, String> {
    crate::loan::settle();
    let (sent, got) = std::sync::mpsc::channel();
    blocking::submit(Box::new(move || {
        let _ = sent.send(catch_unwind(AssertUnwindSafe(|| {
            perform.run(&Cancel::default())
        })));
    }));
    let ended = match deadline {
        None => got.recv().ok(),
        Some(at) => {
            let left = std::time::Duration::from_nanos(at.saturating_sub(poller::now()));
            match got.recv_timeout(left) {
                Ok(ended) => Some(ended),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return Ok(Value::Unit),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => None,
            }
        }
    };
    match ended {
        Some(Ok(result)) => result,
        Some(Err(payload)) => resume_unwind(payload),
        None => Err("the thread for blocking calls ended before the call".into()),
    }
}

/// The socket `v` holds.
fn as_socket(v: &Value) -> crate::handle::Ref<'_, Socket> {
    v.opaque::<Socket>().unwrap_or_else(|| {
        panic!("expected a socket, found {v:?}; the checker should prevent this")
    })
}

/// What `receive_within` returns for what a `receive` gave: `Ok(Some(v))`, or `Ok(None)`
/// from a closed channel.
fn received(v: Option<Value>) -> Value {
    ok(match v {
        Some(v) => Value::variant(0, [v]),
        None => Value::Variant(1, None),
    })
}

/// `Ok(v)` of a `Result` value.
fn ok(v: Value) -> Value {
    Value::variant(0, [v])
}

/// `Err(message)` of a `Result` value.
fn err(message: &str) -> Value {
    Value::variant(1, [Value::text(message)])
}

/// What a task that waits in a `select` with `arms` waits for.
fn select_waits(arms: &[SelectArm<'_>]) -> Waits {
    Waits::Select(SelectArms::of(arms.iter().map(SelectArm::waits)))
}

/// Effect name and arguments of a socket `select` arm, for trace recording and replay.
fn select_net_call(arm: &SelectArm<'_>) -> (&'static str, Vec<Value>) {
    match arm {
        SelectArm::NetAccept { sock, .. } => ("net_accept", vec![Value::handle((**sock).clone())]),
        SelectArm::NetRead { sock, max, .. } => (
            "net_read",
            vec![Value::handle((**sock).clone()), Value::Int(*max)],
        ),
        SelectArm::UdpRecv { sock, max, .. } => (
            "udp_recv",
            vec![Value::handle((**sock).clone()), Value::Int(*max)],
        ),
        _ => unreachable!("`select_net_call` expects a socket arm"),
    }
}

/// Whether arm `arm` of `arms` has the operation and the channel or socket of an arm
/// before it: it is never taken then (`Here::poll`).
fn repeats(arms: &[SelectArm<'_>], arm: usize) -> bool {
    let of = |a: &SelectArm<'_>| match a {
        SelectArm::Receive(c) => Some((0u8, c.as_ptr())),
        SelectArm::Send(c, _) => Some((1u8, c.as_ptr())),
        SelectArm::NetAccept { sock, .. } => Some((2u8, sock.as_ptr())),
        SelectArm::NetRead { sock, .. } => Some((3u8, sock.as_ptr())),
        SelectArm::UdpRecv { sock, .. } => Some((4u8, sock.as_ptr())),
        SelectArm::Wait(_) => None,
    };
    let Some(this) = of(&arms[arm]) else {
        return false;
    };
    arms[..arm].iter().any(|a| of(a) == Some(this))
}

/// `select` (plan 095, `Effects::select`; the comment of `Selecting` has the wait).
impl Here<'_, '_> {
    /// In a run that records or replays: how this `select` goes on (`Host::select_turn`).
    /// A host that observes is told which arm a replay takes, and where it is.
    fn select_turn(
        &mut self,
        arms: &[SelectArm<'_>],
        last: Last,
        at: (SymbolId, &[Span]),
    ) -> Result<SelectTurn, String> {
        if self.run.stopping() {
            return Err(self.refuse(STOPPED_BEFORE_AN_OPERATION));
        }
        let id = self.kept_id();
        let shapes: Vec<ArmOf<'_>> = arms
            .iter()
            .map(|a| match a {
                SelectArm::Receive(c) => ArmOf::Channel(c.id(), Kind::Receive),
                SelectArm::Send(c, _) => ArmOf::Channel(c.id(), Kind::Send),
                SelectArm::Wait(_) => ArmOf::Wait,
                SelectArm::NetAccept { sock, .. } => ArmOf::Net(sock.id(), "net_accept"),
                SelectArm::NetRead { sock, .. } => ArmOf::Net(sock.id(), "net_read"),
                SelectArm::UdpRecv { sock, .. } => ArmOf::Net(sock.id(), "udp_recv"),
            })
            .collect();
        let (turn, ended) = self
            .run
            .host(|h| (h.select_turn(&id, &shapes, last), h.ended()));
        if ended {
            self.run.stop_by(self.token);
        }
        let turn = turn?;
        if self.run.observes {
            let arm = match turn {
                SelectTurn::Channel { arm, .. } | SelectTurn::Wait(arm) | SelectTurn::Net(arm) => {
                    Some(arm)
                }
                SelectTurn::Last => Some(arms.len()),
                SelectTurn::Any | SelectTurn::Waits | SelectTurn::Never => None,
            };
            if let Some(arm) = arm {
                let at = (at.0, at.1[arm]);
                self.observe(Seen::Selected { arm, at });
                if let Some(SelectArm::Send(_, Some(v))) = arms.get(arm) {
                    self.observe(Seen::Sends(v));
                }
            }
        }
        Ok(turn)
    }

    /// In a recording: writes that the `select` took an arm that is no channel operation.
    fn select_took(&mut self, took: Took) {
        let id = self.kept_id();
        let ended = self.run.host(|h| {
            h.select_took(&id, took);
            h.ended()
        });
        if ended {
            self.run.stop_by(self.token);
        }
    }

    /// In a replay: the channel operation of arm `arm` and of no other, at `turn`, as a
    /// `send` or a `receive` alone goes on.
    fn select_channel(
        &mut self,
        arms: &mut [SelectArm<'_>],
        arm: usize,
        turn: Turn,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Chosen, String> {
        let (c, op) = match &mut arms[arm] {
            SelectArm::Receive(c) => (&**c, Op::Receive),
            SelectArm::Send(c, v) => {
                let v = v.take().expect("a `send` arm has its value");
                (&**c, Op::Send(v))
            }
            SelectArm::Wait(_)
            | SelectArm::NetAccept { .. }
            | SelectArm::NetRead { .. }
            | SelectArm::UdpRecv { .. } => unreachable!("the host names an arm of a channel"),
        };
        let r = match self.attempt(c, op, turn) {
            Tried::Done(v) => Ok(v),
            Tried::Failed(message) => Err(message),
            Tried::Waits(pending) => {
                self.give_back(unused());
                self.channel_wait(c, pending)
            }
        };
        match r {
            Ok(received) => Ok(Chosen {
                arm,
                received,
                closed: false,
            }),
            Err(message) if message == channel::SEND_CLOSED => Ok(Chosen {
                arm,
                received: None,
                closed: true,
            }),
            Err(message) => Err(message),
        }
    }

    /// The first arm that can go on, in order: each arm is tried once, and the task waits
    /// for the first event of any of them, or for the time of `after`, when none can.
    fn select_first(
        &mut self,
        arms: &mut [SelectArm<'_>],
        last: Last,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Chosen, String> {
        // A time too far for the clock never comes: the select waits as one without it,
        // and is listed when every task waits.
        let deadline = match last {
            Last::After(ms) => Some(poller::deadline(ms)).filter(|&at| at != poller::NEVER),
            Last::None | Last::Otherwise => None,
        };
        // The run keeps the time of `after` itself when it performs `sleep_ms` itself
        // (`Sockets::Live`). A host that answers every effect at once, as the hosts of
        // tests do, gets the time as a `sleep_ms`, as it gets every other wait for a
        // time: the arm is taken when the host answered and no other arm can go on.
        let live = matches!(self.run.sockets, Sockets::Live { .. });
        let mut slept = false;
        let mut waited = false;
        // Whether the task was suspended in this select: other tasks ran meanwhile.
        let mut parked = false;
        // The channel arms whose node an operation took out while the task waited: the
        // wakeups this select got and has not used or passed on (`pass_on`).
        let mut owed: Vec<usize> = Vec::new();
        let r = loop {
            match self.poll(arms, unused) {
                Ok(Some(chosen)) => break Ok(chosen),
                Ok(None) => {}
                Err(message) => break Err(message),
            }
            let at_last = match last {
                Last::Otherwise => true,
                Last::After(_) => deadline.is_some_and(|at| slept || poller::now() >= at),
                Last::None => false,
            };
            if at_last {
                // On one thread no other task ran since this one last waited. Before it
                // takes the last arm without having waited, the others get a turn, once,
                // and the arms are tried again: a loop of such selects lets the tasks
                // it polls run, as a loop of `wait` or `receive` does.
                if !parked && self.gives_a_turn() {
                    let Some(leave) = self.leave else {
                        let msg = if switch::available() {
                            NO_STACK
                        } else {
                            NO_SELECT_SWITCH
                        };
                        break Err(msg.into());
                    };
                    if !waited {
                        self.give_back(unused());
                        self.publish();
                        self.run.release();
                        waited = true;
                    }
                    parked = true;
                    // SAFETY: as in `select_park`: this task runs on `leave`, and this
                    // frame is on its stack.
                    if unsafe { self.suspend(leave, Wait::Turn) }.is_err() {
                        break Err(NO_STACK.into());
                    }
                    if self.run.stopping() {
                        break Err(self.stopped_waiting(select_waits(arms)));
                    }
                    continue;
                }
                break Ok(Chosen {
                    arm: arms.len(),
                    received: None,
                    closed: false,
                });
            }
            if self.run.stopping() {
                break Err(self.stopped_waiting(select_waits(arms)));
            }
            if let (Last::After(ms), Some(_), false) = (last, deadline, live) {
                let id = self.kept_id();
                let (answer, ended) = self.run.host(|h| {
                    let answer = h.effect(&id, SLEEP_MS, &[Value::Int(ms)]);
                    (answer, h.ended())
                });
                if ended {
                    self.run.stop_by(self.token);
                }
                if let Err(message) = answer {
                    break Err(message);
                }
                slept = true;
                continue;
            }
            let Some(leave) = self.leave else {
                let msg = if switch::available() {
                    NO_STACK
                } else {
                    NO_SELECT_SWITCH
                };
                break Err(msg.into());
            };
            if !waited {
                // As `wait_running`: a task that waits holds no steps.
                self.give_back(unused());
                self.publish();
                self.run.release();
                waited = true;
            }
            parked = true;
            // It waits again: the wakeups of the wait before go to other waiters.
            self.pass_on(arms, &mut owed, None);
            match self.select_park(leave, arms, deadline) {
                Ok(woken_by) => owed = woken_by,
                Err(message) => break Err(message),
            }
            // A stop of the run may be what woke the task, or came while it was woken:
            // it takes no arm then, performs no operation, and writes no line, though
            // an arm could go on by now.
            if self.run.stopping() {
                break Err(self.stopped_waiting(select_waits(arms)));
            }
            if self.is_cancelled() {
                break Err(TASK_CANCELLED.into());
            }
        };
        // The arm it performed used its wakeup; any other goes to the next waiter.
        let taken = r.as_ref().ok().map(|chosen: &Chosen| chosen.arm);
        self.pass_on(arms, &mut owed, taken);
        if waited {
            self.run.holders.hold();
        }
        if let Ok(chosen) = &r {
            // In a recording on live sockets, write the winning socket arm's normal
            // network effect line (`net_accept` / `net_read` / `udp_recv`) so replay
            // reproduces the exact chosen arm and returned `Result`.
            if matches!(self.run.sockets, Sockets::Live { record: true })
                && let Some(arm) = arms.get(chosen.arm)
                && arm.is_socket()
            {
                let (name, op_args) = select_net_call(arm);
                let res = Ok(chosen
                    .received
                    .clone()
                    .expect("a socket select arm returns a Result"));
                let id = self.kept_id();
                let ended = self.run.host(|h| {
                    h.end(&id, name, &op_args, &res);
                    h.ended()
                });
                if ended {
                    self.run.stop_by(self.token);
                }
            }
            if self.run.orders {
                let took = match (arms.get(chosen.arm), last) {
                    (Some(SelectArm::Wait(_)), _) => Some(Took::Wait(chosen.arm)),
                    (Some(_), _) => None,
                    (None, Last::Otherwise) => Some(Took::Otherwise),
                    (None, _) => Some(Took::After),
                };
                if let Some(took) = took {
                    self.select_took(took);
                }
            }
        }
        r
    }

    /// Whether this task, about to take the last arm of a `select` without having
    /// waited, gives the other tasks a turn first (`Wait::Turn`): on a run with one
    /// thread, when a job is queued, a stack run is ready, or a task that gave a turn
    /// itself is aside (it goes on only when this thread looks for work). On more
    /// threads another thread runs them.
    fn gives_a_turn(&self) -> bool {
        if self.run.tasks != 1 || self.leave.is_none() {
            return false;
        }
        // The newest job this task spawned is not on a queue yet (`next`).
        let queued = match self.run.alone() {
            true => !self.queue.is_empty(),
            false => {
                self.run.jobs_len.load(Ordering::Relaxed) > 0
                    || self.run.any_ready()
                    || self.run.aside.load(Ordering::Relaxed) > 0
            }
        };
        self.next.is_some() || queued
    }

    /// Tries each arm once, in order, and stops at the first that goes on: a `receive`
    /// that gets a value or finds the channel closed, a `send` that finds room or the
    /// channel closed, a `wait` whose task finished, or a socket arm (`net_accept`,
    /// `net_read`, `udp_recv`) whose non-blocking syscall completes or sees closed/error.
    /// A `send` that does not go on keeps its value.
    fn poll(
        &mut self,
        arms: &mut [SelectArm<'_>],
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Option<Chosen>, String> {
        let live_sockets = matches!(self.run.sockets, Sockets::Live { .. });
        for arm in 0..arms.len() {
            #[cfg(test)]
            tests::before_arm(arm);
            if repeats(arms, arm) {
                continue;
            }
            let chosen = |received, closed| Chosen {
                arm,
                received,
                closed,
            };
            match &mut arms[arm] {
                SelectArm::Receive(c) => match self.attempt(c, Op::Receive, Turn::Any) {
                    Tried::Done(v) => return Ok(Some(chosen(v, false))),
                    Tried::Failed(message) => return Err(message),
                    Tried::Waits(_) => {}
                },
                SelectArm::Send(c, v) => {
                    let value = v.take().expect("a `send` arm has its value");
                    match self.attempt(c, Op::Send(value), Turn::Any) {
                        Tried::Done(_) => return Ok(Some(chosen(None, false))),
                        Tried::Failed(message) if message == channel::SEND_CLOSED => {
                            return Ok(Some(chosen(None, true)));
                        }
                        Tried::Failed(message) => return Err(message),
                        Tried::Waits(Pending { op, .. }) => {
                            let Op::Send(back) = op else {
                                unreachable!("a send that waits gives its value back");
                            };
                            *v = Some(back);
                        }
                    }
                }
                SelectArm::Wait(t) => {
                    if t.is_finished() {
                        return Ok(Some(chosen(None, false)));
                    }
                }
                SelectArm::NetAccept { sock, waited } => {
                    if !live_sockets {
                        let args = [Value::handle((**sock).clone())];
                        let val = self.effect("net_accept", &args, unused)?;
                        return Ok(Some(chosen(Some(val), false)));
                    }
                    match sock.try_acquire(Dir::Read) {
                        net::TryAcquired::Closed => {
                            let msg = sock.kind().closed().to_string();
                            return Ok(Some(chosen(Some(err(&msg)), false)));
                        }
                        net::TryAcquired::Broken(e) => {
                            return Ok(Some(chosen(Some(err(&e)), false)));
                        }
                        net::TryAcquired::Busy => *waited = None,
                        net::TryAcquired::Owner { ticket, ticks } => {
                            let attempt = net::accept(sock.fd());
                            let released = sock.release(Dir::Read, ticket);
                            match (released, attempt) {
                                (net::Released::Closed, Io::Done(fd)) => {
                                    drop(fd);
                                    let msg = sock.kind().closed().to_string();
                                    return Ok(Some(chosen(Some(err(&msg)), false)));
                                }
                                (net::Released::Closed, Io::Again) => {
                                    let msg = sock.kind().closed().to_string();
                                    return Ok(Some(chosen(Some(err(&msg)), false)));
                                }
                                (_, Io::Done(fd)) => {
                                    let id = self.next_socket();
                                    let c = self.adopt(Socket::new(id, net::Kind::Conn, fd));
                                    return Ok(Some(chosen(Some(ok(Value::handle(c))), false)));
                                }
                                (_, Io::Failed(e)) => {
                                    return Ok(Some(chosen(Some(err(&e)), false)));
                                }
                                (_, Io::Again) => *waited = Some(ticks),
                            }
                        }
                    }
                }
                SelectArm::NetRead { sock, max, waited } => {
                    let max = *max;
                    if !live_sockets {
                        let args = [Value::handle((**sock).clone()), Value::Int(max)];
                        let val = self.effect("net_read", &args, unused)?;
                        return Ok(Some(chosen(Some(val), false)));
                    }
                    match sock.try_acquire(Dir::Read) {
                        net::TryAcquired::Closed => {
                            let msg = sock.kind().closed().to_string();
                            return Ok(Some(chosen(Some(err(&msg)), false)));
                        }
                        net::TryAcquired::Broken(e) => {
                            return Ok(Some(chosen(Some(err(&e)), false)));
                        }
                        net::TryAcquired::Busy => *waited = None,
                        net::TryAcquired::Owner { ticket, ticks } => {
                            if sock.is_tls() {
                                let step = sock.with_tls(|s| s.read(max as usize));
                                let write_ticks = match step {
                                    Some(crate::tls::TlsIo::WantWrite) => {
                                        Some(sock.ticks(Dir::Write))
                                    }
                                    _ => None,
                                };
                                let released = sock.release(Dir::Read, ticket);
                                match (released, step) {
                                    (net::Released::Closed, _) | (_, None) => {
                                        let msg = sock.kind().closed().to_string();
                                        return Ok(Some(chosen(Some(err(&msg)), false)));
                                    }
                                    (_, Some(crate::tls::TlsIo::Done(b))) => {
                                        return Ok(Some(chosen(Some(ok(Value::Bytes(b))), false)));
                                    }
                                    (_, Some(crate::tls::TlsIo::Failed(e))) => {
                                        return Ok(Some(chosen(Some(err(&e)), false)));
                                    }
                                    (_, Some(crate::tls::TlsIo::WantRead)) => {
                                        *waited = Some((Dir::Read, ticks));
                                    }
                                    (_, Some(crate::tls::TlsIo::WantWrite)) => {
                                        *waited = Some((Dir::Write, write_ticks.unwrap_or(0)));
                                    }
                                }
                            } else {
                                let attempt = net::read(sock.fd(), max as usize);
                                let released = sock.release(Dir::Read, ticket);
                                match (released, attempt) {
                                    (net::Released::Closed, Io::Done(_) | Io::Again) => {
                                        let msg = sock.kind().closed().to_string();
                                        return Ok(Some(chosen(Some(err(&msg)), false)));
                                    }
                                    (_, Io::Done(b)) => {
                                        return Ok(Some(chosen(Some(ok(Value::Bytes(b))), false)));
                                    }
                                    (_, Io::Failed(e)) => {
                                        return Ok(Some(chosen(Some(err(&e)), false)));
                                    }
                                    (_, Io::Again) => *waited = Some((Dir::Read, ticks)),
                                }
                            }
                        }
                    }
                }
                SelectArm::UdpRecv { sock, max, waited } => {
                    let max = *max;
                    if !live_sockets {
                        let args = [Value::handle((**sock).clone()), Value::Int(max)];
                        let val = self.effect("udp_recv", &args, unused)?;
                        return Ok(Some(chosen(Some(val), false)));
                    }
                    match sock.try_acquire(Dir::Read) {
                        net::TryAcquired::Closed => {
                            let msg = sock.kind().closed().to_string();
                            return Ok(Some(chosen(Some(err(&msg)), false)));
                        }
                        net::TryAcquired::Broken(e) => {
                            return Ok(Some(chosen(Some(err(&e)), false)));
                        }
                        net::TryAcquired::Busy => *waited = None,
                        net::TryAcquired::Owner { ticket, ticks } => {
                            let attempt = net::udp_recv(sock.fd(), max as usize);
                            let released = sock.release(Dir::Read, ticket);
                            match (released, attempt) {
                                (net::Released::Closed, Io::Done(_) | Io::Again) => {
                                    let msg = sock.kind().closed().to_string();
                                    return Ok(Some(chosen(Some(err(&msg)), false)));
                                }
                                (_, Io::Done((data, from))) => {
                                    let pkt = Value::Record(
                                        vec![Value::Bytes(data), Value::text(&from)].into(),
                                    );
                                    return Ok(Some(chosen(Some(ok(pkt)), false)));
                                }
                                (_, Io::Failed(e)) => {
                                    return Ok(Some(chosen(Some(err(&e)), false)));
                                }
                                (_, Io::Again) => *waited = Some(ticks),
                            }
                        }
                    }
                }
            }
        }
        Ok(None)
    }

    /// Passes on each wakeup of `owed` but the one of arm `taken`, which the select used:
    /// the next waiter of that arm's channel is woken when the operation can go on
    /// (`Channel::pass_on`).
    fn pass_on(&mut self, arms: &[SelectArm<'_>], owed: &mut Vec<usize>, taken: Option<usize>) {
        for arm in owed.drain(..) {
            if Some(arm) == taken {
                continue;
            }
            let woken = match &arms[arm] {
                SelectArm::Receive(c) => c.pass_on(Kind::Receive),
                SelectArm::Send(c, _) => c.pass_on(Kind::Send),
                SelectArm::Wait(_)
                | SelectArm::NetAccept { .. }
                | SelectArm::NetRead { .. }
                | SelectArm::UdpRecv { .. } => continue,
            };
            self.wake(woken);
        }
    }

    /// A `select` is about to wait for `task`, which has not finished: when its job has
    /// not started, the job goes on the queue in a carrier (`Run::carry`), so that the
    /// task has a list of waiters and the job runs as a task of its own, not nested in
    /// the task that selects, which other arms may wake first.
    fn carry(&mut self, task: &Task) {
        if let Some(job) = self.take_job(task) {
            let carrier = self.run.carry(task, job);
            self.enqueue(carrier);
        }
    }

    /// Suspends the task, which runs on `leave`, until the first event of one of `arms`
    /// or, with `deadline`, until the clock of the timers is there, and takes its nodes
    /// out of every list again (`Selecting`). The caller then tries the arms again: an
    /// event only says that one of them may go on. Returns the channel arms whose node
    /// an operation took out (`unregister`). `Err` when the run gave no stack or no
    /// timer, or is stopping.
    ///
    /// With a time, the task counts in `Run::running` as `SOCKET` and in `Run::timed`, as
    /// a `receive_within` does (`Here::receive_within`): the thread that claims the
    /// select for the time moves that count to the queue's (`Selecting::expired`), and
    /// any other claim counts the queue's place itself, so the task gives its `SOCKET`
    /// back when it was not timed out.
    fn select_park(
        &mut self,
        leave: Leave,
        arms: &mut [SelectArm<'_>],
        deadline: Option<u64>,
    ) -> Result<Vec<usize>, String> {
        for arm in arms.iter() {
            if let SelectArm::Wait(t) = arm
                && !t.is_finished()
            {
                self.carry(t);
            }
        }
        let has_socket = arms.iter().any(SelectArm::is_socket);
        let has_external = deadline.is_some() || has_socket;
        let sel = Selecting::new(leave, self.run, arms.len());
        let timer = match deadline {
            None => None,
            Some(at) => {
                self.run.timed_enter();
                let target: Arc<dyn Expires> = sel.clone();
                match poller::set(at, self.run.owner(), target, 0, 0) {
                    Ok(timer) => Some(timer),
                    Err(e) => {
                        self.run.timed_leave();
                        return Err(e);
                    }
                }
            }
        };
        if has_external {
            // After any timer is set: a stop that came before tells no timer set after
            // it (`Run::stop_by`).
            if self.run.stopping() {
                if let Some(timer) = timer {
                    poller::cancel(timer);
                    self.run.timed_leave();
                }
                return Err(self.stopped_waiting(select_waits(arms)));
            }
            // Counted while this thread still counts as running (see `SOCKET`).
            self.run.running.fetch_add(SOCKET, Ordering::AcqRel);
        }
        // The arms as the stack run keeps them while it is suspended: the same slice,
        // without the lifetime of the frame it is in, which no type could name there.
        let kept = std::ptr::slice_from_raw_parts(arms.as_ptr().cast(), arms.len());
        let wait = Wait::Select {
            sel: Arc::clone(&sel),
            arms: kept,
        };
        // SAFETY: this task runs on `leave`, and this frame is on its stack; see the
        // comment in `Leave::suspend` for what is live across the switch. The arms, which
        // the thread that parks the stack run reads (`Run::park`), are in the frame of
        // the caller, below this one.
        let suspended = unsafe { self.suspend(leave, wait) };
        if has_external {
            if suspended.is_ok() {
                // The thread that claimed the select for the time or a socket holds the
                // gate until it is done with the run.
                drop(lock(&sel.gate));
            }
            if suspended.is_err() || !sel.timed_out.load(Ordering::Acquire) {
                self.run.running.fetch_sub(SOCKET, Ordering::AcqRel);
            }
        }
        if let Some(timer) = timer {
            self.run.timed_leave();
            poller::cancel(timer);
        }
        if suspended.is_err() {
            return Err(NO_STACK.into());
        }
        Ok(self.unregister(&sel, arms))
    }

    /// Takes the node of each arm of `sel`, which waited and was resumed, out of the list
    /// it is in, so that no list names the select when the task goes on. Returns the
    /// channel arms whose node was linked and is in its list no more: an operation took
    /// each out as the waiter it woke, so the select owes that channel's next waiter a
    /// wakeup unless it performs the arm (`pass_on`).
    fn unregister(&mut self, sel: &Arc<Selecting>, arms: &[SelectArm<'_>]) -> Vec<usize> {
        let mut woken_by = Vec::new();
        let linked = sel.linked.load(Ordering::Acquire);
        let sel_id = Arc::as_ptr(sel) as usize;
        for (i, (arm, at)) in arms.iter().zip(sel.arms.iter()).enumerate() {
            let (c, kind) = match arm {
                SelectArm::Receive(c) => (c, Kind::Receive),
                SelectArm::Send(c, _) => (c, Kind::Send),
                SelectArm::Wait(t) => {
                    self.unwatch(t, sel, i);
                    continue;
                }
                SelectArm::NetAccept { sock, .. } => {
                    if i < linked {
                        sock.remove_select(Dir::Read, sel_id);
                    }
                    continue;
                }
                SelectArm::NetRead { sock, waited, .. } => {
                    if i < linked {
                        let dir = waited.map_or(Dir::Read, |(d, _)| d);
                        sock.remove_select(dir, sel_id);
                    }
                    continue;
                }
                SelectArm::UdpRecv { sock, .. } => {
                    if i < linked {
                        sock.remove_select(Dir::Read, sel_id);
                    }
                    continue;
                }
            };
            if c.remove_arm(at.node(), kind) {
                // SAFETY: the list held a reference to the select (`Selecting::link`),
                // and this thread took the node out of it.
                drop(unsafe { given_up_by_a_list(Arc::as_ptr(sel)) });
            } else if i < linked {
                woken_by.push(i);
            }
        }
        woken_by
    }

    /// Takes `at`, the node of an arm of `sel` that waited for `task`, out of the task's
    /// list, which has no lock and is taken whole: this takes the list, keeps its own
    /// node out, and pushes the others again. When the node is not in the list, another
    /// thread holds it: one that finished the task or stops the run, which marks it
    /// `GONE` when it is done with it, or another task that does what this does, which
    /// pushes it again. This waits for either: a few instructions of that thread.
    fn unwatch(&mut self, task: &Task, sel: &Arc<Selecting>, arm: usize) {
        let at = sel.watch[arm].swap(std::ptr::null_mut(), Ordering::AcqRel);
        if at.is_null() {
            return;
        }
        let mine: *mut WaitNode = at.cast();
        let mut rounds = 0u32;
        loop {
            let mut node = task.take_waiters();
            let mut found = false;
            while !node.is_null() {
                // SAFETY: this thread took the list, and holds its nodes; the next is
                // read before the node is pushed again or woken.
                let next = unsafe { WaitNode::next(node) };
                if node == mine {
                    found = true;
                // SAFETY: a node that waits for `task` and that this thread took out of
                // its list: it is in no list, and stays alive until the list it goes
                // back to is taken.
                } else if !unsafe { task.push_waiter(node) } {
                    // The task finished meanwhile: this thread wakes the waiter, as the
                    // thread that finished the task wakes the ones it took.
                    // SAFETY: this thread took the list `node` was in, and the push
                    // failed: the node is in no list.
                    unsafe { self.run.wake_waiter(self.thread(), node) };
                }
                node = next;
            }
            if found {
                // SAFETY: as in `unregister`.
                drop(unsafe { given_up_by_a_list(Arc::as_ptr(sel)) });
                break;
            }
            // SAFETY: the node is the run's, which lives.
            if unsafe { (*at).linked.load(Ordering::Acquire) } == GONE {
                break;
            }
            rounds += 1;
            match rounds < 64 {
                true => std::hint::spin_loop(),
                false => std::thread::yield_now(),
            }
        }
        // In no list, and no thread that took a list has it, so none reads or writes
        // what is in it: back to the run, where the allocation lives until the run ends.
        self.run.watch_nodes.give(at);
    }
}

impl Effects for Here<'_, '_> {
    fn effect(
        &mut self,
        name: &str,
        args: &[Value],
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Value, String> {
        if self.run.stopping() {
            return Err(self.refuse(STOPPED_BEFORE_AN_EFFECT));
        }
        if self.is_cancelled() {
            return Err(TASK_CANCELLED.into());
        }
        self.publish_ready();
        // The calls the run performs itself, found by the first byte of the name, so that
        // any other effect (`print`, `file_read`) pays one compare of a byte for them.
        match name.as_bytes().first() {
            Some(b'n' | b'u' | b't') if net::is_net(name) => {
                if let Sockets::Live { record } = self.run.sockets {
                    return self.net(name, args, record, unused);
                }
            }
            Some(b's') if name == SLEEP_MS => {
                if let Sockets::Live { record } = self.run.sockets {
                    return self.sleep(args, record, unused);
                }
            }
            // A host of tests that answers every effect itself gets this one as any
            // other.
            Some(b'r')
                if name == RECEIVE_WITHIN
                    && (self.run.orders || matches!(self.run.sockets, Sockets::Live { .. })) =>
            {
                return self.receive_within(args, unused);
            }
            _ => {}
        }
        let id = self.kept_id();
        let (begun, ended) = self.run.host(|h| {
            let b = h.begin(&id, name, args);
            (b, h.ended())
        });
        if ended {
            self.run.stop_by(self.token);
        }
        let perform = match begun {
            Begun::Done(result) => return result,
            Begun::Perform(p) => p,
            // A sleep that could never end has no line in any trace.
            Begun::Never
                if name == SLEEP_MS && poller::deadline(args[0].as_int()) == poller::NEVER =>
            {
                return self.sleep_for_ever(unused);
            }
            Begun::Never => return self.never(name, unused),
        };
        let result = self.perform_slow(perform, unused)?;
        let ended = self.run.host(|h| {
            h.end(&id, name, args, &result);
            h.ended()
        });
        if ended {
            self.run.stop_by(self.token);
        }
        result
    }

    fn ffi_call(
        &mut self,
        effect_name: &str,
        spec: &crate::ffi::CallSpec,
        args: &[Value],
    ) -> Result<Value, String> {
        if self.run.stopping() {
            return Err(self.refuse(STOPPED_BEFORE_AN_EFFECT));
        }
        if self.is_cancelled() {
            return Err(TASK_CANCELLED.into());
        }
        // The call can keep the thread for as long as it wants, so another thread gets the
        // tasks that this one kept for itself.
        self.publish();
        self.publish_ready();
        let id = self.kept_id();
        let (begun, ended) = self
            .run
            .host(|h| (h.begin_ffi(&id, effect_name, args), h.ended()));
        if ended {
            self.run.stop_by(self.token);
        }
        if let Some(result) = begun {
            return result;
        }
        crate::loan::settle();
        // Without the host's lock, so that other tasks print, read, and write meanwhile.
        let result = self.run.call_c(|| crate::ffi::call(spec, args));
        let ended = self.run.host(|h| {
            h.end(&id, effect_name, args, &result);
            h.ended()
        });
        if ended {
            self.run.stop_by(self.token);
        }
        result
    }

    fn ended(&self) -> bool {
        self.run.stopping() || self.run.host(|h| h.ended())
    }

    fn stack_low(&self) -> Option<usize> {
        self.leave.and_then(|l| l.stack_low())
    }

    fn swap_foreign_sp(&self, sp: u64) -> u64 {
        self.leave.map_or(0, |l| l.swap_foreign_sp(sp))
    }

    fn finish(&mut self) -> Result<(), String> {
        self.run.host(|h| h.finish())
    }

    fn take_steps(&mut self) -> Result<u64, String> {
        crate::loan::settle();
        if self.is_cancelled() {
            return Err(TASK_CANCELLED.into());
        }
        // A task that keeps working after a `spawn` gets a thread for the job within a
        // chunk of steps, and the task it woke within two: at the first chunk after the
        // wake the task most often is about to wait, and the two go on on one thread.
        self.publish();
        if self.ready_next.is_some() {
            if self.ready_aged {
                self.publish_ready();
            } else {
                self.ready_aged = true;
            }
        }
        self.chunks += 1;
        if self.chunks == SLICE_CHUNKS && self.end_slice() && self.is_cancelled() {
            return Err(TASK_CANCELLED.into());
        }
        if !self.run.holders.limited && !self.run.stopping() {
            self.run.queues[self.thread()]
                .steps
                .fetch_add(CHUNK, Ordering::Relaxed);
            return Ok(CHUNK);
        }
        self.run.take_steps(self.token)
    }

    fn give_back(&mut self, steps: u64) {
        if self.run.holders.limited {
            self.run.give_back(steps);
        } else if steps != 0 {
            self.run.queues[self.thread()]
                .steps
                .fetch_sub(steps, Ordering::Relaxed);
        }
    }

    fn spawn_job(
        &mut self,
        func: SymbolId,
        args: Vec<Value>,
        depth: usize,
        spawn: (SymbolId, Span),
        code: Option<JobCode>,
    ) -> Task {
        let parent = self.levels.last_mut().expect("a task runs");
        parent.spawned += 1;
        let k = parent.spawned;
        let parent_tree = parent.tree.clone();
        let parent_id = self.kept_id();
        // If this task is already cancelled in a live run, do not enqueue the child job:
        // drop its arguments, record its cancellation, and return an already-cancelled
        // Task handle (without ever incrementing `parent`'s live count).
        if !self.run.replaying && self.is_cancelled() {
            drop(args);
            let id = parent_id.child(k);
            self.run.host(|h| h.task_cancelled(&id, None));
            return Task::cancelled();
        }
        let id = JobId {
            parent: parent_id,
            k,
            tree: None,
        };
        // A spawn allocates three times: the `args` vector (the caller's), the task, and
        // the boxed job in it (`TaskData::job`). In typed mode, a `wait` that runs the job
        // here also builds a `Context` for its nested run (`typed_rt::nested_run`), on the
        // stack.
        // The host that observes gets a copy of the arguments, which the job takes.
        let observed = (self.run.observes).then(|| (id.parent.clone(), id.id(), args.clone()));
        let task = Task::pending_in_tree(
            Job {
                func,
                args,
                id,
                depth,
                spawn,
                code,
            },
            parent_tree.into_task(),
            k,
        );
        if let Some((parent, child, args)) = observed {
            let seen = Seen::Spawned {
                task: &task,
                child,
                func,
                args: &args,
                at: spawn,
            };
            self.run.host(|h| h.observe(&parent, seen));
        }
        // The newest job waits in `next`, so that `wait(spawn f(x))` takes it back with
        // no thread woken and no lock but the job's own; the one before goes on the queue.
        if let Some(before) = self.next.replace(task.clone()) {
            self.enqueue(before);
        }
        if self.opens_pool {
            self.opens_pool = false;
            self.run.open_pool();
        }
        task
    }

    fn take_job(&mut self, task: &Task) -> Option<Job> {
        if (self.next.as_ref()).is_some_and(|t| t.as_ptr() == task.as_ptr()) {
            self.next = None;
        }
        match self.run.tasks {
            // SAFETY: the run has one thread, this one, and a task never leaves the run
            // that made it (its entry returns `Unit` or `Result<Unit, Text>`, an example
            // or a law `Bool`: `vm::find_entry`), so no other thread reaches the task.
            1 => unsafe { task.take_job_alone() },
            _ => task.take_job(),
        }
    }

    fn enter_job(&mut self, id: JobId) {
        let (replay_cancel, cancel_ready) = if self.run.replaying {
            let tid = id.id();
            let rc = self.run.host(|h| h.replay_cancel(&tid));
            let ready = matches!(rc, Some(ReplayCancel::BeforeStart) | None);
            (rc, ready)
        } else {
            (None, true)
        };
        let tree = id.tree();
        self.levels.push(Level {
            name: Name::Job(id),
            tree,
            spawned: 0,
            channels: 0,
            sockets: 0,
            replay_cancel,
            cancel_ready,
        });
    }

    fn leave_job(&mut self) {
        self.levels.pop();
    }

    fn wait_running(&mut self, task: &Task) -> Result<(), String> {
        let Some(leave) = self.leave else {
            return self.wait_blocking(task);
        };
        // As `wait_blocking`: a task that waits holds no steps.
        self.publish();
        self.run.release();
        let r = loop {
            if task.is_finished() {
                break Ok(());
            }
            if self.run.stopping() {
                break Err(self.stopped_waiting(Waits::Wait));
            }
            if self.is_cancelled() {
                break Err(TASK_CANCELLED.into());
            }
            // SAFETY: this task runs on `leave`, and this frame is on its stack; see the
            // comment in `Leave::suspend` for what is live across the switch.
            if unsafe { self.suspend(leave, Wait::Task(task.clone())) }.is_err() {
                break Err(NO_STACK.into());
            }
        };
        self.run.holders.hold();
        r
    }

    fn make_channel(&mut self, capacity: i64) -> Result<Channel, String> {
        if capacity < 0 {
            return Err(channel::bad_capacity(capacity));
        }
        if !switch::available() {
            return Err(NO_SWITCH.into());
        }
        let maker = self.kept_id();
        let level = self.levels.last_mut().expect("a task runs");
        level.channels += 1;
        let id = ChannelId {
            maker,
            k: level.channels,
        };
        Ok(Channel::new(id, capacity as usize))
    }

    fn channel(&mut self, c: &Channel, op: Op) -> Tried {
        if self.is_cancelled() {
            return Tried::Failed(TASK_CANCELLED.into());
        }
        self.track(c, &op);
        if !self.run.orders && c.capacity() != 0 {
            let kind = op.kind();
            return match c.buffered(op) {
                channel::Buffered::Done(got) => Tried::Done(got),
                channel::Buffered::General(a, woken) => {
                    self.finish_channel(c, kind, Turn::Any, a, woken)
                }
            };
        }
        let turn = match self.run.orders {
            false => Turn::Any,
            true => {
                if self.run.stopping() {
                    return Tried::Failed(self.refuse(STOPPED_BEFORE_AN_OPERATION));
                }
                let id = self.kept_id();
                let kind = op.kind();
                let (turn, ended) = self
                    .run
                    .host(|h| (h.channel_turn(&id, c.id(), kind), h.ended()));
                if ended {
                    self.run.stop_by(self.token);
                }
                let turn = match turn {
                    Ok(t) => t,
                    Err(message) => return Tried::Failed(message),
                };
                // Only for a send that has a line: the value of one that waits for the
                // end of the run belongs to no event.
                if self.run.observes
                    && matches!(turn, Turn::Any | Turn::At(_))
                    && let Op::Send(v) = &op
                {
                    self.observe(Seen::Sends(v));
                }
                turn
            }
        };
        self.try_channel(c, op, turn, !self.run.orders)
    }

    fn channel_wait(&mut self, c: &Channel, pending: Pending) -> Result<Option<Value>, String> {
        let Some(leave) = self.leave else {
            return Err(NO_STACK.into());
        };
        let Pending { mut op, turn } = pending;
        let kind = op.kind();
        let exchange = self.run.tasks > 1 && !self.run.orders;
        let waits = match kind {
            Kind::Receive => Waits::Receive,
            Kind::Send | Kind::Close => Waits::Send,
        };
        // As `wait_running`: a task that waits holds no steps.
        self.publish();
        self.run.release();
        let r = loop {
            if self.run.stopping() {
                break Err(self.stopped_waiting(waits));
            }
            if self.is_cancelled() {
                break Err(TASK_CANCELLED.into());
            }
            let wait = Wait::Channel {
                chan: c.clone(),
                kind,
                turn,
            };
            // A shared stack slot can move while the task waits. Keep the
            // operation in the stable node so a peer can complete it there.
            let local = if exchange {
                // SAFETY: this task owns its stack run. The node is not linked yet.
                unsafe { (*leave.0.as_ptr()).node.exchange = Some(op) };
                None
            } else {
                Some(op)
            };
            // SAFETY: this task runs on `leave` and this frame is on its stack.
            let suspended = unsafe { self.suspend(leave, wait) };
            op = match local {
                Some(op) => op,
                // SAFETY: this task owns the unlinked node again, even if
                // suspension failed. A peer can swap the operation but never
                // remove it. Clear the slot before any exit or reuse.
                None => unsafe { (*leave.0.as_ptr()).node.exchange.take() }.unwrap(),
            };
            if suspended.is_err() {
                break Err(NO_STACK.into());
            }
            // An exchanged operation is the peer's half of the rendezvous.
            match (kind, op) {
                (Kind::Receive, Op::Send(value)) => break Ok(Some(value)),
                (Kind::Send, Op::Receive) => break Ok(None),
                (_, pending) => op = pending,
            }
            match self.attempt(c, op, turn) {
                Tried::Done(v) => break Ok(v),
                Tried::Failed(message) => break Err(message),
                Tried::Waits(p) => op = p.op,
            }
        };
        self.run.holders.hold();
        r
    }

    fn select(
        &mut self,
        arms: &mut [SelectArm<'_>],
        last: Last,
        at: (SymbolId, &[Span]),
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Chosen, String> {
        if matches!(last, Last::After(_))
            && let Some(sb) = self.run.sandbox()
        {
            sb.check_effect_allowed("select after")?;
        }
        // Validate `max >= 1` up front for every socket read arm so invalid limits stop
        // deterministically regardless of which arm is ready or whether replaying.
        for arm in arms.iter() {
            match arm {
                SelectArm::NetRead { max, .. } if *max < 1 => {
                    return Err(net::bad_max("net_read", *max));
                }
                SelectArm::UdpRecv { max, .. } if *max < 1 => {
                    return Err(net::bad_max("udp_recv", *max));
                }
                _ => {}
            }
        }
        let turn = match self.run.orders {
            false => SelectTurn::Any,
            true => self.select_turn(arms, last, at)?,
        };
        let none = |arm| Chosen {
            arm,
            received: None,
            closed: false,
        };
        match turn {
            SelectTurn::Any => self.select_first(arms, last, unused),
            SelectTurn::Channel { arm, turn } => self.select_channel(arms, arm, turn, unused),
            SelectTurn::Wait(arm) => {
                let SelectArm::Wait(t) = &arms[arm] else {
                    unreachable!("the host names a `wait` arm");
                };
                if t.outcome().is_none() {
                    self.carry(t);
                    self.give_back(unused());
                    self.wait_running(t)?;
                }
                Ok(none(arm))
            }
            SelectTurn::Net(arm) => {
                let (name, op_args) = select_net_call(&arms[arm]);
                let val = self.effect(name, &op_args, unused)?;
                Ok(Chosen {
                    arm,
                    received: Some(val),
                    closed: false,
                })
            }
            SelectTurn::Last => Ok(none(arms.len())),
            SelectTurn::Waits | SelectTurn::Never => {
                let counted = turn == SelectTurn::Never;
                if counted {
                    self.run.never.fetch_add(1, Ordering::SeqCst);
                }
                let r = self.wait_for_the_stop(select_waits(arms), unused);
                if counted {
                    self.run.never.fetch_sub(1, Ordering::SeqCst);
                }
                // The wait ends only when the run stops.
                Err(r.err().unwrap_or_else(|| "the run stopped".into()))
            }
        }
    }

    fn finished(&mut self, task: &Task, outcome: Outcome) {
        self.run.finish(task, outcome, self.thread());
    }

    fn observes(&self) -> bool {
        self.run.observes
    }

    fn observe(&mut self, seen: Seen<'_>) {
        let id = self.kept_id();
        self.run.host(|h| h.observe(&id, seen));
    }

    fn task_cancelled(&self) -> bool {
        self.is_cancelled()
    }

    fn before_start_cancelled(&mut self) -> bool {
        if self.run.replaying {
            let before = self
                .levels
                .last()
                .is_some_and(|l| l.replay_cancel == Some(ReplayCancel::BeforeStart));
            if before {
                let _ = self.wait_for_cancel();
                return true;
            }
            return false;
        }
        self.is_cancelled()
    }

    fn cancel_task(
        &mut self,
        task: &Task,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Outcome, String> {
        if self.run.stopping() {
            return Err(self.stopped_waiting(Waits::Wait));
        }
        if self.is_cancelled() {
            return Err(TASK_CANCELLED.into());
        }
        if !task.is_spawned() {
            // Synthetic finished task in tests or already-cancelled task: no subtree.
            return Ok(task
                .outcome()
                .expect("synthetic task has an outcome")
                .clone_for_cancel());
        }
        let target_tree = TaskTree::of(task.clone());
        let caller_tree = self.tree();
        // Fast path: if `task` is still pending on this thread or the pool AND we are
        // allowed to cancel it before start (always in live runs; in replay only when
        // recorded as `BeforeStart`), drop its job immediately with zero context switch.
        let can_drop_pending = if self.run.replaying {
            let target_id = target_tree.id();
            self.run.host(|h| h.replay_cancel(&target_id)) == Some(ReplayCancel::BeforeStart)
        } else {
            true
        };
        if can_drop_pending && let Some(job) = self.take_job(task) {
            let id = job.id.id();
            drop(job);
            if let Some(book) = self.run.book() {
                lock(book).spawned.remove(&(task.as_ptr() as usize));
            }
            self.run.host(|h| h.task_cancelled(&id, None));
            self.finished(task, Outcome::Cancelled);
            return Ok(Outcome::Cancelled);
        }
        // Flush our local `next` (and on single-thread before switch, queue) so
        // `cancel_subtree` sees pending jobs in `Pool::jobs` and other threads can run
        // any non-cancelled tasks in replay.
        self.publish();
        if self.run.alone() && !self.queue.is_empty() {
            // Cancel any pending jobs in our single-thread local queue under `target_tree`.
            let mut keep = VecDeque::with_capacity(self.queue.len());
            while let Some(t) = self.queue.pop_front() {
                let under = t.is_spawned() && target_tree.contains(&TaskTree::of(t.clone()));
                let drop_it = under
                    && (!self.run.replaying
                        || t.task_id().is_some_and(|id| {
                            self.run.host(|h| h.replay_cancel(&id))
                                == Some(ReplayCancel::BeforeStart)
                        }));
                if drop_it {
                    if let Some(job) = t.take_job() {
                        let id = job.id.id();
                        drop(job);
                        if let Some(book) = self.run.book() {
                            lock(book).spawned.remove(&(t.as_ptr() as usize));
                        }
                        self.run.host(|h| h.task_cancelled(&id, None));
                        self.finished(&t, Outcome::Cancelled);
                    }
                } else {
                    keep.push_back(t);
                }
            }
            self.queue = keep;
        }
        let thread = self.thread();
        self.run.cancel_subtree(&target_tree, thread);
        // Self-cancel or ancestor-cancel: the caller is inside the cancelled subtree and
        // ends right here rather than deadlocking waiting on itself.
        if target_tree.contains(&caller_tree) && self.cancel_ready() {
            return Err(TASK_CANCELLED.into());
        }
        // Wait until `target_tree` AND every descendant under it have finished (`live == 0`).
        if target_tree.live() > 0 {
            self.give_back(unused());
            self.publish();
            self.run.release();
            let wait_res = match self.leave {
                Some(leave) => loop {
                    if target_tree.live() == 0 {
                        break Ok(());
                    }
                    if self.run.stopping() {
                        break Err(self.stopped_waiting(Waits::Wait));
                    }
                    if self.is_cancelled() {
                        break Err(TASK_CANCELLED.into());
                    }
                    // SAFETY: this task runs on `leave`, and this frame is on its stack.
                    if unsafe { self.suspend(leave, Wait::Cancel(target_tree.clone())) }.is_err() {
                        break Err(NO_STACK.into());
                    }
                },
                None => {
                    match self
                        .run
                        .wait_for_live(&target_tree, &caller_tree, self.cancel_ready())
                    {
                        Ok(()) => Ok(()),
                        Err(true) => Err(TASK_CANCELLED.into()),
                        Err(false) => Err(self.stopped_waiting(Waits::Wait)),
                    }
                }
            };
            self.run.holders.hold();
            wait_res?;
        }
        Ok(task
            .outcome()
            .expect("target subtree finished (`live == 0`) so target has an outcome")
            .clone_for_cancel())
    }
}

/// The effects of a task in a run that counts each task's own steps (`Run::counts`):
/// those of its `Here`, and for each task that runs on this stack the steps it took from
/// the run's budget and did not give back.
///
/// That number is the task's own count of steps whenever the task holds no steps it has
/// not counted: when it asks for more, right after it gave steps back, and when it
/// leaves. So that it is exact for each task, no task runs on steps another took: a
/// `wait` gets no job from `take_job`, gives back its steps, and runs the job
/// `nested_job` gives, which gives back what it did not count before it leaves. The
/// job runs where a job of a `wait` runs in any run: in the frames of the interpreter
/// that waits (`Op::CountedJobReturned`, `tir::run::JobMark::counted`), or as machine
/// code below the frame that waits (`typed_rt::run_counted`). A run that does not count
/// takes none of these paths: its tasks run with `Here`, and a `wait` hands its steps to
/// the job it runs.
///
/// A run whose host records keeps, for each task the stop ended, its count and what it
/// waited in for the record of the stop (`Run::take_stop`). `Here` does not say that a
/// stop ended a wait; `Counted` reads it from the error of the call (`stopped_a_wait`),
/// so that the code of `Here` is the code of a run that does not count.
///
/// In a replay of a trace with that record, a task the record lists gets its recorded
/// count of steps and no more (`Host::followed`). Its last step is handed out alone, so
/// a task that has all of them has counted all of them, and one that has fewer has
/// counted fewer: a call with no line left, a spawn the recorded task did not make, or
/// the end of the task there is a divergence (`Host::early`), and with all of them the
/// task waits until the replay stops, or goes on for some steps when the recorded task
/// stopped by itself there, so that what it does names the divergence
/// (`Host::at_count`). A replay of a trace of a run that did not end well and has no
/// such record runs with `Counted` too, for the channel operations that wait for its
/// end (`try_channel`); no task has a recorded count there.
pub struct Counted<'a, 'r, 'h> {
    here: &'a mut Here<'r, 'h>,
    /// One for each level of `here`.
    levels: Vec<Own>,
    /// The job `wait_running` took for `nested_job`.
    job: Option<Job>,
    /// The level that left last, until its outcome is known (`ran`).
    left: Option<Own>,
    /// `channel` answered that the operation waits without trying it, so that the task
    /// gives back its steps and `channel_wait` knows its count (`early`).
    put_off: bool,
    /// The stop ended a call on this stack (`ended` said so): each task that leaves
    /// from now on was stopped in its call.
    stopped: std::cell::Cell<bool>,
    /// What the task on top waited in when the stop ended its wait, for the record of
    /// the stop: the name of an operation or an effect, and the channel of a channel
    /// operation. The first note of a task stands.
    noted: Option<(String, Option<String>)>,
    /// The task that the next level waited for when the stop ended that wait: the job a
    /// `wait` ran on this stack, or a task that ran elsewhere.
    awaited: Option<TaskId>,
    /// In a run whose host records: the newest task that the task on top spawned, when
    /// it is not in the book yet: its address and its number among the spawns. Its job
    /// is in `Here::next`, which no other thread sees. A `wait` that follows the
    /// `spawn` at once runs the job here, and the task never goes in the book
    /// (`Own::unbooked`); before anything else that this task does, it goes in
    /// (`book_newest`), since `Here` may then put the job on a queue.
    newest: Option<(usize, u32)>,
    /// The job that `wait_running` just took is of the task that was `newest`.
    unbooked: bool,
}

/// How many steps a task of a replay gets past the count at which the recorded task
/// stopped by itself (`AtCount::Goes`), one at a time: a call it then makes names the
/// divergence, and after these steps the divergence is that it counts on.
const MOST_PAST: u64 = 64;

/// A task's own steps, in a `Counted`.
#[derive(Default)]
struct Own {
    /// The steps the task took and did not give back.
    taken: u64,
    /// In a replay, for a task the record of the stop lists: its id and the steps it
    /// had counted when the recorded run stopped.
    cap: Option<(TaskId, u64)>,
    /// In a replay, for a task stopped by `cancel`: its id and the exact steps it had
    /// counted when cancelled.
    cancel_cap: Option<(TaskId, u64)>,
    /// In a run whose host records: the task never went in the book
    /// (`Counted::newest`).
    unbooked: bool,
    /// In a run whose host records: the run, which was stopping, refused the task a
    /// step (`host::AT_STEP`) or a call (`host::AT_CALL`), for the record of the stop
    /// (`TaskStop::at`).
    refused: Option<&'static str>,
}

impl Own {
    /// For the record of a stop that ended the call of the task in `state`: where the
    /// stop found a task that was in its own code (`TaskStop::at`). A task that the
    /// run refused neither a step nor a call, and that waited in nothing, left with an
    /// error of its own: every other way out of a call that the stop ends is one of
    /// those.
    fn at(&self, state: &str) -> Option<String> {
        (state == crate::host::RUNNING)
            .then(|| self.refused.unwrap_or(crate::host::AT_ERROR).to_string())
    }
}

impl<'a, 'r, 'h> Counted<'a, 'r, 'h> {
    /// In a run whose host records: the run refused the task on top a step or a call
    /// (`Own::refused`). The first one stands: it is what stopped the task.
    fn refused(&mut self, at: &'static str) {
        if self.here.run.book().is_some()
            && let Some(own) = self.levels.last_mut()
        {
            own.refused.get_or_insert(at);
        }
    }

    /// In a run whose host records, after a call of the task on top failed: whether the
    /// stopping run did not start the call (`Here::refuse`). The task is then at a call
    /// for the record of the stop.
    fn refused_a_call(&mut self) {
        let Some(book) = self.here.run.book() else {
            return;
        };
        let noted = (self.here.token, self.here.levels.len());
        if lock(book).refused.remove(&noted) {
            self.refused(crate::host::AT_CALL);
        }
    }

    /// For a job that `here` runs from a queue.
    pub fn new(here: &'a mut Here<'r, 'h>) -> Self {
        let levels = here.levels.iter().map(|_| Own::default()).collect();
        Counted {
            here,
            levels,
            job: None,
            left: None,
            put_off: false,
            stopped: std::cell::Cell::new(false),
            noted: None,
            awaited: None,
            newest: None,
            unbooked: false,
        }
    }

    /// For the entry's call, which `here` runs.
    pub fn entry(here: &'a mut Here<'r, 'h>) -> Self {
        let mut counted = Counted::new(here);
        let root = TaskId::root();
        if let Some(own) = counted.levels.last_mut() {
            own.cap = (counted.here.run.host(|h| h.followed(&root))).map(|steps| (root, steps));
        }
        counted
    }

    /// Puts `newest` in the book.
    fn book_newest(&mut self) {
        if let Some((task, k)) = self.newest.take()
            && let Some(book) = self.here.run.book()
            && let Some(level) = self.here.levels.last()
            && let Name::Id(parent) = &level.name
        {
            let parent = parent.clone();
            lock(book).spawned.insert(
                task,
                JobId {
                    parent,
                    k,
                    tree: None,
                },
            );
        }
    }

    /// The entry's call ended, with a run-time error when `failed`.
    pub fn entry_left(&mut self, failed: Option<&str>) {
        self.book_newest();
        let own = self.levels.pop().unwrap_or_default();
        let run = self.here.run;
        // An entry that returned ended. One that stopped with its own error is listed
        // in the record of the stop as at that error, and one that the stop ended as
        // where it was.
        if failed.is_some()
            && let Some(book) = run.book()
        {
            let state = match run.stopping() {
                true => self.state(),
                false => (crate::host::ERRORED.to_string(), None, None),
            };
            let spawned = self.here.levels.last().map_or(0, |l| l.spawned);
            lock(book).stopped.push(TaskStop {
                task: TaskId::root(),
                lines: 0,
                spawned,
                steps: own.taken,
                at: own.at(&state.0),
                state: state.0,
                channel: state.1,
                waits_for: state.2,
            });
        }
        if !(failed.is_some() && run.stopping()) {
            self.task_ended(own, failed);
        }
        self.levels.push(Own::default());
    }

    /// The call of `task`, which ran on this stack and left, ended as `ran` says.
    pub(crate) fn ran(&mut self, task: &Task, ran: &crate::vm::Ran) {
        match ran {
            crate::vm::Ran::Done(_) => self.finished_job(task, None),
            crate::vm::Ran::Failed(trap) => self.finished_job(task, Some(&trap.message)),
            crate::vm::Ran::Cancelled => self.finished_cancelled(task),
            crate::vm::Ran::Stopped(_) => {}
        }
    }

    fn finished_cancelled(&mut self, task: &Task) {
        let own = self.left.take();
        if !own.as_ref().is_some_and(|own| own.unbooked)
            && let Some(book) = self.here.run.book()
        {
            lock(book).spawned.remove(&(task.as_ptr() as usize));
        }
        if let Some(own) = own
            && let Some(id) = task.task_id()
        {
            self.here
                .run
                .host(|h| h.task_cancelled(&id, Some(own.taken)));
        }
    }

    /// The call of `task`, the level that left last, ended, with a run-time error when
    /// `failed`.
    fn finished_job(&mut self, task: &Task, failed: Option<&str>) {
        let own = self.left.take();
        if !own.as_ref().is_some_and(|own| own.unbooked)
            && let Some(book) = self.here.run.book()
        {
            lock(book).spawned.remove(&(task.as_ptr() as usize));
        }
        if let Some(own) = own {
            self.task_ended(own, failed);
        }
    }

    /// In a replay: the task of `own` ended, with a run-time error when `failed`.
    /// Before its recorded count that is a divergence.
    fn task_ended(&mut self, own: Own, failed: Option<&str>) {
        let Some((task, steps)) = own.cap else {
            return;
        };
        let early = match failed {
            Some(message) => Early::Error(message),
            None => Early::End,
        };
        let run = self.here.run;
        let diverged = run.host(|h| match own.taken == steps {
            false => h.early(&task, own.taken, early).is_some(),
            true => h.ended_at_count(&task, failed).is_some(),
        });
        if diverged {
            run.stop_by(self.here.token);
        }
    }

    /// What the task on top waited in when the stop ended its call, for the record of
    /// the stop: the state, the channel of a channel operation, and the task of a
    /// `wait`.
    fn state(&mut self) -> (String, Option<String>, Option<TaskId>) {
        let noted = self.noted.take();
        let awaited = self.awaited.take();
        match noted {
            Some((state, _)) if state == crate::host::WAITS_FOR_A_TASK => (state, None, awaited),
            Some((state, channel)) => (state, channel, None),
            None if awaited.is_some() => (crate::host::WAITS_FOR_A_TASK.to_string(), None, awaited),
            None => (crate::host::RUNNING.to_string(), None, None),
        }
    }

    /// In a run whose host records: the stop ended the call of the task on top, which
    /// leaves with `own`.
    #[cold]
    fn note_stopped(&mut self, own: &Own) {
        let run = self.here.run;
        let Some(book) = run.book() else {
            return;
        };
        let task = self.here.id();
        let spawned = self.here.levels.last().map_or(0, |l| l.spawned);
        let (state, channel, waits_for) = self.state();
        // The first job to end on the stack of the task that stopped the run is the one
        // that found no steps left.
        let by = run.over() && lock(&run.cause).owner == Some(self.here.token);
        let mut book = lock(book);
        if by {
            book.by.get_or_insert_with(|| task.clone());
        }
        book.stopped.push(TaskStop {
            task: task.clone(),
            lines: 0,
            spawned,
            steps: own.taken,
            at: own.at(&state),
            state,
            channel,
            waits_for,
        });
        // The level below waited for this task in a `wait` that ran its job here.
        self.awaited = Some(task);
    }

    /// In a replay: whether the task on top has another number of steps than the
    /// recorded task had counted when the run stopped it: fewer, or the steps more
    /// that `AtCount::Goes` gave it. What it does then may be a divergence (`early`).
    fn is_early(&self) -> bool {
        (self.levels.last())
            .and_then(|own| Some(own.taken != own.cap.as_ref()?.1))
            .unwrap_or(false)
    }

    /// In a replay: the message of the divergence when the task on top, which is about
    /// to do `what`, has not counted the steps the recorded task had counted when the
    /// run stopped it, and the trace has no line left of it, or has counted more.
    /// The run then stops. The task holds no steps it has not counted, so the count it
    /// has is exact.
    fn early(&mut self, what: Early<'_>) -> Option<String> {
        let own = self.levels.last()?;
        let (task, steps) = own.cap.as_ref()?;
        if own.taken == *steps {
            return None;
        }
        let run = self.here.run;
        let message = run.host(|h| h.early(task, own.taken, what))?;
        run.stop_by(self.here.token);
        Some(message)
    }

    /// `early` for a call that has the task's `unused`: the task first gives back the
    /// steps it took and did not count.
    fn early_call(&mut self, what: Early<'_>, unused: &mut dyn FnMut() -> u64) -> Option<String> {
        if !self.is_early() {
            return None;
        }
        self.give_back(unused());
        self.early(what)
    }

    /// In a run whose host records: `ended` is how a call of the task on top ended, in
    /// which it may have waited in `state` (on `channel`, for a channel operation). When
    /// the stop of the run ended that wait, the record of the stop lists the task there.
    fn note<T>(&mut self, ended: &Result<T, String>, state: &str, channel: Option<&Channel>) {
        if let Err(message) = ended
            && stopped_a_wait(message)
            && self.here.run.book().is_some()
        {
            let channel = channel.map(|c| c.id().to_string());
            self.noted
                .get_or_insert_with(|| (state.to_string(), channel));
        }
    }

    /// `Here::channel`. In a replay, an operation that the recorded run never finished
    /// because it ended another way than with every task waiting waits as a call that
    /// never ends: when nothing else can go on, the run stops as the recorded one did,
    /// and reports no `every task is waiting` (`settle_locked`). It is counted here, for
    /// good: only the end of the run ends this wait. A task with no stack run does not
    /// wait: `channel_wait` fails.
    fn try_channel(&mut self, c: &Channel, op: Op) -> Tried {
        let tried = self.here.channel(c, op);
        if matches!(&tried, Tried::Failed(_)) {
            self.refused_a_call();
        }
        let run = self.here.run;
        if let Tried::Waits(pending) = &tried
            && pending.turn == Turn::Never
            && run.ends_waits
            && self.here.leave.is_some()
        {
            run.never.fetch_add(1, Ordering::SeqCst);
        }
        tried
    }

    fn has_cancel_cap(&self) -> bool {
        self.levels.last().is_some_and(|o| o.cancel_cap.is_some())
    }

    /// Updates `cancel_ready` on the top `Here` level for a replay task with `AtSteps(steps)`:
    /// true only once the task has executed at least `steps` steps (with 0 unreturned steps)
    /// AND consumed all of its recorded trace lines.
    fn sync_cancel_ready(&mut self) {
        let ready = match self.levels.last() {
            Some(own) => match &own.cancel_cap {
                Some((id, steps)) => {
                    own.taken >= *steps && self.here.run.host(|h| h.replay_none_left(id))
                }
                None => return,
            },
            None => return,
        };
        if let Some(level) = self.here.levels.last_mut() {
            level.cancel_ready = ready;
        }
    }

    /// Takes off what `inner`, which gets the task's `unused`, made the task give back.
    fn with_unused<R>(
        &mut self,
        unused: &mut dyn FnMut() -> u64,
        inner: impl FnOnce(&mut Here<'r, 'h>, &mut dyn FnMut() -> u64) -> R,
    ) -> R {
        let mut given = 0;
        let r = inner(self.here, &mut || {
            let n = unused();
            given += n;
            n
        });
        self.gave_back(given);
        r
    }

    /// The task on top gave back `steps` of the steps it took. It cannot give back more
    /// than it took: that is a fault of the engine that runs the task, which gave back
    /// steps of another task or the same steps twice, and every count after it would be
    /// wrong. The run stops with a panic that names the task and both numbers.
    fn gave_back(&mut self, steps: u64) {
        let Some(own) = self.levels.last_mut() else {
            return;
        };
        own.taken = own.taken.checked_sub(steps).unwrap_or_else(|| {
            let id = self.here.id();
            let who = match id.is_root() {
                true => "the entry".to_string(),
                false => format!("task {id}"),
            };
            panic!(
                "{who} gave back {steps} steps and had taken {} that it had not given back",
                own.taken
            )
        });
    }
}

impl Drop for Counted<'_, '_, '_> {
    /// The newest task goes in the book: its job goes on a queue when `Here` is dropped
    /// or serves the queue.
    fn drop(&mut self) {
        self.book_newest();
    }
}

impl Effects for Counted<'_, '_, '_> {
    fn effect(
        &mut self,
        name: &str,
        args: &[Value],
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Value, String> {
        self.book_newest();
        if let Some(message) = self.early_call(Early::Effect(name, args), unused) {
            return Err(message);
        }
        if self.has_cancel_cap() {
            self.give_back(unused());
            self.sync_cancel_ready();
        }
        let ended = self.with_unused(unused, |here, unused| here.effect(name, args, unused));
        if ended.is_err() {
            self.refused_a_call();
        }
        match name {
            // A limit too far for the clock is no limit: the call is a `receive`.
            RECEIVE_WITHIN => {
                let c = &*crate::vm::as_channel(&args[0]);
                let state = match poller::deadline(args[1].as_int()) {
                    poller::NEVER => Kind::Receive.name(),
                    _ => RECEIVE_WITHIN,
                };
                self.note(&ended, state, Some(c));
            }
            _ => self.note(&ended, name, None),
        }
        ended
    }

    fn ffi_call(
        &mut self,
        effect_name: &str,
        spec: &crate::ffi::CallSpec,
        args: &[Value],
    ) -> Result<Value, String> {
        self.book_newest();
        let ended = self.here.ffi_call(effect_name, spec, args);
        if ended.is_err() {
            self.refused_a_call();
        }
        self.note(&ended, effect_name, None);
        ended
    }

    fn ended(&self) -> bool {
        let ended = self.here.ended();
        if ended {
            self.stopped.set(true);
        }
        ended
    }

    fn stack_low(&self) -> Option<usize> {
        self.here.stack_low()
    }

    fn swap_foreign_sp(&self, sp: u64) -> u64 {
        self.here.swap_foreign_sp(sp)
    }

    fn finish(&mut self) -> Result<(), String> {
        self.here.finish()
    }

    fn take_steps(&mut self) -> Result<u64, String> {
        self.book_newest();
        let cancel_cap = self
            .levels
            .last()
            .and_then(|o| o.cancel_cap.as_ref().map(|(_, s)| *s));
        if let Some(steps) = cancel_cap {
            let taken = self.levels.last().expect("a task runs").taken;
            if taken >= steps {
                if let Some(level) = self.here.levels.last_mut() {
                    level.cancel_ready = true;
                }
                self.here.wait_for_cancel()?;
                return Err(TASK_CANCELLED.into());
            }
            let left = steps - taken;
            let n = self.here.take_steps()?;
            let give = n.saturating_sub(left);
            if give > 0 {
                self.here.give_back(give);
            }
            let got = n.min(left);
            let own = self.levels.last_mut().expect("a task runs");
            own.taken += got;
            return Ok(got);
        }
        let own = self.levels.last_mut().expect("a task runs");
        let Some((task, steps)) = &own.cap else {
            return match self.here.take_steps() {
                Ok(n) => {
                    own.taken += n;
                    Ok(n)
                }
                // The run is over its limit or stopping.
                Err(refused) => {
                    self.refused(crate::host::AT_STEP);
                    Err(refused)
                }
            };
        };
        let run = self.here.run;
        if own.taken >= *steps {
            // The task counted every step the recorded task had counted.
            let at = match own.taken - steps {
                0 => run.host(|h| h.at_count(task)),
                // It goes on where the recorded task stopped by itself: some steps
                // more, in which it may come to a call that names the divergence.
                1..MOST_PAST => AtCount::Goes,
                _ => match run.host(|h| h.early(task, own.taken, Early::Step)) {
                    Some(message) => AtCount::Diverged(message),
                    None => AtCount::Waits,
                },
            };
            return match at {
                AtCount::Waits => self.here.wait_past().map(|_| 0),
                AtCount::Diverged(message) => {
                    run.stop_by(self.here.token);
                    Err(message)
                }
                AtCount::Goes => {
                    let n = self.here.take_steps()?;
                    self.here.give_back(n - 1);
                    own.taken += 1;
                    Ok(1)
                }
            };
        }
        let left = steps - own.taken;
        // The last step alone, so that a task that has every step has counted them.
        let most = (left - 1).max(1);
        let n = self.here.take_steps()?;
        if n > most {
            self.here.give_back(n - most);
        }
        own.taken += n.min(most);
        if left == 1 {
            run.host(|h| h.arrived(task));
        }
        Ok(n.min(most))
    }

    fn give_back(&mut self, steps: u64) {
        self.gave_back(steps);
        self.here.give_back(steps)
    }

    fn spawn_job(
        &mut self,
        func: SymbolId,
        args: Vec<Value>,
        depth: usize,
        spawn: (SymbolId, Span),
        code: Option<JobCode>,
    ) -> Task {
        let run = self.here.run;
        if let Some(own) = self.levels.last()
            && let Some((task, steps)) = &own.cap
        {
            let spawned = self.here.levels.last().map_or(0, |l| l.spawned);
            match run.host(|h| h.spawns(task, spawned, own.taken, *steps)) {
                Spawns::Goes => {}
                // The job the caller then makes never runs.
                Spawns::Waits => drop(self.here.wait_past()),
                Spawns::Diverged => run.stop_by(self.here.token),
            }
        }
        self.book_newest();
        let task = self.here.spawn_job(func, args, depth, spawn, code);
        if run.book().is_some()
            && let Some(level) = self.here.levels.last()
        {
            self.newest = Some((task.as_ptr() as usize, level.spawned));
        }
        task
    }

    fn enter_job(&mut self, id: JobId) {
        self.book_newest();
        let run = self.here.run;
        let (cap, cancel_cap) = match run.book() {
            Some(_) => (None, None),
            None => {
                let task = id.id();
                let stop_cap = (run.host(|h| h.followed(&task))).map(|steps| (task.clone(), steps));
                let c_cap = match run.host(|h| h.replay_cancel(&task)) {
                    Some(ReplayCancel::AtSteps(steps)) => Some((task, steps)),
                    _ => None,
                };
                (stop_cap, c_cap)
            }
        };
        self.here.enter_job(id);
        let unbooked = std::mem::take(&mut self.unbooked);
        self.levels.push(Own {
            taken: 0,
            cap,
            cancel_cap,
            unbooked,
            refused: None,
        });
    }

    fn leave_job(&mut self) {
        self.book_newest();
        let own = self.levels.pop().unwrap_or_default();
        if self.stopped.get() {
            self.note_stopped(&own);
        }
        self.here.leave_job();
        self.left = Some(own);
        self.sync_cancel_ready();
    }

    fn take_job(&mut self, _: &Task) -> Option<Job> {
        None
    }

    fn wait_running(&mut self, task: &Task) -> Result<(), String> {
        self.sync_cancel_ready();
        // The job of the newest task runs here, and the task needs no place in the book.
        let newest = (self.newest).is_some_and(|(newest, _)| newest == task.as_ptr() as usize);
        match self.here.take_job(task) {
            Some(job) => {
                match newest {
                    true => (self.newest, self.unbooked) = (None, true),
                    false => self.book_newest(),
                }
                self.job = Some(job);
                Err(String::new())
            }
            None => {
                self.book_newest();
                let waited = self.here.wait_running(task);
                // For the record of a stop that ended the wait: the task waited for.
                self.note(&waited, crate::host::WAITS_FOR_A_TASK, None);
                if waited.is_err()
                    && let Some(book) = self.here.run.book()
                {
                    let book = lock(book);
                    self.awaited = (book.spawned.get(&(task.as_ptr() as usize))).map(JobId::id);
                }
                waited
            }
        }
    }

    fn nested_job(&mut self) -> Option<Job> {
        self.job.take()
    }

    fn finished(&mut self, task: &Task, outcome: Outcome) {
        match &outcome {
            Outcome::Done(_) => self.finished_job(task, None),
            Outcome::Failed(trap) => self.finished_job(task, Some(&trap.message)),
            Outcome::Cancelled => self.finished_cancelled(task),
        }
        self.here.finished(task, outcome)
    }

    fn make_channel(&mut self, capacity: i64) -> Result<Channel, String> {
        self.here.make_channel(capacity)
    }

    fn channel(&mut self, c: &Channel, op: Op) -> Tried {
        self.book_newest();
        // The caller gives back its steps for an operation that waits: then the task's
        // count is exact, and `channel_wait` tries the operation.
        if self.is_early() || self.has_cancel_cap() {
            self.put_off = true;
            let turn = Turn::Any;
            return Tried::Waits(Pending { op, turn });
        }
        self.try_channel(c, op)
    }

    fn channel_wait(&mut self, c: &Channel, pending: Pending) -> Result<Option<Value>, String> {
        self.book_newest();
        self.sync_cancel_ready();
        let kind = pending.op.kind();
        let pending = match std::mem::take(&mut self.put_off) {
            false => pending,
            true => {
                if let Some(message) = self.early(Early::Channel(kind, c.id())) {
                    return Err(message);
                }
                match self.try_channel(c, pending.op) {
                    Tried::Done(v) => return Ok(v),
                    Tried::Failed(message) => return Err(message),
                    Tried::Waits(pending) => pending,
                }
            }
        };
        let counted_never =
            pending.turn == Turn::Never && self.here.run.ends_waits && self.here.leave.is_some();
        let ended = self.here.channel_wait(c, pending);
        if counted_never && ended.as_ref().is_err_and(|m| m == TASK_CANCELLED) {
            self.here.run.never.fetch_sub(1, Ordering::SeqCst);
        }
        self.note(&ended, kind.name(), Some(c));
        ended
    }

    fn select(
        &mut self,
        arms: &mut [SelectArm<'_>],
        last: Last,
        at: (SymbolId, &[Span]),
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Chosen, String> {
        self.book_newest();
        if let Some(message) = self.early_call(Early::Select, unused) {
            return Err(message);
        }
        if self.has_cancel_cap() {
            self.give_back(unused());
            self.sync_cancel_ready();
        }
        let ended = self.with_unused(unused, |here, unused| here.select(arms, last, at, unused));
        if ended.is_err() {
            self.refused_a_call();
        }
        self.note(&ended, crate::host::SELECT, None);
        ended
    }

    fn observes(&self) -> bool {
        self.here.observes()
    }

    fn observe(&mut self, seen: Seen<'_>) {
        self.here.observe(seen)
    }

    fn task_cancelled(&self) -> bool {
        self.here.task_cancelled()
    }

    fn is_cancelled_at(&mut self, unused: &mut dyn FnMut() -> u64) -> bool {
        if self.has_cancel_cap() {
            let n = unused();
            if n > 0 {
                self.give_back(n);
            }
            self.sync_cancel_ready();
        }
        self.here.task_cancelled()
    }

    fn before_start_cancelled(&mut self) -> bool {
        self.here.before_start_cancelled()
    }

    fn cancel_task(
        &mut self,
        task: &Task,
        unused: &mut dyn FnMut() -> u64,
    ) -> Result<Outcome, String> {
        self.book_newest();
        if self.has_cancel_cap() {
            self.give_back(unused());
            self.sync_cancel_ready();
        }
        self.with_unused(unused, |here, unused| here.cancel_task(task, unused))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Quiet;

    /// The next job on the queue for a thread of the pool, or `None` when the pool closed.
    fn next_job(run: &Run) -> Option<Task> {
        match run.next_work(1, false)? {
            Work::Job(task) => Some(task),
            Work::Resume(_) => unreachable!("these tests make no stack run"),
        }
    }

    impl Host for Quiet {
        fn effect(&mut self, _: &TaskId, _: &str, _: &[Value]) -> Result<Value, String> {
            Ok(Value::Unit)
        }
    }

    /// A replay of a run that did not end well, whose trace has no line: every call and
    /// every channel operation waits until the run stops.
    struct NoLine;

    impl Host for NoLine {
        fn effect(&mut self, _: &TaskId, _: &str, _: &[Value]) -> Result<Value, String> {
            Ok(Value::Unit)
        }

        fn begin(&mut self, _: &TaskId, _: &str, _: &[Value]) -> Begun {
            Begun::Never
        }

        fn orders_channels(&self) -> bool {
            true
        }

        fn channel_turn(&mut self, _: &TaskId, _: &ChannelId, _: Kind) -> Result<Turn, String> {
            Ok(Turn::Never)
        }

        fn ends_waits(&self) -> bool {
            true
        }

        fn counts(&self) -> Counting {
            Counting::Follows
        }
    }

    /// Makes `queue` one with `ready` runs, from which threads took `left`.
    fn set(queue: &Ready, ready: usize, left: u64) {
        queue.len.store(ready, Ordering::Relaxed);
        queue.left.store(left, Ordering::Relaxed);
    }

    #[test]
    fn the_poller_wakes_a_thread_when_the_awake_ones_do_not_keep_up() {
        let queues: Arc<[Ready]> = (0..4).map(|_| Ready::new()).collect();
        set(&queues[1], 2, 0);
        let mut left = LeftReady::new(&queues, &Arc::default(), 0);
        left.sleepers.idle.store(3, Ordering::Relaxed);
        // The awake thread took one since the last look, and few are left.
        set(&queues[1], 2, 1);
        assert!(left.look(STALLED));
        assert_eq!(left.woke, None);
        // It took none, but the next look is not due.
        assert!(left.look(2 * STALLED - 1));
        assert_eq!(left.woke, None);
        assert!(left.look(2 * STALLED));
        assert_eq!(left.woke, Some(2 * STALLED));
        // It took some, and more wait than it is to take alone.
        set(&queues[1], MOST_EACH + 1, 9);
        assert!(left.look(3 * STALLED));
        assert_eq!(left.woke, Some(3 * STALLED));
        // When all sleep, one wakes, and not a second while the first is on its way.
        assert!(!left.wakes(4 * STALLED - 1));
        assert!(left.wakes(4 * STALLED));
        // Every thread is awake, or nothing is ready.
        left.sleepers.idle.store(0, Ordering::Relaxed);
        assert!(!left.look(5 * STALLED));
        left.sleepers.idle.store(3, Ordering::Relaxed);
        set(&queues[1], 0, 9);
        assert!(!left.look(5 * STALLED));
    }

    #[test]
    fn the_poller_wakes_a_thread_for_one_queue_that_waits_while_another_goes_on() {
        let queues: Arc<[Ready]> = (0..4).map(|_| Ready::new()).collect();
        set(&queues[0], 1, 1);
        let mut left = LeftReady::new(&queues, &Arc::default(), 0);
        left.sleepers.idle.store(2, Ordering::Relaxed);
        // Queue 2 has a run at each look, and its thread computes. The other awake thread
        // takes runs of its own.
        let looks = PASSED_OVER / STALLED;
        for i in 1..=looks {
            set(&queues[0], 1, 1 + i);
            set(&queues[2], usize::from(i > 1), 7);
            assert!(left.look(i * STALLED));
            assert_eq!(left.woke, None, "look {i}");
        }
        set(&queues[0], 1, 0);
        assert!(left.look((looks + 1) * STALLED));
        assert_eq!(left.woke, Some((looks + 1) * STALLED));
        // The next thread wakes for it only when it waited as long again.
        set(&queues[0], 1, 1);
        assert!(left.look((looks + 2) * STALLED));
        assert_eq!(left.woke, Some((looks + 1) * STALLED));
    }

    /// Starts nothing, and notes the number of each thread it is to start. The number 5
    /// is one that the system makes no thread for.
    fn note_starts(starts: &Mutex<Vec<usize>>) -> impl Fn(usize) -> bool + Sync + '_ {
        |me| {
            lock(starts).push(me);
            me != 5
        }
    }

    #[test]
    fn a_thread_starts_for_each_job_that_finds_none_asleep() {
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 8);
        let started = Mutex::new(Vec::new());
        let start = note_starts(&started);
        // SAFETY: `starts` is dropped before `start` and `started`.
        let starts = unsafe { run.starts_threads(&start) };
        let mut root = run.root_with(true);
        let mut spawn = || root.spawn_job(0, Vec::new(), 1, (0, Span::default()), None);
        // The newest job waits for its `wait` or the next `spawn`.
        spawn();
        assert!(run.started());
        assert!(lock(&started).is_empty());
        spawn();
        spawn();
        assert_eq!(*lock(&started), [1, 2]);
        // One thread sleeps: the next job wakes it, and the one after, which comes before
        // it woke, starts another.
        run.sleepers.idle.fetch_add(1, Ordering::SeqCst);
        spawn();
        assert_eq!(*lock(&started), [1, 2]);
        assert_eq!(lock(&run.pool).woken, 1);
        spawn();
        assert_eq!(*lock(&started), [1, 2, 3]);
        spawn();
        // The system makes no fifth thread: the run goes on with those it has.
        spawn();
        assert_eq!(*lock(&started), [1, 2, 3, 4, 5]);
        assert_eq!(run.sleepers.absent.load(Ordering::SeqCst), 0);
        assert_eq!(run.sleepers.idle.load(Ordering::SeqCst), 1);
        spawn();
        assert_eq!(lock(&started).len(), 5);
        drop(root);
        drop(starts);
    }

    #[test]
    fn a_thread_that_sleeps_is_woken_for_a_job_when_no_thread_can_start() {
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 3);
        let start = |_: usize| false;
        // SAFETY: `starts` is dropped before `start`.
        let starts = unsafe { run.starts_threads(&start) };
        run.open_pool();
        let absent = run.sleepers.idle.load(Ordering::SeqCst);
        let run = &run;
        std::thread::scope(|s| {
            let (took, taken) = std::sync::mpsc::channel();
            let sleeper = s.spawn(move || {
                let task = next_job(run);
                let _ = took.send(());
                run.work_ended(1);
                task.is_some()
            });
            while run.sleepers.idle.load(Ordering::SeqCst) == absent {
                std::thread::yield_now();
            }
            // As when the counts change while `wake_or_start` reads them: the thread that
            // sleeps does not count as one to wake.
            lock(&run.pool).woken = 1;
            let mut root = run.root();
            let job = root.spawn_job(0, Vec::new(), 1, (0, Span::default()), None);
            run.begin_work();
            root.publish();
            let woke = taken.recv_timeout(std::time::Duration::from_secs(10));
            run.close();
            assert!(sleeper.join().unwrap());
            assert!(woke.is_ok(), "the thread slept while a job was queued");
            drop(root);
            drop(job);
        });
        drop(starts);
    }

    #[test]
    fn the_poller_starts_a_thread_when_none_sleeps_and_none_after_the_run_took_that_back() {
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 4);
        let started = Mutex::new(Vec::new());
        let start = note_starts(&started);
        // SAFETY: `starts` is dropped before `start` and `started`.
        let starts = unsafe { run.starts_threads(&start) };
        run.open_pool();
        set(&run.queues[0], 1, 0);
        let mut left = LeftReady::new(&run.queues, &run.sleepers, 0);
        assert!(left.look(STALLED));
        assert_eq!(*lock(&started), [1]);
        drop(starts);
        assert!(left.look(2 * STALLED));
        assert_eq!(*lock(&started), [1]);
        assert_eq!(run.sleepers.absent.load(Ordering::SeqCst), 2);
        set(&run.queues[0], 0, 0);
    }

    #[test]
    fn a_long_turn_among_short_ones_changes_the_measure_for_a_moment_only() {
        let sleepers = Sleepers::default();
        assert!(!sleepers.turns_are_short(), "not known yet");
        sleepers.measured(LONG_TURN / 10);
        assert!(sleepers.turns_are_short());
        sleepers.measured(1000 * LONG_TURN);
        assert!(!sleepers.turns_are_short());
        sleepers.measured(LONG_TURN / 10);
        assert!(sleepers.turns_are_short());
        for _ in 0..3 {
            sleepers.measured(2 * LONG_TURN);
        }
        assert!(!sleepers.turns_are_short());
    }

    #[test]
    fn a_flight_is_abandoned_before_its_child_process_is_killed() {
        let flight = Flight {
            sleeps: false,
            task_tree: TaskTree::root(),
            cancel_ready: true,
            state: Mutex::new(FlightState::Running),
            cancel: Cancel::default(),
            // Read only in `Parked`, which this flight never is.
            run: NonNull::dangling(),
            slot: AtomicUsize::new(0),
        };
        std::thread::scope(|scope| {
            // While this thread holds the state, the flight cannot be abandoned, so its
            // child must live.
            let state = lock(&flight.state);
            let stop = scope.spawn(|| assert!(flight.abandon().is_none()));
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert!(!flight.cancel.is_stopped());
            drop(state);
            stop.join().unwrap();
        });
        assert!(flight.cancel.is_stopped());
        flight.end(Ok(Ok(Value::Unit)));
        assert!(
            flight.take().is_none(),
            "the end of the killed call is dropped"
        );
    }

    #[test]
    #[should_panic(
        expected = "the entry gave back 7 steps and had taken 5 that it had not given back"
    )]
    fn a_task_that_gives_back_more_steps_than_it_took_stops_the_run_with_both_numbers() {
        let mut host = Quiet;
        let run = Run::new(&mut host, Some(5), 1);
        let mut here = run.root();
        let mut counted = Counted::entry(&mut here);
        assert_eq!(counted.take_steps(), Ok(5));
        counted.give_back(7);
    }

    /// A host that records, so that the run keeps what the record of a stop needs.
    struct Records;

    impl Host for Records {
        fn effect(&mut self, _: &TaskId, _: &str, _: &[Value]) -> Result<Value, String> {
            Ok(Value::Unit)
        }

        fn orders_channels(&self) -> bool {
            true
        }

        fn counts(&self) -> Counting {
            Counting::Records
        }
    }

    #[test]
    fn each_call_that_a_stopping_run_does_not_start_marks_its_task_as_at_a_call() {
        // An effect, a channel operation, and a `select` are the three calls that
        // `Here` refuses for a stop (`Here::refuse`). A `receive_within` passes the
        // test of the effect and can then be refused as a channel operation, when the
        // stop comes between the two: the mark does not depend on which of them
        // refused, or on the text of its error.
        let refused = |call: &dyn Fn(&mut Counted<'_, '_, '_>, &Channel) -> bool| {
            let mut host = Records;
            let run = Run::new(&mut host, None, 1);
            let mut here = run.root();
            let mut counted = Counted::entry(&mut here);
            let c = Channel::new(
                crate::channel::ChannelId {
                    maker: TaskId::root(),
                    k: 1,
                },
                1,
            );
            assert_eq!(counted.levels[0].refused, None);
            run.stop_by(ROOT);
            assert!(call(&mut counted, &c), "the stopping run refuses the call");
            let at = counted.levels[0].refused;
            drop(counted);
            drop(here);
            at
        };
        let effect = refused(&|fx, _| fx.effect("print", &[Value::text("x")], &mut || 0).is_err());
        assert_eq!(effect, Some(crate::host::AT_CALL));
        let channel = refused(&|fx, c| matches!(fx.channel(c, Op::Receive), Tried::Failed(_)));
        assert_eq!(channel, Some(crate::host::AT_CALL));
        let select = refused(&|fx, _| {
            let at = (0, &[][..]);
            fx.select(&mut [], Last::Otherwise, at, &mut || 0).is_err()
        });
        assert_eq!(select, Some(crate::host::AT_CALL));
        // A call that fails another way marks nothing: a run that is not stopping.
        let mut host = Records;
        let run = Run::new(&mut host, None, 1);
        let mut here = run.root();
        let mut counted = Counted::entry(&mut here);
        let c = Channel::new(
            crate::channel::ChannelId {
                maker: TaskId::root(),
                k: 1,
            },
            1,
        );
        assert!(matches!(counted.channel(&c, Op::Close), Tried::Done(_)));
        assert!(matches!(counted.channel(&c, Op::Close), Tried::Failed(_)));
        assert_eq!(counted.levels[0].refused, None);
    }

    #[test]
    fn a_task_with_no_stack_run_fails_at_a_call_that_never_ends_and_does_not_count_as_waiting() {
        // A task runs with no stack run when the system gave no stack for it, and the
        // `Here` of a unit test has none. Such a task cannot wait: a call that never
        // ends fails, and the run does not count it among the tasks that wait for its
        // end (`Run::never`), or it would stop as a trace that ended with every task
        // waiting while this task goes on with its error.
        let mut host = NoLine;
        let run = Run::new(&mut host, None, 1);
        let mut here = run.root();
        let mut counted = Counted::entry(&mut here);
        let never = || run.never.load(Ordering::SeqCst);
        let failed = counted.effect("read_line", &[], &mut || 0);
        assert_eq!(failed, Err(NO_STACK.to_string()));
        assert_eq!(never(), 0);
        let c = Channel::new(
            crate::channel::ChannelId {
                maker: TaskId::root(),
                k: 1,
            },
            1,
        );
        for op in [Op::Send(Value::Int(1)), Op::Receive, Op::Close] {
            let Tried::Waits(pending) = counted.channel(&c, op) else {
                panic!("an operation with no line waits");
            };
            assert_eq!(never(), 0);
            assert_eq!(counted.channel_wait(&c, pending), Err(NO_STACK.to_string()));
            assert_eq!(never(), 0);
        }
        drop(counted);
        drop(here);
    }

    #[test]
    fn an_id_is_written_as_its_numbers_joined_by_dots_and_read_back() {
        let id = TaskId::root().child(2).child(1);
        assert_eq!(id.to_string(), "2.1");
        assert_eq!(TaskId::parse("2.1"), Some(id));
        assert_eq!(TaskId::parse(""), Some(TaskId::root()));
        for bad in ["0", "1.", ".1", "a", "1.02", "-1", "+1", "1..2"] {
            assert_eq!(TaskId::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn spawns_number_each_task_among_its_parents_spawns_and_one_thread_queues_them_oldest_first() {
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 1);
        let mut here = run.root();
        let spawn = (0, Span::default());
        let a = here.spawn_job(0, vec![Value::text("a")], 1, spawn, None);
        let b = here.spawn_job(0, Vec::new(), 1, spawn, None);
        // A `wait` for task 2 runs its job nested in the entry; the job spawns task 2.1.
        let job = here
            .take_job(&b)
            .expect("the job of task 2 has not started");
        assert_eq!(job.id.id().to_string(), "2");
        here.enter_job(job.id);
        assert_eq!(here.id().to_string(), "2");
        let c = here.spawn_job(0, Vec::new(), 2, spawn, None);
        here.leave_job();
        assert!(here.id().is_root());
        here.finished(&b, Outcome::Done(Value::Unit));
        assert!(matches!(
            b.outcome().as_deref(),
            Some(Outcome::Done(Value::Unit))
        ));
        assert!(here.take_job(&b).is_none());
        // Tasks 1 and 2.1 are left on the queue, the oldest first.
        let first = here.next_queued().unwrap();
        assert_eq!(first.as_ptr(), a.as_ptr());
        let job = here.take_job(&first).unwrap();
        assert_eq!((job.id.id().to_string(), job.args.len()), ("1".into(), 1));
        let second = here.next_queued().unwrap();
        assert_eq!(second.as_ptr(), c.as_ptr());
        assert_eq!(here.take_job(&second).unwrap().id.id().to_string(), "2.1");
        assert!(here.next_queued().is_none());
        here.finished(&a, Outcome::Done(Value::Int(1)));
        here.finished(&c, Outcome::Done(Value::Int(2)));
        drop(here);
        assert!(!run.stopping() && !run.started());
    }

    #[test]
    fn a_task_takes_chunks_until_the_budget_is_gone_and_then_the_run_is_over_its_limit() {
        let mut host = Quiet;
        let run = Run::new(&mut host, Some(CHUNK + 10), 1);
        let mut here = run.root();
        assert_eq!(here.take_steps(), Ok(CHUNK));
        assert_eq!(here.take_steps(), Ok(10));
        here.give_back(3);
        assert_eq!(here.take_steps(), Ok(3));
        let over = format!("the program ran more than {} steps", CHUNK + 10);
        assert_eq!(here.take_steps(), Err(over));
        assert!(run.stopping());
        assert_eq!(run.counted(), CHUNK + 11);
        drop(here);
        assert_eq!(run.take_cause().0, Some(ROOT));
    }

    #[test]
    fn a_task_that_finds_the_budget_empty_waits_for_the_steps_another_task_gives_back() {
        let mut host = Quiet;
        let run = Run::new(&mut host, Some(100), 2);
        let other = run.job_here();
        assert_eq!(run.take(), 100);
        std::thread::scope(|s| {
            let waiter = s.spawn(|| run.take_steps(ROOT));
            while run.holders.waiting.load(Ordering::SeqCst) == 0 {
                std::thread::yield_now();
            }
            // The other task counted 40 of its 100 steps and gives back the rest.
            run.give_back(60);
            assert_eq!(waiter.join().unwrap(), Ok(60));
        });
        drop(other);
        assert!(!run.stopping());
        assert_eq!(run.counted(), 100);
    }

    #[test]
    fn a_task_that_gives_back_its_steps_and_stops_holding_while_another_waits_leaves_it_the_steps()
    {
        // The waiter found the budget empty; before it compares the counts, the other
        // task gives back 5 steps and stops holding, as a task that waits in a channel
        // operation does. The counts are then equal, and the steps are in the budget.
        let mut host = Quiet;
        let run = Run::new(&mut host, Some(10), 2);
        let other = run.job_here();
        std::mem::forget(other);
        assert_eq!(run.take(), 10);
        fn give_back_and_release(run: &Run<'_>) {
            *lock(&run.between_take_and_count) = None;
            run.give_back(5);
            run.release();
        }
        *lock(&run.between_take_and_count) = Some(give_back_and_release);
        assert_eq!(run.take_steps(ROOT), Ok(5));
        assert!(!run.over() && !run.stopping());
    }

    /// Plan 094: between the waiter's comparison of the counts and its last take, a
    /// task gave back steps and stopped holding (so the counts were equal), and another
    /// started to hold and took those steps. The waiter found the budget empty and took
    /// the run as over, though the other task held 5 steps nobody had counted.
    #[test]
    fn a_task_that_starts_to_hold_and_takes_the_steps_given_back_does_not_end_the_run() {
        let mut host = Quiet;
        let run = Run::new(&mut host, Some(10), 2);
        let other = run.job_here();
        std::mem::forget(other);
        assert_eq!(run.take(), 10);
        fn give_back_and_release(run: &Run<'_>) {
            *lock(&run.between_take_and_count) = None;
            run.give_back(5);
            run.release();
        }
        fn hold_and_take(run: &Run<'_>) {
            // A resumed task: it starts to hold, then takes the steps.
            run.holders.hold();
            assert_eq!(run.take(), 5);
            // Last, so the test's thread gives back only after the take.
            *lock(&run.between_count_and_take) = None;
        }
        *lock(&run.between_take_and_count) = Some(give_back_and_release);
        *lock(&run.between_count_and_take) = Some(hold_and_take);
        let run = &run;
        std::thread::scope(|s| {
            let waiter = s.spawn(|| run.take_steps(ROOT));
            // The resumed task holds the 5 steps while the waiter looks; then it counts
            // 2 of them, gives 3 back, and stops holding, as a task that waits does.
            while lock(&run.between_count_and_take).is_some() {
                std::thread::yield_now();
            }
            run.give_back(3);
            run.release();
            assert_eq!(waiter.join().unwrap(), Ok(3));
        });
        assert!(!run.over() && !run.stopping());
    }

    #[test]
    fn two_tasks_that_both_wait_for_steps_find_the_run_over_its_limit() {
        let mut host = Quiet;
        let run = Run::new(&mut host, Some(7), 2);
        let other = run.job_here();
        assert_eq!(run.take(), 7);
        let over = "the program ran more than 7 steps".to_string();
        let (run, token) = (&run, other.token());
        std::thread::scope(|s| {
            let a = s.spawn(|| run.take_steps(ROOT));
            let b = s.spawn(move || run.take_steps(token));
            assert_eq!(a.join().unwrap(), Err(over.clone()));
            assert_eq!(b.join().unwrap(), Err(over.clone()));
        });
        assert!(run.stopping());
        drop(other);
    }

    #[test]
    fn a_task_that_stops_holding_steps_lets_a_task_that_waits_for_steps_find_the_run_over() {
        let mut host = Quiet;
        let run = Run::new(&mut host, Some(5), 2);
        let other = run.job_here();
        assert_eq!(run.take(), 5);
        std::thread::scope(|s| {
            let waiter = s.spawn(|| run.take_steps(ROOT));
            while run.holders.waiting.load(Ordering::SeqCst) == 0 {
                std::thread::yield_now();
            }
            // The other task ends having counted all it took.
            drop(other);
            let over = "the program ran more than 5 steps".to_string();
            assert_eq!(waiter.join().unwrap(), Err(over));
        });
    }

    #[test]
    fn a_task_that_waits_for_a_task_that_waits_for_steps_holds_none_and_the_run_is_over() {
        // The deadlock this rules out: task B waits for task A, and A waits for steps that
        // B holds. A task that blocks in a `wait` gives its steps back first and holds
        // none, so A finds every holder waiting for steps and the run over its limit.
        let mut host = Quiet;
        let run = Run::new(&mut host, Some(9), 2);
        let mut root = run.root();
        let spawn = (0, Span::default());
        let a = root.spawn_job(0, Vec::new(), 1, spawn, None);
        root.publish();
        let taken = next_job(&run).unwrap();
        let _job = taken.take_job().unwrap();
        assert_eq!(run.take(), 9);
        std::thread::scope(|s| {
            // Task A runs on another thread, used its steps, and asks for more.
            let a_thread = s.spawn(|| {
                let mut h = run.job_here();
                let r = h.take_steps();
                drop(h);
                r
            });
            // Task B, the entry, gives back what it did not count and waits for A.
            root.give_back(0);
            let waited = root.wait_running(&a);
            let over = "the program ran more than 9 steps".to_string();
            assert_eq!(a_thread.join().unwrap(), Err(over));
            assert!(waited.is_err(), "the wait ends when the run stops");
        });
        assert!(run.over());
        drop(root);
    }

    #[test]
    fn a_queue_of_jobs_is_taken_by_threads_and_the_entry_waits_until_each_ran() {
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 4);
        let mut root = run.root_with(true);
        let tasks: Vec<Task> = (0..100)
            .map(|k| {
                let spawn = (0, Span::default());
                root.spawn_job(0, vec![Value::Int(k)], 1, spawn, None)
            })
            .collect();
        assert!(run.started());
        std::thread::scope(|s| {
            for _ in 0..3 {
                s.spawn(|| {
                    while let Some(task) = next_job(&run) {
                        if let Some(job) = task.take_job() {
                            run.finish(&task, Outcome::Done(job.args[0].clone()), 1);
                        }
                        run.work_ended(1);
                    }
                });
            }
            // The entry waits for half the tasks, taking the jobs that have not started.
            for t in &tasks[..50] {
                if let Some(job) = t.take_job() {
                    root.finished(t, Outcome::Done(job.args[0].clone()));
                }
                root.wait_running(t).unwrap();
            }
            while let Some(work) = run.next_work(0, true) {
                let Work::Job(task) = work else {
                    unreachable!("this test makes no stack run");
                };
                if let Some(job) = task.take_job() {
                    run.finish(&task, Outcome::Done(job.args[0].clone()), 0);
                }
                run.work_ended(0);
            }
            run.close();
        });
        for (k, t) in tasks.iter().enumerate() {
            assert!(
                matches!(t.outcome().as_deref(), Some(Outcome::Done(Value::Int(n))) if *n == k as i64)
            );
        }
        drop(root);
    }

    /// Plan 093: a step limit stopped the run while a job was on the queue. The thread
    /// that called the run (thread 0) slept, waiting for the run's end; the last thread
    /// that ran work stopped running while the job was still queued, so it woke nobody;
    /// then another thread, woken by the job's push, dropped the job as the run was
    /// stopping and went back to sleep. Nothing woke thread 0 again: every thread slept
    /// with no work, no stack run, and the run over. Here the push's wakeup is taken by
    /// that other thread: the job is put on the queue without one.
    #[test]
    fn the_thread_that_waits_for_the_end_is_woken_when_a_stop_drops_the_last_jobs() {
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 3);
        let mut root = run.root();
        let spawn = (0, Span::default());
        let left = root.spawn_job(0, Vec::new(), 1, spawn, None);
        // The entry's task runs on a thread that counts as running.
        run.begin_work();
        let run = &run;
        std::thread::scope(|s| {
            let (ended, end) = std::sync::mpsc::channel();
            let caller = s.spawn(move || {
                let r = run.next_work(0, true).is_none();
                let _ = ended.send(());
                r
            });
            while run.sleepers.idle.load(Ordering::SeqCst) == 0 {
                std::thread::yield_now();
            }
            run.stop_by(7);
            // The job, put on the queue by a push whose wakeup another thread took.
            {
                let mut p = lock(&run.pool);
                p.jobs.push_back(left.clone());
                run.jobs_len.store(p.jobs.len(), Ordering::Relaxed);
            }
            // The entry's task ends while the job is still queued.
            run.work_ended(0);
            // The other thread finds the job and drops it, as the run is stopping.
            let other = s.spawn(move || run.next_work(1, false).is_none());
            let woke = end.recv_timeout(std::time::Duration::from_secs(10)).is_ok();
            run.close();
            assert!(caller.join().unwrap());
            assert!(other.join().unwrap());
            assert!(
                woke,
                "the thread that waits for the end of the run was not woken"
            );
        });
        drop(root);
    }

    #[test]
    fn a_stopping_run_wakes_a_blocked_wait_and_drops_the_jobs_not_started() {
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 2);
        let mut root = run.root();
        let spawn = (0, Span::default());
        let left = root.spawn_job(0, vec![Value::text("left")], 1, spawn, None);
        let running = root.spawn_job(0, Vec::new(), 1, spawn, None);
        root.publish();
        // A thread took the newest job and runs it.
        let taken = next_job(&run).unwrap();
        let _job = taken.take_job().unwrap();
        // The waiter blocks, or finds the run stopping when it starts to wait.
        std::thread::scope(|s| {
            let waiter = s.spawn(|| {
                let mut h = run.job_here();
                h.wait_running(&running)
            });
            run.stop_by(7);
            assert!(waiter.join().unwrap().is_err());
        });
        run.close();
        assert!(next_job(&run).is_none());
        // The queue held the other task once; its job is still in the task.
        assert!(left.take_job().is_some());
        assert_eq!(run.take_cause().0, Some(7));
        drop(root);
    }

    #[test]
    fn the_end_of_a_stopped_run_frees_a_job_whose_task_is_in_a_channel_the_job_takes() {
        use crate::channel::{Attempt, Channel, ChannelId, Op, Turn};
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 2);
        let mut root = run.root();
        let spawn = (0, Span::default());
        let id = ChannelId {
            maker: TaskId::root(),
            k: 1,
        };
        let c = Channel::new(id, 1);
        let task = root.spawn_job(0, vec![Value::handle(c.clone())], 1, spawn, None);
        let (sent, woken) = c.attempt(Op::Send(Value::handle(task.clone())), Turn::Any, false);
        assert!(matches!(sent, Attempt::Done(_)) && woken.0.is_null());
        root.publish();
        run.stop_by(7);
        run.close();
        // A thread finds the run stopping and takes the task off the queue.
        assert!(next_job(&run).is_none());
        // The channel holds the task, and the run holds it until it ends.
        assert_eq!(task.count(), 3);
        drop(task);
        // The job holds the channel.
        assert_eq!(c.count(), 2);
        run.drop_jobs_left();
        // The channel is freed with this handle, and the task with the channel: Miri
        // reports memory that is left.
        assert_eq!(c.count(), 1);
        assert_eq!(run.take_cause().0, Some(7));
        drop(root);
    }

    /// What a test does before an arm is tried, with the arm's number.
    type BeforeArm = Box<dyn FnMut(usize)>;

    thread_local! {
        /// What a test does on this thread before `Here::poll` tries each arm, with the
        /// arm's number: what another thread could do between two arms.
        static BEFORE_ARM: std::cell::RefCell<Option<BeforeArm>> =
            const { std::cell::RefCell::new(None) };
    }

    pub(super) fn before_arm(arm: usize) {
        let hook = BEFORE_ARM.with(|h| h.borrow_mut().take());
        if let Some(mut hook) = hook {
            hook(arm);
            BEFORE_ARM.with(|h| *h.borrow_mut() = Some(hook));
        }
    }

    #[test]
    fn an_arm_with_the_channel_and_the_operation_of_an_earlier_arm_is_never_taken() {
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 2);
        let home = StackRun::home();
        let mut here = run.root();
        here.on_stack_run(Some(home.leave()));
        // Two `receive` arms on one channel, which gets a value after the first arm
        // was tried and before the second is.
        let c = channel_of(1, 1);
        let mut arms = vec![
            SelectArm::Receive(crate::vm::as_channel(&c)),
            SelectArm::Receive(crate::vm::as_channel(&c)),
        ];
        let sent = c.clone();
        BEFORE_ARM.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |arm| {
                if arm == 1 {
                    assert!(matches!(send(&sent, 5).0, Attempt::Done(_)));
                }
            }))
        });
        let first = here.poll(&mut arms, &mut || 0).unwrap();
        BEFORE_ARM.with(|h| *h.borrow_mut() = None);
        assert!(first.is_none(), "the second arm took the value");
        let again = here
            .poll(&mut arms, &mut || 0)
            .unwrap()
            .expect("the value is there");
        assert_eq!((again.arm, again.received), (0, Some(Value::Int(5))));
        drop(arms);
        // Two `send` arms with different values on a full channel, which gets room
        // between the two arms.
        let d = channel_of(2, 1);
        assert!(matches!(send(&d, 0).0, Attempt::Done(_)));
        let mut arms = vec![
            SelectArm::Send(crate::vm::as_channel(&d), Some(Value::Int(1))),
            SelectArm::Send(crate::vm::as_channel(&d), Some(Value::Int(2))),
        ];
        let taken = d.clone();
        BEFORE_ARM.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |arm| {
                if arm == 1 {
                    let (got, _) =
                        crate::vm::as_channel(&taken).attempt(Op::Receive, Turn::Any, false);
                    assert!(matches!(got, Attempt::Done(_)));
                }
            }))
        });
        let first = here.poll(&mut arms, &mut || 0).unwrap();
        BEFORE_ARM.with(|h| *h.borrow_mut() = None);
        assert!(first.is_none(), "the second arm sent its value");
        let again = here
            .poll(&mut arms, &mut || 0)
            .unwrap()
            .expect("there is room");
        assert_eq!(again.arm, 0);
        let (got, _) = crate::vm::as_channel(&d).attempt(Op::Receive, Turn::Any, false);
        let Attempt::Done(done) = got else {
            panic!("the channel has the value of the first arm");
        };
        assert_eq!(done.received, Some(Value::Int(1)));
        drop(arms);
        drop(here);
    }

    /// The tests of a `select` that waits read `ARMS_LINKED`, which the whole process
    /// shares: one at a time.
    static SELECTS: Mutex<()> = Mutex::new(());

    fn channel_of(k: u32, capacity: usize) -> Value {
        let id = ChannelId {
            maker: TaskId::root(),
            k,
        };
        Value::handle(Channel::new(id, capacity))
    }

    /// A task whose job a thread took: it has a list of waiters.
    fn started_task(here: &mut Here) -> Value {
        let t = here.spawn_job(0, Vec::new(), 1, (0, Span::default()), None);
        assert!(here.take_job(&t).is_some());
        Value::handle(t)
    }

    /// The stack run a thread wakes for `node`, which an operation of a channel gave it
    /// alone, as `Run::wake_list` finds it: the node of an arm stands for the stack run of
    /// its select, and for none when another event claimed the select.
    fn woken_run(node: *mut WaitNode) -> *mut WaitNode {
        // SAFETY: the test holds the node, which the operation took out of its list.
        unsafe {
            if node.is_null() || !WaitNode::is_arm(node) {
                return node;
            }
            claim_arm(node).map_or(std::ptr::null_mut(), |run| run.0.as_ptr().cast())
        }
    }

    /// A `send` of `v` on `c`: how it went, and the stack run it wakes.
    fn send(c: &Value, v: i64) -> (Attempt, *mut WaitNode) {
        let (a, w) = crate::vm::as_channel(c).attempt(Op::Send(Value::Int(v)), Turn::Any, false);
        (a, woken_run(w.0))
    }

    /// A `select` over a `receive` on `a`, a `send` on `b`, and a `wait` for `t`.
    fn three_arms<'a>(a: &'a Value, b: &'a Value, t: &'a Value) -> Vec<SelectArm<'a>> {
        vec![
            SelectArm::Receive(crate::vm::as_channel(a)),
            SelectArm::Send(crate::vm::as_channel(b), Some(Value::Int(7))),
            SelectArm::Wait(crate::vm::as_task(t)),
        ]
    }

    #[test]
    fn the_first_event_claims_a_select_that_waits_and_the_others_find_it_claimed() {
        let _one = lock(&SELECTS);
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 2);
        let home = StackRun::home();
        let mut here = run.root();
        here.on_stack_run(Some(home.leave()));
        let (a, b) = (channel_of(1, 1), channel_of(2, 1));
        let t = started_task(&mut here);
        // `b` is full: a send waits.
        assert!(matches!(send(&b, 1).0, Attempt::Done(_)));
        let arms = three_arms(&a, &b, &t);
        let sel = Selecting::new(home.leave(), &run, arms.len());
        assert!(Selecting::link(&sel, &arms).0, "no arm can go on: it waits");
        assert_eq!(select_arms_linked(), 3);
        let (ca, cb) = (crate::vm::as_channel(&a), crate::vm::as_channel(&b));
        assert_eq!((ca.waiters(), cb.waiters()), (1, 1));
        // A send on `a` claims the select: the stack run to wake is the select's.
        let owner: *mut WaitNode = home.leave().0.as_ptr().cast();
        assert_eq!(send(&a, 5).1, owner);
        assert_eq!((select_arms_linked(), ca.waiters()), (2, 0));
        // A receive on `b` makes room and takes the select's node out: claimed already.
        let (got, woken) = cb.attempt(Op::Receive, Turn::Any, false);
        assert!(matches!(got, Attempt::Done(_)) && woken_run(woken.0).is_null());
        assert_eq!((select_arms_linked(), cb.waiters()), (1, 0));
        // The task finishes: its list holds the select's node, claimed already.
        let task = crate::vm::as_task(&t);
        let waiters = task.finish(Outcome::Done(Value::Unit));
        assert!(!waiters.is_null());
        run.wake_waiters(0, waiters);
        assert_eq!(select_arms_linked(), 0);
        assert!(
            run.queues[0].pop().is_none(),
            "no stack run went on a queue"
        );
        // The task that selected takes its nodes out: none is left, and nobody is woken
        // for `a`, whose value no receiver waits for.
        here.unregister(&sel, &arms);
        assert_eq!(select_arms_linked(), 0);
        assert_eq!(Arc::strong_count(&sel), 1);
        drop(arms);
        drop(here);
    }

    #[test]
    fn a_select_takes_its_nodes_out_of_every_list_and_passes_a_wakeup_on() {
        let _one = lock(&SELECTS);
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 2);
        let home = StackRun::home();
        let mut here = run.root();
        here.on_stack_run(Some(home.leave()));
        let (a, b) = (channel_of(1, 1), channel_of(2, 1));
        let t = started_task(&mut here);
        assert!(matches!(send(&b, 1).0, Attempt::Done(_)));
        // Another task waits for `t`, and another sender waits on `b` behind the select.
        let mut other = Box::new(WaitNode::default());
        let waiter: *mut WaitNode = &mut *other;
        let mut sender = Box::new(WaitNode::default());
        let behind: *mut WaitNode = &mut *sender;
        let task = crate::vm::as_task(&t);
        // SAFETY: the nodes live to the end of the test, each in one list.
        unsafe { assert!(task.push_waiter(waiter)) };
        let arms = three_arms(&a, &b, &t);
        let sel = Selecting::new(home.leave(), &run, arms.len());
        assert!(Selecting::link(&sel, &arms).0);
        let cb = crate::vm::as_channel(&b);
        // SAFETY: as above.
        unsafe { assert!(cb.park(behind, Kind::Send, Turn::Any).0) };
        // A task that runs takes the value out of `b`: the place wakes the select, whose
        // node was first, and the sender behind it stays.
        let owner: *mut WaitNode = home.leave().0.as_ptr().cast();
        let (_, woken) = cb.attempt(Op::Receive, Turn::Any, false);
        assert_eq!(woken_run(woken.0), owner);
        assert_eq!(cb.waiters(), 1);
        // The select takes another arm and does not send: the place in `b` goes to the
        // sender behind it.
        assert!(!cb.remove_arm(sel.arms[1].node(), Kind::Send));
        assert_eq!(cb.pass_on(Kind::Send).0, behind);
        assert_eq!(cb.waiters(), 0);
        // The node of the `send` arm is the one an operation took out; the select's
        // other nodes were in their lists, and it owes nobody a wakeup for them.
        assert_eq!(here.unregister(&sel, &arms), [1]);
        assert_eq!(select_arms_linked(), 0);
        assert_eq!(Arc::strong_count(&sel), 1);
        // The other waiter is in the task's list still.
        assert_eq!(task.take_waiters(), waiter);
        drop(arms);
        drop(here);
        drop((other, sender));
    }

    #[test]
    fn the_timer_of_a_receive_within_wakes_its_stack_run_through_the_node_in_the_list() {
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 2);
        let home = StackRun::home();
        let leave = home.leave();
        let a = channel_of(1, 1);
        let ca = crate::vm::as_channel(&a);
        let node: *mut WaitNode = leave.0.as_ptr().cast();
        let timer = poller::TimerId::for_test(3, 7);
        let other = poller::TimerId::for_test(3, 8);
        leave.set_timed(Some((timer, &run)));
        // As a task that waits in a `receive_within` counts (`SOCKET`).
        run.running.fetch_add(SOCKET, Ordering::AcqRel);
        // SAFETY: the node of the home run, in no list, which lives to the end.
        unsafe { assert!(ca.park(node, Kind::Receive, Turn::Any).0) };
        // The timer has the node's address only. Another timer's end leaves the node.
        ca.expires().expired(other, node.addr(), 0);
        assert_eq!(ca.waiters(), 1);
        assert!(run.queues[0].pop().is_none());
        // An address that is no node of the list is compared and never read.
        ca.expires().expired(timer, node.addr() + 8, 0);
        assert_eq!(ca.waiters(), 1);
        ca.expires().expired(timer, node.addr(), 0);
        assert_eq!(ca.waiters(), 0);
        let woken = run.queues[0].pop().expect("the stack run is on its queue");
        assert_eq!(woken.0, leave.0);
        assert_eq!(run.running.load(Ordering::Acquire), 1);
        assert!(leave.take_timed_out());
        leave.set_timed(None);
        // The count of the queue's place, which the thread that resumes it would hold.
        run.running.fetch_sub(1, Ordering::AcqRel);
    }

    #[test]
    fn a_late_timer_of_a_receive_within_leaves_the_arm_of_a_select_at_its_address() {
        let _one = lock(&SELECTS);
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 2);
        let home = StackRun::home();
        let mut here = run.root();
        here.on_stack_run(Some(home.leave()));
        let (a, b) = (channel_of(1, 1), channel_of(2, 1));
        let t = started_task(&mut here);
        assert!(matches!(send(&b, 1).0, Attempt::Done(_)));
        let arms = three_arms(&a, &b, &t);
        let sel = Selecting::new(home.leave(), &run, arms.len());
        assert!(Selecting::link(&sel, &arms).0);
        let ca = crate::vm::as_channel(&a);
        assert_eq!(ca.waiters(), 1);
        // The timer of a `receive_within` on `a` that ended long ago, whose stack run's
        // node had the address the select's arm has now.
        let node = sel.arms[0].node();
        let timer = poller::TimerId::for_test(3, 7);
        // SAFETY: the node is in the list of `a`, and nothing changes it meanwhile.
        assert!(!unsafe { waits_with(node, timer) });
        ca.expires().expired(timer, node.addr(), 0);
        assert_eq!(ca.waiters(), 1, "the arm is still in the list");
        assert!(run.queues[0].pop().is_none(), "nobody was woken");
        assert_eq!(sel.state.load(Ordering::Acquire), ARMED);
        here.unregister(&sel, &arms);
        assert_eq!(select_arms_linked(), 0);
        assert_eq!(Arc::strong_count(&sel), 1);
        drop(arms);
        drop(here);
    }

    /// Where the hook of a test leaves the select it made.
    type Slot = std::cell::RefCell<Option<Arc<Selecting>>>;

    /// The node of the `wait` arm `arm` of `sel`, as the task's list holds it.
    fn watch_node(sel: &Selecting, arm: usize) -> *mut WaitNode {
        sel.watch[arm].load(Ordering::Acquire).cast()
    }

    #[test]
    fn a_push_that_read_the_list_before_a_select_left_it_links_to_a_node_that_lives() {
        let _one = lock(&SELECTS);
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 2);
        let home = StackRun::home();
        let mut here = run.root();
        here.on_stack_run(Some(home.leave()));
        let t = started_task(&mut here);
        let task = crate::vm::as_task(&t);
        let arms = vec![SelectArm::Wait(crate::vm::as_task(&t))];
        let rounds = if cfg!(miri) { 40 } else { 200 };
        let mut same_address = 0;
        for round in 0..rounds {
            // A select waits for the task: its node is the head of the task's list.
            let first = Selecting::new(home.leave(), &run, 1);
            assert!(Selecting::link(&first, &arms).0, "round {round}");
            let was = watch_node(&first, 0).addr();
            // Another waiter starts its push and reads the head. Before its exchange,
            // the select leaves the list and is freed, and a new select waits for the
            // task, with a node that may be at the address the first one's had.
            let mut other = Box::new(WaitNode::default());
            let waiter: *mut WaitNode = &mut *other;
            let second: std::rc::Rc<Slot> = std::rc::Rc::default();
            let between: Box<dyn FnOnce() + '_> = {
                let second = second.clone();
                let (here, arms, run, leave) = (&mut here, &arms, &run, home.leave());
                Box::new(move || {
                    assert!(here.unregister(&first, arms).is_empty());
                    assert_eq!(Arc::strong_count(&first), 1);
                    drop(first);
                    let next = Selecting::new(leave, run, 1);
                    assert!(Selecting::link(&next, arms).0);
                    *second.borrow_mut() = Some(next);
                })
            };
            // SAFETY: the hook runs inside `push_waiter` below, in this scope, once.
            let between: Box<dyn FnOnce()> = unsafe { std::mem::transmute(between) };
            crate::value::push_hook::set(between);
            // SAFETY: the node lives to the end of the round and is in no list.
            unsafe { assert!(task.push_waiter(waiter)) };
            let second = second.borrow_mut().take().expect("the hook ran");
            let now = watch_node(&second, 0);
            same_address += usize::from(now.addr() == was);
            // The list is the waiter, then the node of the select that waits now: a
            // thread that takes it reads each node.
            let head = task.take_waiters();
            assert_eq!(head, waiter);
            // SAFETY: this thread took the list and holds its nodes.
            let next = unsafe { WaitNode::next(head) };
            assert_eq!(next.addr(), now.addr());
            // SAFETY: as above: a node of the list this thread took.
            unsafe {
                assert!(WaitNode::is_arm(next));
                assert!(WaitNode::next(next).is_null());
                assert!(!WaitNode::is_arm(head));
                // The select's node goes back, and the select takes it out itself.
                assert!(task.push_waiter(next));
            }
            assert!(here.unregister(&second, &arms).is_empty());
            assert_eq!(select_arms_linked(), 0);
            assert_eq!(Arc::strong_count(&second), 1);
            drop(other);
        }
        assert!(
            same_address > 0,
            "no round had a node at the address of the one before"
        );
        drop(arms);
        drop(here);
    }

    #[test]
    fn an_event_that_comes_while_a_select_is_parked_puts_it_on_a_queue_once() {
        let _one = lock(&SELECTS);
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 2);
        let home = StackRun::home();
        let mut here = run.root();
        here.on_stack_run(Some(home.leave()));
        let (a, b) = (channel_of(1, 1), channel_of(2, 1));
        let t = started_task(&mut here);
        assert!(matches!(send(&b, 1).0, Attempt::Done(_)));
        let arms = three_arms(&a, &b, &t);
        // The time ends before the nodes are linked: nobody is woken, and the thread
        // that parks the select finds it claimed.
        let sel = Selecting::new(home.leave(), &run, arms.len());
        assert!(!sel.fire(), "a select that is being parked is not claimed");
        assert!(
            !Selecting::link(&sel, &arms).0,
            "it goes on a queue at once"
        );
        assert_eq!(select_arms_linked(), 3);
        here.unregister(&sel, &arms);
        assert_eq!(select_arms_linked(), 0);
        // An arm that can go on as its node is linked: the nodes after it are not linked.
        assert!(matches!(send(&a, 5).0, Attempt::Done(_)));
        let sel = Selecting::new(home.leave(), &run, arms.len());
        assert!(!Selecting::link(&sel, &arms).0);
        assert_eq!(select_arms_linked(), 0);
        here.unregister(&sel, &arms);
        assert_eq!(Arc::strong_count(&sel), 1);
        drop(arms);
        drop(here);
    }

    #[test]
    fn of_two_threads_whose_sends_reach_a_select_at_once_one_claims_it() {
        let _one = lock(&SELECTS);
        let rounds = if cfg!(miri) { 20 } else { 2_000 };
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 2);
        let home = StackRun::home();
        let mut here = run.root();
        here.on_stack_run(Some(home.leave()));
        let (a, b) = (channel_of(1, 4), channel_of(2, 4));
        let owner = home.leave().0.as_ptr() as usize;
        for round in 0..rounds {
            let arms = vec![
                SelectArm::Receive(crate::vm::as_channel(&a)),
                SelectArm::Receive(crate::vm::as_channel(&b)),
            ];
            let sel = Selecting::new(home.leave(), &run, arms.len());
            assert!(Selecting::link(&sel, &arms).0);
            let claims: usize = std::thread::scope(|s| {
                let threads: Vec<_> = [&a, &b]
                    .into_iter()
                    .map(|c| s.spawn(move || (send(c, 1).1 as usize == owner) as usize))
                    .collect();
                threads.into_iter().map(|t| t.join().unwrap()).sum()
            });
            assert_eq!(claims, 1, "round {round}");
            here.unregister(&sel, &arms);
            assert_eq!(select_arms_linked(), 0, "round {round}");
            assert_eq!(Arc::strong_count(&sel), 1);
            for c in [&a, &b] {
                let (got, _) = crate::vm::as_channel(c).attempt(Op::Receive, Turn::Any, false);
                assert!(matches!(got, Attempt::Done(_)));
            }
        }
        drop(here);
    }

    fn test_tree_child(parent: &TaskTree, k: u32) -> TaskTree {
        let job = Job {
            func: 0,
            args: Vec::new(),
            id: JobId {
                parent: parent.id(),
                k,
                tree: None,
            },
            depth: 1,
            spawn: (0, Span::default()),
            code: None,
        };
        TaskTree::of(Task::pending_in_tree(job, parent.clone().into_task(), k))
    }

    #[test]
    fn cancellation_uses_the_parked_channel_without_an_extra_reference_or_double_wake() {
        for kind in [Kind::Receive, Kind::Send] {
            for peer_won in [false, true] {
                let mut host = Quiet;
                let run = Run::new(&mut host, None, 2);
                let home = StackRun::home();
                let ptr = home.leave().0;
                let value = channel_of(1, 0);
                let chan = crate::vm::as_channel(&value);
                let wait = Wait::Channel {
                    chan: (*chan).clone(),
                    kind,
                    turn: Turn::Any,
                };
                // SAFETY: the test owns the home run and has not linked it yet.
                unsafe { (*ptr.as_ptr()).waits = Some(wait) };
                assert!(run.park(RunPtr(ptr), 0, false).is_none());
                assert_eq!(chan.waiters(), 1);
                let refs = chan.count();
                // Simulate a peer taking the node before cancellation
                // acquires the worker lock but before the task resumes.
                if peer_won {
                    assert!(chan.remove(ptr.as_ptr().cast()));
                }
                let mut wakes = Vec::new();
                lock(&run.queues[0].parked).drain_cancelled(&TaskTree::root(), |addr, wait| {
                    run.unlink_parked_locked(addr, 0, wait, &mut wakes);
                });
                assert_eq!(chan.waiters(), 0);
                // SAFETY: the node is unlinked and unregistered. The test
                // holds it and no thread can resume it.
                unsafe { (*ptr.as_ptr()).waits = None };
                assert_eq!(refs, 2);
                assert_eq!(chan.count(), 1);
                if peer_won {
                    assert!(wakes.is_empty());
                } else {
                    assert!(matches!(wakes.as_slice(), [WakeAction::Ready(0, r)] if r.0 == ptr));
                }
            }
        }
    }

    #[test]
    fn cancellation_checks_both_the_inline_wait_and_the_map() {
        let root = TaskTree::root();
        let group = test_tree_child(&root, 1);
        let sibling = test_tree_child(&root, 2);
        let wait = |task_tree, cancel_ready| ParkedEntry {
            task_tree,
            cancel_ready,
            kind: ParkedKind::Cancel,
        };
        let mut parked = Parked::default();
        parked.insert(1, wait(group.clone(), true));
        parked.insert(2, wait(test_tree_child(&group, 1), true));
        parked.insert(3, wait(group.clone(), false));
        parked.insert(4, wait(sibling.clone(), true));
        let mut removed = Vec::new();
        parked.drain_cancelled(&group, |addr, _| removed.push(addr));
        removed.sort_unstable();
        assert_eq!(removed, [1, 2]);
        // A normal wake can follow cancellation. Reuse the inline slot
        // while the replay wait and the sibling remain in the map.
        parked.remove(1);
        parked.insert(1, wait(sibling.clone(), true));
        removed.clear();
        parked.drain_cancelled(&sibling, |addr, _| removed.push(addr));
        removed.sort_unstable();
        assert_eq!(removed, [1, 4]);
        assert!(parked.more.contains_key(&3));
        parked.remove(3);
        assert!(parked.first.is_none() && parked.more.is_empty());
    }

    #[test]
    fn task_tree_subtree_liveness_and_cancellation_propagate() {
        let root = TaskTree::root();
        let a = test_tree_child(&root, 1);
        let b = test_tree_child(&root, 2);
        let a1 = test_tree_child(&a, 1);
        let a1_1 = test_tree_child(&a1, 1);
        let a2 = test_tree_child(&a, 2);

        assert!(root.contains(&a));
        assert!(a.contains(&a));
        assert!(a.contains(&a1));
        assert!(a.contains(&a1_1));
        assert!(a.contains(&a2));
        assert!(!a.contains(&b));
        assert!(!a1.contains(&a));
        assert!(!a1.contains(&a2));
        assert_eq!(a1_1.id().to_string(), "1.1.1");

        // Each node tracks live count for itself + live direct children.
        assert_eq!(a.live(), 3); // a + a1 + a2
        assert_eq!(a1.live(), 2); // a1 + a1_1
        assert_eq!(a1_1.live(), 1);
        assert_eq!(a2.live(), 1);
        assert_eq!(b.live(), 1);

        // Marking `a` cancelled marks all descendants, not `root` or `b`.
        a.mark_cancelled();
        assert!(!root.is_cancelled());
        assert!(!b.is_cancelled());
        assert!(a.is_cancelled());
        assert!(a1.is_cancelled());
        assert!(a1_1.is_cancelled());
        assert!(a2.is_cancelled());

        // Parent finishes first while children still run: `a.live()` stays > 0.
        assert!(a.release_live().is_empty());
        assert_eq!(a.live(), 2);
        assert!(a1.release_live().is_empty());
        assert_eq!(a1.live(), 1);

        // Grandchild finishes: `a1` hits 0 and cascades to `a` (which still has `a2`).
        let ended = a1_1.release_live();
        assert_eq!(ended, vec![a1_1.clone(), a1.clone()]);
        assert_eq!(a1.live(), 0);
        assert_eq!(a.live(), 1);

        // Last child finishes: `a2` and `a` both reach 0.
        let ended = a2.release_live();
        assert_eq!(ended, vec![a2.clone(), a.clone()]);
        assert_eq!(a.live(), 0);

        // Sibling `b` is unaffected.
        assert_eq!(b.live(), 1);
        assert_eq!(b.release_live(), vec![b.clone()]);
        assert_eq!(b.live(), 0);
    }

    #[test]
    fn concurrent_release_live_reaches_zero_exactly_once() {
        let rounds = if cfg!(miri) { 10 } else { 200 };
        for _ in 0..rounds {
            let root = TaskTree::root();
            let parent = test_tree_child(&root, 1);
            let children: Vec<TaskTree> = (1..=4).map(|k| test_tree_child(&parent, k)).collect();
            let p_ref = parent.clone();
            let hits: usize = std::thread::scope(|s| {
                let mut handles = Vec::new();
                handles.push(
                    s.spawn(move || p_ref.release_live().iter().filter(|x| *x == &p_ref).count()),
                );
                for c in children {
                    let p_check = parent.clone();
                    handles.push(
                        s.spawn(move || c.release_live().iter().filter(|x| *x == &p_check).count()),
                    );
                }
                handles.into_iter().map(|h| h.join().unwrap()).sum()
            });
            assert_eq!(parent.live(), 0);
            assert_eq!(hits, 1);
        }
    }
}

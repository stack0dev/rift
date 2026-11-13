//! What a run shares between its tasks, and what each task of a run keeps on its thread.
//!
//! A run has one `Run`: its host behind one lock, its budget of steps, and, on more than
//! one thread, the queue of tasks that have not started and the threads that run them.
//! Each thread that runs a task has a `Here`, which the interpreters and machine code
//! reach through `Effects`: the effects of the task, the id of the task that runs, the
//! steps it takes from the budget, and the tasks it spawns and waits for.
//!
//! Every task has an id (`TaskId`): the entry's is empty, and the `k`-th spawn made by a
//! task with id `p` has id `p.k` (`1`, `2`, `2.1`). Ids depend only on the program. On one
//! thread a task runs to its end at its `spawn`, nested in the task that spawned it, so a
//! `Here` keeps the ids of the nested tasks that run, innermost last.
//!
//! On more than one thread (`Run::tasks` above 1), a `spawn` puts a `Job` in a task that
//! has not finished and on the queue (`Effects::spawn_job`). A thread of the pool takes
//! it and runs it as a run of its own. A `wait` for a task that has not started takes
//! its job and runs it on the waiting thread; a `wait` for a task that runs on another
//! thread blocks (`Effects::wait_running`) until the task finishes or the run stops.
//!
//! Steps: the run has one budget, held in an atomic. A task takes steps from it in chunks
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
//! not even the entry's: on one thread every task spawned before the error ran to its end
//! first, so here every job spawned runs to its end too. One flag says so (`Run::stopping`). A task sees it when it takes steps, before each
//! effect, and when it would block in a `wait`, and stops there through its own stop
//! path. Jobs not started are dropped with their arguments. The first task that made the
//! run stop is its cause (`Cause`): its error, or its panic, is the run's.

use std::any::Any;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering, fence};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use crate::check::SymbolId;
use crate::host::Host;
use crate::span::Span;
use crate::tir::run::View;
use crate::value::{Outcome, Task, Value};
use crate::vm::Trap;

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

    /// The id of the `k`-th spawn of this task.
    pub fn child(&self, k: u32) -> TaskId {
        let depth = self.0.as_ref().map_or(0, |n| n.depth) + 1;
        TaskId(Some(Arc::new(IdNode {
            parent: self.clone(),
            k,
            depth,
        })))
    }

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

/// The call of a task that has not started, on a run with more than one thread: what a
/// thread needs to run it. Everything in it is owned: a `spawn` takes its arguments.
#[derive(Debug)]
pub struct Job {
    /// The function the `spawn` calls.
    pub func: SymbolId,
    /// One value per parameter; a number is boxed.
    pub args: Vec<Value>,
    pub id: JobId,
    /// How deep the call starts, as the mode counts nested calls: where the call would
    /// start on one thread, nested in its spawner.
    pub depth: usize,
    /// The function and the position of the `spawn`: the line of the spawn in the call
    /// stack of the task's error.
    pub spawn: (SymbolId, Span),
    /// For the typed interpreter: the view the `spawn` ran in and the callee's code there,
    /// so that a `wait` in the same view runs the call in its own frames.
    pub code: Option<JobCode>,
}

/// The id of a job's task, made only when it is read: the `k`-th spawn of the task with
/// id `parent`. A `spawn` then allocates nothing for the id of its task.
#[derive(Clone, Debug)]
pub struct JobId {
    pub parent: TaskId,
    pub k: u32,
}

impl JobId {
    pub fn id(&self) -> TaskId {
        self.parent.child(self.k)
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
/// thread: its effects, which go to the run's host with the task's id, the ids of the
/// tasks that a `spawn` starts, its steps, and the tasks it spawns and waits for on more
/// than one thread.
pub trait Effects {
    /// Performs one effect of the task that runs. An `Err` stops the program with that
    /// message.
    fn effect(&mut self, name: &str, args: &[Value]) -> Result<Value, String>;

    /// Whether the run is over: the host can perform no more effects (`Host::ended`), or
    /// the run is stopping. The error that stops a task then stops the run: a task does
    /// not hold it.
    fn ended(&self) -> bool;

    /// Called when the entry returns: the host's `finish`.
    fn finish(&mut self) -> Result<(), String>;

    /// A `spawn` started its call on this thread: the task it makes runs until
    /// `end_spawn`, and its effects carry its id.
    fn begin_spawn(&mut self);

    /// The call of the innermost `spawn` that runs ended.
    fn end_spawn(&mut self);

    /// How many tasks run nested on this thread.
    fn depth(&self) -> usize;

    /// Starts spawns (`begin_spawn`) until `depth` tasks run nested.
    fn sync_depth(&mut self, depth: usize) {
        while self.depth() < depth {
            self.begin_spawn();
        }
    }

    /// Starts the `k`-th spawn of the task that runs, for machine code, which counts its
    /// spawns itself and tells them before an effect.
    fn begin_spawn_at(&mut self, k: u32);

    /// Ends spawns until `depth` tasks run nested: a stop unwound through the others.
    fn unwind_to(&mut self, depth: usize) {
        while self.depth() > depth {
            self.end_spawn();
        }
    }

    /// The next chunk of steps for the task that runs, at least 1, after it counted every
    /// step it took. `Err` with the step limit error when the run is over its limit or
    /// stopping.
    fn take_steps(&mut self) -> Result<u64, String>;

    /// Gives back `steps` that the task took and did not count.
    fn give_back(&mut self, steps: u64);

    /// Whether a `spawn` makes a job (`spawn_job`) instead of running its call at once:
    /// the run may use more than one thread.
    fn parallel(&self) -> bool;

    /// A `spawn` of `func` with `args`, whose call starts at `depth`, at `spawn`, on a
    /// run with more than one thread: the task, which has not started, and is on the
    /// run's queue.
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

    /// Waits for `task`, whose job runs on another thread, until it finishes. The task
    /// that waits holds no steps meanwhile: it gave them back. `Err` when the run stopped
    /// first.
    fn wait_running(&mut self, task: &Task) -> Result<(), String>;

    /// Sets how the call of `task`, whose job ran on this thread, ended, and wakes the
    /// tasks that wait for it.
    fn finished(&mut self, task: &Task, outcome: Outcome);
}

/// The spawns that run nested on one thread in a run of an interpreter or of machine
/// code, counted there, and told to the effects only before an effect (`tell`), so that
/// a `spawn` and the end of its call on one thread cost no call of the effects. For each
/// task the spawns run nested in, the first the one the run started in, how many of its
/// spawns have ended.
#[derive(Default)]
pub struct Spawns {
    ended: Vec<u32>,
}

impl Spawns {
    /// The call of the innermost of the `running` spawns ended: the task it ran in has
    /// one more spawn that ended, and the ended task's own count goes.
    #[inline(always)]
    pub fn end(&mut self, running: usize) {
        // A loop that spawns from one task ends each spawn with the counts as long as
        // `running`: one compare and one add.
        if self.ended.len() == running
            && let Some(last) = self.ended.last_mut()
        {
            *last += 1;
            return;
        }
        self.end_at_other_depth(running);
    }

    /// `end` when the counts are longer or shorter than `running`.
    #[inline(never)]
    fn end_at_other_depth(&mut self, running: usize) {
        self.ended.truncate(running);
        if self.ended.len() < running {
            self.ended.resize(running, 0);
        }
        self.ended[running - 1] += 1;
    }

    /// Tells `host`, on which `base` tasks ran nested when the run started, of the
    /// `running` spawns, before an effect, which carries the id of the innermost task.
    pub fn tell(&self, host: &mut dyn Effects, base: usize, running: usize) {
        host.unwind_to(base);
        for j in 0..running {
            host.begin_spawn_at(self.ended.get(j).copied().unwrap_or(0) + 1);
        }
    }

    /// Forgets every count, for a new run.
    pub fn clear(&mut self) {
        self.ended.clear();
    }
}

/// The steps a task takes from the budget at a time. Taking a chunk is one atomic
/// operation on the budget, once per 4,096 steps.
pub const CHUNK: u64 = 4096;

/// How many tasks hold steps of the run: they run, and may hold steps they have not
/// counted. Of those, how many wait for steps; a task that waits holds none.
struct Holders {
    holding: usize,
    waiting: usize,
}

/// The tasks on the queue, and how many threads run a job they took from it.
struct Pool {
    jobs: VecDeque<Task>,
    busy: usize,
    /// Threads of the pool that wait for a job.
    idle: usize,
    /// The run is over: the threads of the pool leave.
    closed: bool,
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

/// What a run shares between its tasks: the host, one effect at a time, the budget of
/// steps, and the queue of jobs.
pub struct Run<'h> {
    host: Mutex<&'h mut dyn Host>,
    /// The steps the run may still take. A run without a limit starts with `u64::MAX`.
    budget: AtomicU64,
    /// The step limit, or `u64::MAX` for none.
    max_steps: u64,
    holders: Mutex<Holders>,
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
    /// A job is on the queue, the pool closed, or the run is stopping.
    work: Condvar,
    /// A task finished, a thread finished a job, or the run is stopping.
    settled: Condvar,
    /// The threads of the pool started.
    started: AtomicBool,
    cause: Mutex<Cause>,
    next_token: AtomicU64,
    /// How many tasks block in `wait_for`.
    blocked: AtomicUsize,
}

/// Locks `m`; a thread that panicked while it held the lock left what it guards whole,
/// and the panic reaches the caller of the run.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<'h> Run<'h> {
    /// A run with `host`, the step limit `max_steps`, and up to `tasks` threads. The
    /// entry's task holds steps.
    pub fn new(host: &'h mut dyn Host, max_steps: Option<u64>, tasks: usize) -> Run<'h> {
        assert!(tasks >= 1, "a run uses at least one thread");
        let max_steps = max_steps.unwrap_or(u64::MAX);
        Run {
            host: Mutex::new(host),
            budget: AtomicU64::new(max_steps),
            max_steps,
            holders: Mutex::new(Holders {
                holding: 1,
                waiting: 0,
            }),
            changed: Condvar::new(),
            over: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            tasks,
            pool: Mutex::new(Pool {
                jobs: VecDeque::new(),
                busy: 0,
                idle: 0,
                closed: false,
            }),
            work: Condvar::new(),
            settled: Condvar::new(),
            started: AtomicBool::new(false),
            cause: Mutex::new(Cause::default()),
            next_token: AtomicU64::new(ROOT + 1),
            blocked: AtomicUsize::new(0),
        }
    }

    /// The `Here` of the entry's task, on the thread that runs it.
    pub fn root(&self) -> Here<'_, 'h> {
        self.root_with(None)
    }

    /// The `Here` of the entry's task, which calls `start` at the run's first `spawn` to
    /// start the threads of the pool.
    pub fn root_with<'r>(&'r self, start: Option<&'r dyn Fn()>) -> Here<'r, 'h> {
        Here {
            run: self,
            levels: vec![Level {
                name: Name::Id(TaskId::root()),
                spawned: 0,
            }],
            token: ROOT,
            start,
            next: None,
        }
    }

    /// The `Here` of a thread that runs a job it took from the queue: it holds steps
    /// until it is dropped. `run_job` gives it the job's id.
    pub fn job_here(&self) -> Here<'_, 'h> {
        lock(&self.holders).holding += 1;
        Here {
            run: self,
            levels: Vec::new(),
            token: self.next_token.fetch_add(1, Ordering::Relaxed),
            start: None,
            next: None,
        }
    }

    /// The steps the run counted: those taken from the budget and not given back, and
    /// one more when the run went over its limit, for the step that found it over.
    pub fn counted(&self) -> u64 {
        let left = self.budget.load(Ordering::Acquire);
        self.max_steps - left + self.over.load(Ordering::Acquire) as u64
    }

    /// Whether the run is stopping.
    pub fn stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    /// Whether a task found the run over its limit.
    pub fn over(&self) -> bool {
        self.over.load(Ordering::Acquire)
    }

    /// Whether the threads of the pool started: a task ran on more than one thread.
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
        let mut h = lock(&self.holders);
        h.waiting += 1;
        let result = loop {
            if self.stopping() {
                break Err(self.limit_error());
            }
            let n = self.take();
            if n > 0 {
                break Ok(n);
            }
            if h.waiting == h.holding {
                self.over.store(true, Ordering::Release);
                h.waiting -= 1;
                drop(h);
                self.stop_by(token);
                return Err(self.limit_error());
            }
            h = self.changed.wait(h).unwrap_or_else(PoisonError::into_inner);
        };
        h.waiting -= 1;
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
        // Under the lock, so a task that found the budget empty and is about to wait
        // sees the steps or is woken.
        let _h = lock(&self.holders);
        self.changed.notify_all();
    }

    /// A task stopped holding steps: it waits for another task, or it ended. On one
    /// thread the entry's task is the only one, and no task waits for steps after it.
    fn release(&self) {
        if self.tasks == 1 {
            return;
        }
        let mut h = lock(&self.holders);
        h.holding -= 1;
        self.changed.notify_all();
    }

    /// Makes the run stop, for the task with token `token` if no task did before.
    pub fn stop_by(&self, token: u64) {
        {
            let mut c = lock(&self.cause);
            c.owner.get_or_insert(token);
        }
        // On one thread no other task waits.
        if self.tasks == 1 {
            self.stopping.store(true, Ordering::Release);
            return;
        }
        self.stopping.store(true, Ordering::Release);
        // Each lock is taken before its condition is told, so a thread that saw the run
        // not stopping and is about to wait is woken.
        {
            let _h = lock(&self.holders);
            self.changed.notify_all();
        }
        let _p = lock(&self.pool);
        self.work.notify_all();
        self.settled.notify_all();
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
        if p.idle > 0 {
            self.work.notify_one();
        }
    }

    /// The next task on the queue for a thread of the pool, which counts as busy until it
    /// calls `job_ended`: the one put on it last, since a task waits for its tasks in the
    /// order it spawned them most often, and the job of the first a `wait` runs itself.
    /// Blocks while the queue is empty. `None` when the pool closed or
    /// the run is stopping; the jobs left are dropped then.
    pub fn next_job(&self) -> Option<Task> {
        let mut p = lock(&self.pool);
        loop {
            if self.stopping() || p.closed {
                let left = std::mem::take(&mut p.jobs);
                drop(p);
                drop(left);
                return None;
            }
            if let Some(task) = p.jobs.pop_back() {
                p.busy += 1;
                return Some(task);
            }
            p.idle += 1;
            p = self.work.wait(p).unwrap_or_else(PoisonError::into_inner);
            p.idle -= 1;
        }
    }

    /// A thread finished the job of the task `next_job` or `quiesce` gave it.
    pub fn job_ended(&self) {
        let mut p = lock(&self.pool);
        p.busy -= 1;
        self.settled.notify_all();
    }

    /// After the entry's call ended: runs the jobs left on the queue with `run`, and
    /// waits until no thread runs a job, so that every task the run spawned ran. When the
    /// run is stopping, drops the jobs instead.
    pub fn quiesce(&self, mut run: impl FnMut(Task)) {
        let mut p = lock(&self.pool);
        loop {
            if self.stopping() {
                let left = std::mem::take(&mut p.jobs);
                drop(p);
                drop(left);
                p = lock(&self.pool);
            } else if let Some(task) = p.jobs.pop_front() {
                p.busy += 1;
                drop(p);
                run(task);
                self.job_ended();
                p = lock(&self.pool);
                continue;
            }
            if p.busy == 0 && (p.jobs.is_empty() || self.stopping()) {
                return;
            }
            p = self.settled.wait(p).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Closes the pool: its threads leave.
    pub fn close(&self) {
        let mut p = lock(&self.pool);
        p.closed = true;
        self.work.notify_all();
    }

    /// Waits until `task` finished, or the run is stopping (`Err`). A task's job is often
    /// short, so this first checks for `SPINS` rounds before it blocks.
    fn wait_for(&self, task: &Task) -> Result<(), ()> {
        for _ in 0..SPINS {
            if task.outcome().is_some() {
                return Ok(());
            }
            if self.stopping() {
                return Err(());
            }
            std::hint::spin_loop();
        }
        let mut p = lock(&self.pool);
        // Counted before the outcome is read, with a fence on both sides: of a `finish`
        // and this wait, one sees the other (`finish`).
        self.blocked.fetch_add(1, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        let r = loop {
            if task.outcome().is_some() {
                break Ok(());
            }
            if self.stopping() {
                break Err(());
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
    pub fn finish(&self, task: &Task, outcome: Outcome) {
        task.finish(outcome);
        fence(Ordering::SeqCst);
        if self.blocked.load(Ordering::SeqCst) > 0 {
            let _p = lock(&self.pool);
            self.settled.notify_all();
        }
    }

    fn limit_error(&self) -> String {
        format!("the program ran more than {} steps", self.max_steps)
    }
}

/// A task that runs nested on a thread: its name, and how many spawns it has made.
struct Level {
    name: Name,
    spawned: u32,
}

/// Which task a `Level` is: one with an id of its own (the entry, or a job), or the
/// `k`-th spawn of the level below it, whose id is made only when an effect needs it, so
/// a `spawn` on one thread allocates nothing for its id.
enum Name {
    Id(TaskId),
    /// A job's task, whose id is made when an effect or a job needs it.
    Job(JobId),
    Spawn(u32),
}

/// What one thread of a run keeps: the run, and the tasks that run nested on the thread,
/// the one it started with first. It holds steps of the run while it lives.
pub struct Here<'r, 'h> {
    run: &'r Run<'h>,
    levels: Vec<Level>,
    /// Which task this is when the run stops (`Cause`): `ROOT` for the entry's.
    token: u64,
    /// Starts the threads of the pool, at the run's first `spawn` (`Run::root_with`).
    start: Option<&'r dyn Fn()>,
    /// The newest job this thread spawned, which is not on the queue yet: no thread of
    /// the pool was woken for it (`Effects::spawn_job`).
    next: Option<Task>,
}

impl Here<'_, '_> {
    /// The id of the task that runs.
    pub fn id(&self) -> TaskId {
        let base = (self.levels.iter())
            .rposition(|l| !matches!(l.name, Name::Spawn(_)))
            .expect("the first task has an id");
        let id = match &self.levels[base].name {
            Name::Id(id) => id.clone(),
            Name::Job(j) => j.id(),
            Name::Spawn(_) => unreachable!("`rposition` found an id"),
        };
        (self.levels[base + 1..].iter()).fold(id, |id, l| match l.name {
            Name::Spawn(k) => id.child(k),
            _ => unreachable!("the last id is at `base`"),
        })
    }

    pub fn token(&self) -> u64 {
        self.token
    }
}

impl Here<'_, '_> {
    /// Puts the job kept in `next` on the queue, which wakes a thread of the pool.
    fn publish(&mut self) {
        if let Some(task) = self.next.take() {
            self.run.push(task);
        }
    }
}

impl Drop for Here<'_, '_> {
    /// The job kept in `next` goes on the queue: a job that nothing waits for still runs.
    fn drop(&mut self) {
        self.publish();
        self.run.release();
    }
}

impl Effects for Here<'_, '_> {
    fn effect(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        if self.run.stopping() {
            return Err("the run stopped before this effect".into());
        }
        let id = self.id();
        let (result, ended) = self.run.host(|h| {
            let r = h.effect(&id, name, args);
            (r, h.ended())
        });
        if ended {
            self.run.stop_by(self.token);
        }
        result
    }

    fn ended(&self) -> bool {
        self.run.stopping() || self.run.host(|h| h.ended())
    }

    fn finish(&mut self) -> Result<(), String> {
        self.run.host(|h| h.finish())
    }

    fn begin_spawn(&mut self) {
        let parent = self.levels.last_mut().expect("a task runs");
        parent.spawned += 1;
        let name = Name::Spawn(parent.spawned);
        self.levels.push(Level { name, spawned: 0 });
    }

    fn end_spawn(&mut self) {
        debug_assert!(self.levels.len() > 1, "a spawn ends that did not begin");
        self.levels.pop();
    }

    fn begin_spawn_at(&mut self, k: u32) {
        let parent = self.levels.last_mut().expect("a task runs");
        parent.spawned = k;
        self.levels.push(Level {
            name: Name::Spawn(k),
            spawned: 0,
        });
    }

    fn depth(&self) -> usize {
        self.levels.len()
    }

    fn take_steps(&mut self) -> Result<u64, String> {
        // A task that keeps working after a `spawn` gets a thread for the job within a
        // chunk of steps.
        self.publish();
        self.run.take_steps(self.token)
    }

    fn give_back(&mut self, steps: u64) {
        self.run.give_back(steps)
    }

    fn parallel(&self) -> bool {
        self.run.tasks > 1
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
        let id = JobId {
            parent: self.id(),
            k,
        };
        // A spawn on more than one thread allocates three times: the `args` vector (the
        // caller's), the task, and the boxed job in it (`TaskData::job`). In typed mode,
        // a `wait` that runs the job here also builds a `Context` for its nested run
        // (`typed_rt::nested_run`), on the stack.
        let task = Task::pending(Job {
            func,
            args,
            id,
            depth,
            spawn,
            code,
        });
        // The newest job waits in `next`, so that `wait(spawn f(x))` takes it back with
        // no thread woken and no lock but the job's own; the one before goes on the queue.
        if let Some(before) = self.next.replace(task.clone()) {
            self.run.push(before);
        }
        if let Some(start) = self.start
            && !self.run.started.swap(true, Ordering::AcqRel)
        {
            start();
        }
        task
    }

    fn take_job(&mut self, task: &Task) -> Option<Job> {
        if self
            .next
            .as_ref()
            .is_some_and(|t| t.as_ptr() == task.as_ptr())
        {
            self.next = None;
        }
        task.take_job()
    }

    fn enter_job(&mut self, id: JobId) {
        let name = Name::Job(id);
        self.levels.push(Level { name, spawned: 0 });
    }

    fn leave_job(&mut self) {
        self.levels.pop();
    }

    fn wait_running(&mut self, task: &Task) -> Result<(), String> {
        self.publish();
        self.run.release();
        let r = self.run.wait_for(task);
        lock(&self.run.holders).holding += 1;
        r.map_err(|()| "the run stopped while the task waited".to_string())
    }

    fn finished(&mut self, task: &Task, outcome: Outcome) {
        self.run.finish(task, outcome);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Quiet;

    impl Host for Quiet {
        fn effect(&mut self, _: &TaskId, _: &str, _: &[Value]) -> Result<Value, String> {
            Ok(Value::Unit)
        }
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
    fn spawns_on_one_thread_number_each_task_among_its_parents_spawns() {
        let mut host = Quiet;
        let run = Run::new(&mut host, None, 1);
        let mut here = run.root();
        here.begin_spawn();
        assert_eq!(here.id().to_string(), "1");
        here.end_spawn();
        here.sync_depth(3);
        assert_eq!(here.id().to_string(), "2.1");
        here.unwind_to(2);
        here.begin_spawn();
        assert_eq!(here.id().to_string(), "2.2");
        here.unwind_to(1);
        assert!(here.id().is_root());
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
            while lock(&run.holders).waiting == 0 {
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
            while lock(&run.holders).waiting == 0 {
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
        let taken = run.next_job().unwrap();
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
        let start = || {};
        let mut root = run.root_with(Some(&start));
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
                    while let Some(task) = run.next_job() {
                        if let Some(job) = task.take_job() {
                            run.finish(&task, Outcome::Done(job.args[0].clone()));
                        }
                        run.job_ended();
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
            run.quiesce(|task| {
                if let Some(job) = task.take_job() {
                    run.finish(&task, Outcome::Done(job.args[0].clone()));
                }
            });
            run.close();
        });
        for (k, t) in tasks.iter().enumerate() {
            assert!(matches!(t.outcome(), Some(Outcome::Done(Value::Int(n))) if *n == k as i64));
        }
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
        let taken = run.next_job().unwrap();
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
        assert!(run.next_job().is_none());
        // The queue held the other task once; its job is still in the task.
        assert!(left.take_job().is_some());
        assert_eq!(run.take_cause().0, Some(7));
        drop(root);
    }
}

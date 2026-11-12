//! What a run shares between its tasks, and what each task of a run keeps on its thread.
//!
//! A run has one `Run`: its host behind one lock, and its budget of steps. Each thread
//! that runs a task has a `Here`, which the interpreters and machine code reach through
//! `Effects`: the effects of the task, the id of the task that runs, and the steps it
//! takes from the budget.
//!
//! Every task has an id (`TaskId`): the entry's is empty, and the `k`-th spawn made by a
//! task with id `p` has id `p.k` (`1`, `2`, `2.1`). Ids depend only on the program. On one
//! thread a task runs to its end at its `spawn`, nested in the task that spawned it, so a
//! `Here` keeps the ids of the nested tasks that run, innermost last.
//!
//! Steps: the run has one budget, held in an atomic. A task takes steps from it in chunks
//! of `CHUNK` and counts them where it runs (machine code in `x20`, the interpreters in
//! their counters), so counting a step costs what it cost before the budget was shared.
//! When a chunk is used up, the task takes the next (`Effects::take_steps`), and when the
//! task ends it gives back what it did not count (`Effects::give_back`). So `Run::counted`
//! is every step of every task, counted once.
//!
//! A task that finds the budget empty does not stop the run while another task holds
//! steps it has not counted: those may be all the run needs. It waits until steps come
//! back, or until every task that holds steps waits too (`Holders`). Then the run is over
//! its limit, and the task stops it with the step limit error.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};

use crate::host::Host;
use crate::value::Value;

/// The id of a task: the numbers of the spawns from the entry to the task, each counted
/// from 1 among the spawns of the task that made it. The entry's id is empty.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskId(Box<[u32]>);

impl TaskId {
    /// The id of the entry.
    pub fn root() -> TaskId {
        TaskId::default()
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// The id of the `k`-th spawn of this task.
    pub fn child(&self, k: u32) -> TaskId {
        let mut parts = Vec::with_capacity(self.0.len() + 1);
        parts.extend_from_slice(&self.0);
        parts.push(k);
        TaskId(parts.into())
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
        Some(TaskId(parts?.into()))
    }
}

impl std::fmt::Display for TaskId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, k) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(".")?;
            }
            write!(f, "{k}")?;
        }
        Ok(())
    }
}

/// What the interpreters and machine code ask of the run for the task that runs on this
/// thread: its effects, which go to the run's host with the task's id, the ids of the
/// tasks that a `spawn` starts, and its steps.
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

    /// How many tasks run nested on this thread, the one this `Here` started with
    /// included.
    fn depth(&self) -> usize;

    /// Starts spawns (`begin_spawn`) until `depth` tasks run nested, for machine code,
    /// which counts the spawns it starts in a word of its context and tells only the ends.
    fn sync_depth(&mut self, depth: usize) {
        while self.depth() < depth {
            self.begin_spawn();
        }
    }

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

/// What a run shares between its tasks: the host, one effect at a time, and the budget of
/// steps.
pub struct Run<'h> {
    host: Mutex<&'h mut dyn Host>,
    /// The steps the run may still take. A run without a limit starts with `u64::MAX`.
    budget: AtomicU64,
    /// The step limit, or `u64::MAX` for none.
    max_steps: u64,
    holders: Mutex<Holders>,
    /// Steps came back, or the run is stopping.
    changed: Condvar,
    /// A task found the run over its limit.
    over: AtomicBool,
    /// The run is stopping: each task stops at its next chunk of steps.
    stopping: AtomicBool,
}

impl<'h> Run<'h> {
    /// A run with `host` and the step limit `max_steps`. The entry's task holds steps.
    pub fn new(host: &'h mut dyn Host, max_steps: Option<u64>) -> Run<'h> {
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
        }
    }

    /// The `Here` of the entry's task, on the thread that runs it.
    pub fn root(&self) -> Here<'_, 'h> {
        Here {
            run: self,
            levels: vec![Level {
                id: TaskId::root(),
                spawned: 0,
            }],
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

    /// Runs `f` with the host, which no other task uses meanwhile. A host that panicked
    /// before still serves: the panic reaches the caller of the run.
    fn host<R>(&self, f: impl FnOnce(&mut dyn Host) -> R) -> R {
        let mut host = self.host.lock().unwrap_or_else(PoisonError::into_inner);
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

    /// The next chunk for a task that holds steps (see the module's comment).
    fn take_steps(&self) -> Result<u64, String> {
        if !self.stopping() {
            let n = self.take();
            if n > 0 {
                return Ok(n);
            }
        }
        let mut h = self.holders.lock().unwrap_or_else(PoisonError::into_inner);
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
                self.stop();
                break Err(self.limit_error());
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
        // Under the lock, so a task that found the budget empty and is about to wait
        // sees the steps or is woken.
        let _h = self.holders.lock().unwrap_or_else(PoisonError::into_inner);
        self.changed.notify_all();
    }

    /// Makes the run stop: each task stops at its next chunk of steps.
    fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        self.changed.notify_all();
    }

    fn limit_error(&self) -> String {
        format!("the program ran more than {} steps", self.max_steps)
    }
}

/// A task that runs nested on a thread: its id, and how many spawns it has made.
struct Level {
    id: TaskId,
    spawned: u32,
}

/// What one thread of a run keeps: the run, and the tasks that run nested on the thread,
/// the one it started with first.
pub struct Here<'r, 'h> {
    run: &'r Run<'h>,
    levels: Vec<Level>,
}

impl Here<'_, '_> {
    /// The id of the task that runs.
    pub fn id(&self) -> &TaskId {
        &self.top().id
    }

    fn top(&self) -> &Level {
        self.levels.last().expect("a task runs")
    }
}

impl Effects for Here<'_, '_> {
    fn effect(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        let id = &self.top().id;
        self.run.host(|h| h.effect(id, name, args))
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
        let id = parent.id.child(parent.spawned);
        self.levels.push(Level { id, spawned: 0 });
    }

    fn end_spawn(&mut self) {
        debug_assert!(self.levels.len() > 1, "a spawn ends that did not begin");
        self.levels.pop();
    }

    fn depth(&self) -> usize {
        self.levels.len()
    }

    fn take_steps(&mut self) -> Result<u64, String> {
        self.run.take_steps()
    }

    fn give_back(&mut self, steps: u64) {
        self.run.give_back(steps)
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
        let run = Run::new(&mut host, None);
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
        let run = Run::new(&mut host, Some(CHUNK + 10));
        let mut here = run.root();
        assert_eq!(here.take_steps(), Ok(CHUNK));
        assert_eq!(here.take_steps(), Ok(10));
        here.give_back(3);
        assert_eq!(here.take_steps(), Ok(3));
        let over = format!("the program ran more than {} steps", CHUNK + 10);
        assert_eq!(here.take_steps(), Err(over));
        assert!(run.stopping());
        assert_eq!(run.counted(), CHUNK + 11);
    }

    #[test]
    fn a_task_that_finds_the_budget_empty_waits_for_the_steps_another_task_gives_back() {
        let mut host = Quiet;
        let run = Run::new(&mut host, Some(100));
        run.holders.lock().unwrap().holding = 2;
        assert_eq!(run.take(), 100);
        std::thread::scope(|s| {
            let waiter = s.spawn(|| run.take_steps());
            while run.holders.lock().unwrap().waiting == 0 {
                std::thread::yield_now();
            }
            // The other task counted 40 of its 100 steps and gives back the rest.
            run.give_back(60);
            assert_eq!(waiter.join().unwrap(), Ok(60));
        });
        assert!(!run.stopping());
        assert_eq!(run.counted(), 100);
    }

    #[test]
    fn two_tasks_that_both_wait_for_steps_find_the_run_over_its_limit() {
        let mut host = Quiet;
        let run = Run::new(&mut host, Some(7));
        run.holders.lock().unwrap().holding = 2;
        assert_eq!(run.take(), 7);
        let over = "the program ran more than 7 steps".to_string();
        std::thread::scope(|s| {
            let a = s.spawn(|| run.take_steps());
            let b = s.spawn(|| run.take_steps());
            assert_eq!(a.join().unwrap(), Err(over.clone()));
            assert_eq!(b.join().unwrap(), Err(over.clone()));
        });
        assert!(run.stopping());
    }
}

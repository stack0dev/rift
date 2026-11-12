//! What a run shares between its tasks, and what each task of a run keeps on its thread.
//!
//! A run has one `Run`: its host behind one lock. Each task that runs on a thread has a
//! `Here`, which the interpreters and machine code reach through `Effects`: the effects
//! of the task, and the id of the task that runs.
//!
//! Every task has an id (`TaskId`): the entry's is empty, and the `k`-th spawn made by a
//! task with id `p` has id `p.k` (`1`, `2`, `2.1`). Ids depend only on the program. On one
//! thread a task runs to its end at its `spawn`, nested in the task that spawned it, so a
//! `Here` keeps the ids of the nested tasks that run, innermost last.

use std::sync::{Mutex, PoisonError};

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
/// thread: its effects, which go to the run's host with the task's id, and the ids of the
/// tasks that a `spawn` starts.
pub trait Effects {
    /// Performs one effect of the task that runs. An `Err` stops the program with that
    /// message.
    fn effect(&mut self, name: &str, args: &[Value]) -> Result<Value, String>;

    /// Whether the host can perform no more effects (`Host::ended`). The error of the
    /// effect then stops the run, also inside a task: a task does not hold it.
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
}

/// What a run shares between its tasks: the host, one effect at a time.
pub struct Run<'h> {
    host: Mutex<&'h mut dyn Host>,
}

impl<'h> Run<'h> {
    pub fn new(host: &'h mut dyn Host) -> Run<'h> {
        Run {
            host: Mutex::new(host),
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

    /// Runs `f` with the host, which no other task uses meanwhile. A host that panicked
    /// before still serves: the panic reaches the caller of the run.
    fn host<R>(&self, f: impl FnOnce(&mut dyn Host) -> R) -> R {
        let mut host = self.host.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut **host)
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
        self.run.host(|h| h.ended())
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
        struct Quiet;
        impl Host for Quiet {
            fn effect(&mut self, _: &TaskId, _: &str, _: &[Value]) -> Result<Value, String> {
                Ok(Value::Unit)
            }
        }
        let mut host = Quiet;
        let run = Run::new(&mut host);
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
}

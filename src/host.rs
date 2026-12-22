//! Effects. Every effectful prelude call goes through a `Host`, so a run can be
//! recorded to a trace and replayed exactly.
//!
//! A trace is JSON Lines: one header object, then one object per effect call. A call
//! that failed has `error` instead of `result`, so replay reproduces the failure:
//! `{"effect":"random_below","args":[10],"result":7}`
//! `{"effect":"random_below","args":[0],"error":"..."}`
//!
//! When the run ended normally, the header also has `returned`: what the entry
//! returned, as `{"ok":true}` or `{"error":"text"}`. An older trace has no `returned`.
//!
//! An effect of a task has the task's id (`TaskId`) in `task`; the entry's effects have
//! no `task`, so a trace of a program without tasks is what it was before tasks had ids:
//! `{"effect":"print","args":["a"],"result":null,"task":"2.1"}`. The lines are in the
//! order the effects happened.
//!
//! A channel operation (plan 082) is a line with the channel's id, the operation, and its
//! number in the channel's order (`channel.rs`), and the task's id as for an effect:
//! `{"channel":"#1","op":"send","n":3,"task":"2"}`. It has no value: the program computes
//! the value again. Replay matches it with the next line of the task, as an effect, and
//! the operation waits for its turn. A trace of a run that stopped because every task
//! waited has `"waiting":true` in its header.
//!
//! A `receive_within` (plan 094) that got a value or the close is a `receive` line, with
//! its number. One whose time ended first is a line of its task with no number, which
//! takes no place in the channel's order: `{"channel":"#1","op":"timed_out","task":"2"}`.
//!
//! A `select` (plan 095) writes one line, for the arm it took. A `receive` or a `send`
//! arm writes the line of its operation, as the operation alone does. Any other arm
//! writes a line of its task with the effect `select` (`SELECT`, `Took`):
//! `{"effect":"select","args":["after"],"result":null}`, `["otherwise"]`, or
//! `["wait",2]`, the arm's number among the operations of the select, from 1. A replay
//! reads the task's next line to know the arm (`Host::select_turn`) and performs that
//! arm only.

mod read;

use std::io::{BufRead, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use std::collections::{BTreeMap, HashMap, VecDeque};

use crate::channel::{ChannelId, Kind, Turn};
use crate::handle;
use crate::json::{self, Json};
use crate::net;
use crate::observe::Seen;
use crate::proc_tree::LeftBehind;
use crate::tasks::TaskId;
use crate::value::{Items, Key, Map, Value};

/// Performs the effects of a run. A run on more than one thread calls it from each, one
/// call at a time, behind one lock, so a host is `Send`.
///
/// An effect is short (it returns without waiting for the world) or slow (it may wait:
/// `SLOW`). The run calls `begin` for each effect. A short effect is done there. For a
/// slow one a host that performs effects gives back a `Perform`: the run lets the host go,
/// runs it, and gives its result to `end`. A `Perform` owns what it reads and borrows
/// nothing of the host, so it cannot hold the host's lock while it waits. A host that
/// answers every effect at once, as a replay and the hosts of tests do, implements
/// `effect` only.
pub trait Host: Send {
    /// Performs one effect of the task `task`, to its end. An `Err` stops the program with
    /// that message.
    fn effect(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Result<Value, String>;

    /// Performs a C FFI call for `task`, recording it under `effect_name` if recording.
    /// Defaults to `effect(task, effect_name, args)`, so `ReplayHost`, `Observer`, and
    /// test hosts automatically match, replay, or refuse it without touching native code.
    fn ffi_call(
        &mut self,
        task: &TaskId,
        effect_name: &str,
        spec: &crate::ffi::CallSpec,
        args: &[Value],
    ) -> Result<Value, String> {
        let _ = spec;
        self.effect(task, effect_name, args)
    }

    /// Begins effect `name` of `task`: its result, or, for a slow effect that waits for
    /// the world, the part that waits (`Begun::Perform`), whose result goes to `end`.
    fn begin(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Begun {
        Begun::Done(self.effect(task, name, args))
    }

    /// Ends effect `name` of `task`, which `begin` gave a `Perform` for, with its result:
    /// a recording host writes the effect's trace line here.
    fn end(
        &mut self,
        _task: &TaskId,
        _name: &str,
        _args: &[Value],
        _result: &Result<Value, String>,
    ) {
    }

    /// The exit status the program set with `set_exit_status`, or 0.
    fn exit_status(&self) -> u8 {
        0
    }

    /// Writes the program's buffered output.
    fn flush(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// Called when the program ends normally. Replay reports unused trace entries here.
    fn finish(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// Restores terminal state (such as raw mode) when a run ends, whether it
    /// returned normally, trapped, or panicked.
    fn restore_terminal(&mut self) {}

    /// Whether the run is over because the host can perform no more effects: a replay
    /// whose program no longer matches its trace, or a host that refused an effect. The
    /// error of the effect then stops the run, also inside a task: a task does not hold it.
    fn ended(&self) -> bool {
        false
    }

    /// Whether the run tells the host of each channel operation (`channel_turn`,
    /// `channel_done`): the host records or replays. When it does not, an operation costs
    /// the run one test of a flag.
    fn orders_channels(&self) -> bool {
        false
    }

    /// In a replay: the turn of the next operation of `task`, an operation `kind` on
    /// `channel`, from the task's next line. With no line left, an operation that waited
    /// when the recorded run stopped (`ReplayHost::past`) gives `Turn::Never`, which
    /// counts as a call that never ends in a trace of a run that did not stop because
    /// every task waited (`ends_waits`). `Err` with the message of a divergence
    /// when the line is not such an operation, or when no line is left and the recorded
    /// run did not make the operation; the host has then ended.
    fn channel_turn(
        &mut self,
        _task: &TaskId,
        _channel: &ChannelId,
        _kind: Kind,
    ) -> Result<Turn, String> {
        Ok(Turn::Any)
    }

    /// In a recording: `task` made operation `kind` on `channel`, with number `n` in its
    /// order.
    fn channel_done(&mut self, _task: &TaskId, _channel: &ChannelId, _kind: Kind, _n: u64) {}

    /// In a replay: the operation of `task` whose turn came would have number `n`, not
    /// `recorded`. The message of the divergence; the host has ended.
    fn channel_diverged(
        &mut self,
        task: &TaskId,
        channel: &ChannelId,
        kind: Kind,
        recorded: u64,
        n: u64,
    ) -> String {
        format!(
            "replay diverged: task `{task}` made {} #{n} on channel {channel}, but the trace has #{recorded}",
            kind.name()
        )
    }

    /// Every task waited and none could go on. A replay of a run that did not end that
    /// way diverged: the message, and the host has ended. `None` otherwise.
    fn every_task_waits(&mut self) -> Option<String> {
        None
    }

    /// In a run that records or replays: how the next operation of `task`, a
    /// `receive_within` on `channel`, goes on. A recording gives `Receive(Turn::Any)`:
    /// the call waits for a value or for its time. A replay reads the task's next line:
    /// a `receive` gives its turn, a line that says the time ended gives `TimedOut`, and
    /// no line left gives `Never` when the call waited as the recorded run stopped
    /// (`ReplayHost::past`). `Err` with the message of a divergence for any other line,
    /// and for no line when the recorded run did not make the call; the host has then
    /// ended.
    fn timed_receive(
        &mut self,
        _task: &TaskId,
        _channel: &ChannelId,
    ) -> Result<TimedReceive, String> {
        Ok(TimedReceive::Receive(Turn::Any))
    }

    /// In a recording: the time of a `receive_within` of `task` on `channel` ended before
    /// a value came.
    fn channel_timed_out(&mut self, _task: &TaskId, _channel: &ChannelId) {}

    /// In a run that records or replays: how the next operation of `task`, a `select`
    /// with these `arms` and this `last` arm, goes on. A recording gives
    /// `SelectTurn::Any`: the select takes the first arm that can go on. A replay reads
    /// the task's next line and gives the arm the recorded run took, which is the only
    /// one the replay performs: the line of a channel operation names the first arm with
    /// that operation on that channel, and a `select` line (`select_took`) names the
    /// rest. No line left gives `Never` when the select waited as the recorded run
    /// stopped (`ReplayHost::past`). `Err` with the message of a divergence for any
    /// other line, and for no line when the recorded run did not come to the select; the
    /// host has then ended.
    fn select_turn(
        &mut self,
        _task: &TaskId,
        _arms: &[ArmOf<'_>],
        _last: crate::tasks::Last,
    ) -> Result<SelectTurn, String> {
        Ok(SelectTurn::Any)
    }

    /// In a recording: a `select` of `task` took an arm that is no channel operation
    /// (a channel operation writes its own line, `channel_done`).
    fn select_took(&mut self, _task: &TaskId, _took: Took) {}

    /// How the run makes the calls of the `net` effect (`crate::net::FUNCTIONS`).
    fn sockets(&self) -> Sockets {
        Sockets::Host
    }

    /// Optional runtime capability sandbox enforced on live effects, network, FFI, and timeout.
    fn sandbox(&self) -> Option<Arc<crate::sandbox::Sandbox>> {
        None
    }

    /// Optional cooperative wall-clock deadline in milliseconds (applies to both live and
    /// replay runs, independent of live capability restrictions).
    fn timeout_ms(&self) -> Option<u64> {
        self.sandbox().and_then(|s| s.timeout_ms)
    }

    /// The run's time limit ended it: ends the processes that finished children of the
    /// program left running.
    fn timed_out(&mut self) {}

    /// In a replay: whether a channel operation that has no line left and waits
    /// (`Turn::Never`) waits as a call that never ends (`Begun::Never`): the recorded
    /// run did not stop because every task waited, so when nothing else can go on the
    /// replay stops as its trace ended, and reports no `every task is waiting`. Read
    /// once.
    fn ends_waits(&self) -> bool {
        false
    }

    /// Whether the run counts each task's own steps (`tasks::Counted`), and for what:
    /// a host that records gets how the tasks stood when the run stopped (`stopped`),
    /// and a replay of a trace of a run that did not end well is asked what each task
    /// that its record of the stop lists (`Trace::stopped`) may do (`followed`,
    /// `early`, `at_count`, `spawns`, `arrived`, `ended_at_count`). The run reads it
    /// once; a run that does neither keeps nothing and counts nothing by task.
    fn counts(&self) -> Counting {
        Counting::No
    }

    /// In a recording: the run did not end well, and this is how its tasks stood.
    fn stopped(&mut self, _stop: Stop) {}

    /// In a replay that follows a stop: the steps `task` had counted when the recorded
    /// run stopped, when the record lists it. The task gets that many steps and no more.
    fn followed(&mut self, _task: &TaskId) -> Option<u64> {
        None
    }

    /// In a replay that follows a stop: `task`, which the record lists and which has
    /// counted `counted` steps, does `what`. With fewer steps than the recorded task had
    /// counted, that is a divergence when the trace has no line left of the task, and
    /// for the end of the task whatever is left: the recorded task was in its own code
    /// there. With more (the steps `AtCount::Goes` gave), it is a divergence: the
    /// recorded task stopped by itself before. The message, or `None` when the task
    /// goes on; the host has ended when it gives one.
    fn early(&mut self, _task: &TaskId, _counted: u64, _what: Early<'_>) -> Option<String> {
        None
    }

    /// In a replay that follows a stop: what `task` does, which has counted every step
    /// the recorded task had counted and asks for one more.
    fn at_count(&mut self, _task: &TaskId) -> AtCount {
        AtCount::Waits
    }

    /// In a replay that follows a stop: `task`, which the record lists, got the last of
    /// the steps the recorded task had counted.
    fn arrived(&mut self, _task: &TaskId) {}

    /// In a replay that follows a stop: `task`, which the record lists, counted every
    /// step the recorded task had counted and then ended, with the run-time error
    /// `failed` or by returning. The message of a divergence when the recorded task
    /// stopped there another way: with its own error, when this one returned, or at
    /// the step limit; the host has then ended.
    fn ended_at_count(&mut self, _task: &TaskId, _failed: Option<&str>) -> Option<String> {
        None
    }

    /// In a replay that follows a stop: what `task`, which the record lists with
    /// `steps` steps, does when it is about to spawn a task after it spawned `spawned`
    /// and counted `counted` steps.
    fn spawns(&mut self, _task: &TaskId, _spawned: u32, _counted: u64, _steps: u64) -> Spawns {
        Spawns::Goes
    }

    /// In a replay: the message of the call that diverged from the trace, when one did.
    /// It is the run's error. On more than one thread another task can find the host
    /// ended and stop the run before the task that diverged does, and the run would
    /// end with that task's error.
    fn diverged_at_a_call(&self) -> Option<String> {
        None
    }

    /// The step limit of the run, given the limit it was started with. A replay of a
    /// run that stopped at its step limit has that limit at most: each task counts in
    /// it what it counted in the recorded run, so a program that needs more steps is
    /// not the recorded one (`out_of_steps`), and one that would never end stops.
    fn step_limit(&mut self, given: Option<u64>) -> Option<u64> {
        given
    }

    /// At the end of a run that went over its step limit: the message of a divergence
    /// when that limit is the recorded run's (`step_limit`); the host has then
    /// diverged. `None` when the limit is the run's own.
    fn out_of_steps(&mut self) -> Option<String> {
        None
    }

    /// In a replay that follows a stop, at the end of the run, when every line of the
    /// trace is matched: a task that did not come to where the record lists it, and
    /// that place. The program no longer does what the recorded run did: the host has
    /// diverged.
    fn missed(&mut self) -> Option<(TaskId, Missed)> {
        None
    }

    /// In a replay that follows a stop at the step limit: the recorded error, when the
    /// replay came to the place where the recorded run stopped (every line is matched,
    /// and every task the record lists came to its operation and counted its steps).
    /// The run then ends with it, whatever its own end was. `counted` is every step
    /// the replay counted, and `frames_of` gives the frames of a task the replay
    /// stopped, as `report::trace` writes them. `Err` with the message of a divergence
    /// when the recorded run had counted another number of steps there, which a task
    /// that ended in both did with more steps or fewer, or when the task that found no
    /// steps left is in another function after the same steps; the host has then
    /// diverged.
    fn recorded_stop(
        &mut self,
        _counted: u64,
        _frames_of: &mut dyn FnMut(&TaskId) -> Option<Json>,
    ) -> Option<Result<RecordedError, String>> {
        None
    }

    /// In a replay that follows a stop, at the end of a run that did not end well and
    /// did not go over its step limit: the start of the message of a divergence when
    /// lines of the trace are not matched, which the run's own error follows; the host
    /// has then diverged.
    fn lines_unused(&mut self) -> Option<String> {
        None
    }

    /// Whether the run tells the host what each task does (`observe`): the host of
    /// `rift trace` (`crate::observe`). The run reads it once.
    fn observes(&self) -> bool {
        false
    }

    /// In a run whose host observes: `task` did `seen`.
    fn observe(&mut self, _task: &TaskId, _seen: Seen<'_>) {}

    /// Records that `task` was stopped by `cancel`: `steps` is `Some(n)` when the task
    /// started and counted `n` steps before ending, or `None` when it was cancelled
    /// before starting.
    fn task_cancelled(&mut self, _task: &TaskId, _steps: Option<u64>) {}

    /// In a replay: how `task` fared with respect to `cancel` in the recorded run.
    /// `None` in a live run.
    fn replay_cancel(&self, _task: &TaskId) -> Option<ReplayCancel> {
        None
    }

    /// In a replay: whether the trace has no unconsumed lines left for `task`.
    /// Always `true` in a live run.
    fn replay_none_left(&self, _task: &TaskId) -> bool {
        true
    }
}

/// How a task fared with respect to `cancel` in a recorded run (`Host::replay_cancel`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayCancel {
    /// The task was not cancelled in the recorded run: it ran to completion or run-stop.
    NotCancelled,
    /// The task was cancelled before it started.
    BeforeStart,
    /// The task started, counted exact `n` steps, and was then cancelled.
    AtSteps(u64),
}

/// The `TraceEntry::effect` marker for a task stopped by `cancel` (plan 109).
pub const CANCELLED_EFFECT: &str = "cancelled";

/// What a run counts by task (`Host::counts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Counting {
    /// Nothing.
    No,
    /// Each task's own steps, for the record of how the run stopped.
    Records,
    /// Each task's own steps, held to the record of how the recorded run stopped,
    /// when the trace has one.
    Follows,
}

/// What a task does before it counted its recorded steps (`Host::early`).
#[derive(Clone, Copy, Debug)]
pub enum Early<'a> {
    /// A call of the effect with these arguments.
    Effect(&'a str, &'a [Value]),
    /// An operation on the channel.
    Channel(Kind, &'a ChannelId),
    Select,
    /// The task ended.
    End,
    /// The task stopped with this run-time error.
    Error(&'a str),
    /// The task asks for a step.
    Step,
}

/// What a task does that counted its recorded steps and asks for one more
/// (`Host::at_count`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AtCount {
    /// It waits until the run stops: the recorded run stopped it at this step, or
    /// somewhere after its last one.
    Waits,
    /// The message of a divergence: the trace has a line left of the task, which the
    /// recorded task made within those steps. The host has ended.
    Diverged(String),
    /// The recorded task stopped by itself here, with its own error or in a `wait` for
    /// a task that has not ended, and this one goes on: it gets some steps more, one at
    /// a time, so that what it does with them names the divergence (`Host::early`).
    Goes,
}

/// What a listed task that is about to spawn does (`Host::spawns`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spawns {
    /// It spawns: the recorded task made this spawn, or the trace has lines left of it.
    Goes,
    /// It counted its recorded steps and the recorded task had not made this spawn: it
    /// waits until the run stops.
    Waits,
    /// The recorded task had not made this spawn and was in its own code here: the host
    /// has diverged.
    Diverged,
}

/// Where a task did not come to in a replay (`Host::missed`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Missed {
    /// The call the record lists it in, as the record has it (`send on channel #1`,
    /// `read_line`).
    Call(String),
    /// The count of steps the record lists it with.
    Steps(u64),
}

/// The state of a task that was in its own code when the run stopped.
pub const RUNNING: &str = "running";

/// The state of a task that was spawned and had not started when the run stopped.
pub const NOT_STARTED: &str = "not_started";

/// The state of the task whose run-time error stopped the run: it came to its error,
/// so in a replay a call of it that has no line left is a call the recorded run did
/// not make. A task that found no steps left is `RUNNING`: the run stopped it.
pub const ERRORED: &str = "error";

/// The state of a task that waited for another task in a `wait`.
pub const WAITS_FOR_A_TASK: &str = "wait";

/// A task that had not ended when a recorded run stopped.
#[derive(Clone, Debug, PartialEq)]
pub struct TaskStop {
    pub task: TaskId,
    /// How many lines of the trace are the task's.
    pub lines: u64,
    /// How many tasks it had spawned.
    pub spawned: u32,
    /// The steps the task itself had counted: every step its own code ran, on whichever
    /// thread and stack, and none of the tasks it waited for.
    pub steps: u64,
    /// `RUNNING`, `NOT_STARTED`, `ERRORED`, or the operation it waited in: `send`, `receive`,
    /// `receive_within`, `select`, `wait`, or the name of an effect (`sleep_ms`,
    /// `read_line`, `net_accept`).
    pub state: String,
    /// The channel of a `send`, a `receive`, or a `receive_within`, as its id is
    /// written.
    pub channel: Option<String>,
    /// The task that a task in a `wait` waited for, when the run knew it. That task is
    /// listed too, unless it ended while the run stopped.
    pub waits_for: Option<TaskId>,
    /// For a `RUNNING` task: where in its own code the stop found it, after the last
    /// step it counted: `AT_STEP`, `AT_CALL`, or `AT_ERROR`. Only the task that found
    /// no steps left may have none (`Stopped::from_json` refuses any other line).
    pub at: Option<String>,
}

/// A task in its own code asked for a step, and the run, which was stopping or out of
/// steps, gave none (`TaskStop::at`).
pub const AT_STEP: &str = "step";

/// A task in its own code came to an effect, a channel operation, or a `select`, and the
/// run, which was stopping, did not start it (`TaskStop::at`). Only a stop that comes
/// while the task holds steps finds it there. The step limit is not such a stop: a run
/// is over its limit when every task that holds steps asks for more.
pub const AT_CALL: &str = "call";

/// A task in its own code stopped with a run-time error of its own while the run was
/// stopping, so that no task holds the error (`TaskStop::at`).
pub const AT_ERROR: &str = "error";

impl TaskStop {
    /// Whether the task was in no operation that a host sees when the run stopped: in
    /// its own code, not started, or in a `wait` for a task. In a replay such a task
    /// counts its recorded steps and then waits at whatever it does next: a step, a
    /// call, or a spawn. A `wait` may go on first, when the task it waits for ended
    /// while the recorded run stopped.
    pub fn in_code(&self) -> bool {
        [RUNNING, NOT_STARTED, WAITS_FOR_A_TASK].contains(&&*self.state)
    }
}

/// How the tasks of a run stood when it stopped (`Host::stopped`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Stop {
    /// The step limit the run stopped at, or `None` when it stopped another way.
    pub step_limit: Option<u64>,
    /// The task whose error stopped the run: the entry, or the task that found no
    /// steps left.
    pub by: TaskId,
    /// The steps the run counted.
    pub steps: u64,
    /// The tasks that had not ended, in the order of their ids.
    pub tasks: Vec<TaskStop>,
}

/// The last line of the trace of a run that did not end well: how it stopped.
#[derive(Clone, Debug, PartialEq)]
pub struct Stopped {
    /// The run-time error, or `None` when the entry returned `Err` (`Trace::returned`).
    pub error: Option<String>,
    /// The frames of the error, as `report::trace` gives them and `--json` prints them.
    pub frames: Json,
    /// The frames left out (`Trap::omitted`).
    pub frames_omitted: usize,
    pub stop: Stop,
}

/// The error of a recorded run, for a replay that came to the place where it stopped
/// (`Host::recorded_stop`).
#[derive(Clone, Debug, PartialEq)]
pub struct RecordedError {
    pub message: String,
    pub frames: Json,
    pub frames_omitted: usize,
}

impl Stopped {
    fn to_json(&self) -> Json {
        let num = |n: u64| Json::Num(n.to_string());
        let mut fields = Vec::new();
        if let Some(error) = &self.error {
            fields.push(("error".to_string(), Json::Str(error.clone())));
        }
        fields.push(("by".into(), Json::Str(self.stop.by.to_string())));
        if let Some(limit) = self.stop.step_limit {
            fields.push(("step_limit".into(), num(limit)));
        }
        fields.push(("steps".into(), num(self.stop.steps)));
        fields.push(("frames".into(), self.frames.clone()));
        if self.frames_omitted > 0 {
            fields.push(("frames_omitted".into(), num(self.frames_omitted as u64)));
        }
        let tasks = (self.stop.tasks.iter())
            .map(|t| {
                let mut f = vec![
                    ("task".to_string(), Json::Str(t.task.to_string())),
                    ("lines".into(), num(t.lines)),
                    ("spawned".into(), num(t.spawned as u64)),
                    ("steps".into(), num(t.steps)),
                    ("state".into(), Json::Str(t.state.clone())),
                ];
                if let Some(c) = &t.channel {
                    f.push(("channel".into(), Json::Str(c.clone())));
                }
                if let Some(awaited) = &t.waits_for {
                    f.push(("for".into(), Json::Str(awaited.to_string())));
                }
                if let Some(at) = &t.at {
                    f.push(("at".into(), Json::Str(at.clone())));
                }
                Json::Object(f)
            })
            .collect();
        fields.push(("tasks".into(), Json::Array(tasks)));
        Json::Object(vec![("stopped".into(), Json::Object(fields))])
    }

    fn from_json(j: &Json) -> Result<Stopped, String> {
        let bad = |what: &str| format!("the `stopped` line has a bad `{what}`");
        let number = |j: &Json, k: &str| -> Result<Option<u64>, String> {
            match j.get(k) {
                None => Ok(None),
                Some(Json::Num(n)) => n.parse().map(Some).map_err(|_| bad(k)),
                Some(_) => Err(bad(k)),
            }
        };
        let text = |j: &Json, k: &str| -> Result<Option<String>, String> {
            match j.get(k) {
                None => Ok(None),
                Some(Json::Str(s)) => Ok(Some(s.clone())),
                Some(_) => Err(bad(k)),
            }
        };
        let id = |j: &Json, k: &str| -> Result<TaskId, String> {
            let t = text(j, k)?.ok_or_else(|| bad(k))?;
            TaskId::parse(&t).ok_or_else(|| bad(k))
        };
        let Some(Json::Array(listed)) = j.get("tasks") else {
            return Err(bad("tasks"));
        };
        // The error for a task with no field `k`. A line without the field cannot hold
        // the task to its place in a replay, so the line is refused.
        let lacks = |t: &Json, k: &str| {
            let task = match t.get("task") {
                Some(Json::Str(task)) => task.as_str(),
                _ => "?",
            };
            format!("the `stopped` line has no `{k}` for the task \"{task}\"")
        };
        let by = id(j, "by")?;
        let limited = number(j, "step_limit")?.is_some();
        let mut tasks = Vec::new();
        for t in listed {
            tasks.push(TaskStop {
                task: id(t, "task")?,
                lines: number(t, "lines")?.ok_or_else(|| bad("lines"))?,
                spawned: number(t, "spawned")?
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| bad("spawned"))?,
                steps: number(t, "steps")?.ok_or_else(|| lacks(t, "steps"))?,
                state: text(t, "state")?.ok_or_else(|| bad("state"))?,
                channel: text(t, "channel")?,
                waits_for: match t.get("for") {
                    None => None,
                    Some(_) => Some(id(t, "for")?),
                },
                at: text(t, "at")?,
            });
            // Where the stop found a task in its own code. Only the task that found no
            // steps left needs none: the step limit says where it was.
            let listed = tasks.last().expect("the task was pushed");
            let known = match listed.at.as_deref() {
                Some(AT_STEP | AT_CALL | AT_ERROR) => true,
                Some(_) => return Err(bad("at")),
                None => limited && listed.task == by,
            };
            if listed.state == RUNNING && !known {
                return Err(lacks(t, "at"));
            }
        }
        let frames = match j.get("frames") {
            Some(frames @ Json::Array(_)) => frames.clone(),
            _ => return Err(bad("frames")),
        };
        Ok(Stopped {
            error: text(j, "error")?,
            frames,
            frames_omitted: number(j, "frames_omitted")?.unwrap_or(0) as usize,
            stop: Stop {
                step_limit: number(j, "step_limit")?,
                by,
                steps: number(j, "steps")?.ok_or_else(|| bad("steps"))?,
                tasks,
            },
        })
    }
}

/// How a `receive_within` goes on (`Host::timed_receive`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimedReceive {
    /// As a `receive`, at this turn.
    Receive(Turn),
    /// The recorded call's time ended first: it returns `Err("timed out")` at once.
    TimedOut,
    /// The recorded run ended while the call waited: it waits until the run stops.
    Never,
}

/// The `op` of the trace line of a `receive_within` whose time ended first.
pub const TIMED_OUT_OP: &str = "timed_out";

/// An arm of a `select`, as a host that records or replays reads it (`Host::select_turn`).
#[derive(Clone, Copy, Debug)]
pub enum ArmOf<'a> {
    /// A `receive` or a `send` (`Kind`) on this channel.
    Channel(&'a ChannelId, Kind),
    /// A `wait`.
    Wait,
    /// A socket read/accept operation (`"net_accept"`, `"net_read"`, `"udp_recv"`) on this socket.
    Net(&'a crate::net::SocketId, &'static str),
}

/// How a `select` goes on (`Host::select_turn`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectTurn {
    /// The first arm that can go on.
    Any,
    /// Only the channel operation of this arm, at this turn.
    Channel { arm: usize, turn: Turn },
    /// Only the `wait` of this arm.
    Wait(usize),
    /// Only the socket operation of this arm (replayed through `Host::effect`).
    Net(usize),
    /// The `after` or `otherwise` arm, at once.
    Last,
    /// The recorded run stopped because every task waited, this select among them: it
    /// waits until the run stops the same way, and is listed.
    Waits,
    /// The recorded run ended another way while the select waited: it waits until the
    /// run stops, as a call of the network with no line left does (`Begun::Never`).
    Never,
}

/// What a `select` took that is no channel operation (`Host::select_took`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Took {
    /// The `wait` arm at this place among the arms, from 0.
    Wait(usize),
    After,
    Otherwise,
}

/// The `effect` of the trace line of a `select` that took an arm that is no channel
/// operation: `{"effect":"select","args":["after"],"result":null}`, `["otherwise"]`, or
/// `["wait",2]` with the number of the arm among the select's arms, from 1. No effect of
/// the prelude has this name: `select` is a keyword.
pub const SELECT: &str = "select";

impl Took {
    /// The `args` of the trace line.
    fn args(self) -> Vec<TraceArg> {
        let values = match self {
            Took::Wait(arm) => vec![Value::text("wait"), Value::Int(arm as i64 + 1)],
            Took::After => vec![Value::text("after")],
            Took::Otherwise => vec![Value::text("otherwise")],
        };
        values.into_iter().map(TraceArg::Value).collect()
    }

    /// What the `args` of a `select` line say, or `None` when they are no such line's.
    pub fn of_args(args: &[TraceArg]) -> Option<Took> {
        use TraceArg::Value as V;
        match args {
            [V(Value::Text(t)), V(Value::Int(arm))] if t.as_str() == "wait" && *arm >= 1 => {
                Some(Took::Wait(*arm as usize - 1))
            }
            [V(Value::Text(t))] if t.as_str() == "after" => Some(Took::After),
            [V(Value::Text(t))] if t.as_str() == "otherwise" => Some(Took::Otherwise),
            _ => None,
        }
    }
}

/// How the run makes the calls of the `net` effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sockets {
    /// The host answers each call in `begin`, as any other effect: a replay with the
    /// recorded result, a host that refuses effects with its refusal.
    Host,
    /// The run opens real sockets and performs each call itself, without the host's lock
    /// (`tasks::Here::net`). With `record`, it gives each call's end to `Host::end`,
    /// which writes its trace line. Such a run performs `sleep_ms` itself too
    /// (`tasks::Here::sleep`), with its timers, and gives its end to `Host::end` the same
    /// way; a host that answers every effect at once gets `sleep_ms` as any effect, and a
    /// replay answers it without sleeping.
    Live { record: bool },
}

/// The effects that may wait for the world, the slow effects, each with its kind. Every
/// other effect (`print`, `eprint`, `set_exit_status`, `program_args`, `env_get`,
/// `now_ms`, `random_below`) is short. The run performs the calls of the network and
/// `sleep_ms` itself (`Sockets::Live`).
pub const SLOW: &[(&str, Slow)] = &[
    ("read_line", Slow::Waits),
    ("read_stdin_within", Slow::Waits),
    ("process_run", Slow::Waits),
    ("process_run_in", Slow::Waits),
    ("file_read", Slow::Fs),
    ("file_write", Slow::Fs),
    ("file_append", Slow::Fs),
    ("file_read_bytes", Slow::Fs),
    ("file_write_bytes", Slow::Fs),
    ("file_append_bytes", Slow::Fs),
    ("file_exists", Slow::Fs),
    ("file_remove", Slow::Fs),
    ("dir_list", Slow::Fs),
    ("dir_create", Slow::Fs),
];

/// The row of `SLOW` for the effect `name`: its name there and its kind. `None` for an
/// effect that is not slow.
pub fn slow(name: &str) -> Option<(&'static str, Slow)> {
    SLOW.iter().copied().find(|&(slow, _)| slow == name)
}

/// How long a slow effect may wait, which decides when its task leaves its thread
/// (`tasks::Here::effect`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slow {
    /// It waits for something outside the program for as long as that takes: a line of
    /// input, a process. Its task leaves its thread whenever other work exists, on every
    /// thread count.
    Waits,
    /// A file system call, which most often ends in microseconds. Its task leaves its
    /// thread once the run overlaps (`tasks::Run::overlaps`).
    Fs,
}

/// How `Host::begin` began an effect.
pub enum Begun {
    /// The effect is done: its result.
    Done(Result<Value, String>),
    /// The effect waits for the world: the run performs this without the host, then gives
    /// its result to `Host::end`.
    Perform(Perform),
    /// The effect never ends: in a replay of a run that did not end well, a call that
    /// has no line left and that waited when the recorded run stopped, or that the
    /// recorded run stopped its task before (`ReplayHost::past`). Its task waits until
    /// the run stops.
    Never,
}

/// The part of a slow effect that waits for the world: the system call. It owns
/// everything it reads (a `'static` closure), so it runs on any thread while the host
/// serves other tasks.
pub struct Perform {
    call: Box<PerformFn>,
    kind: Slow,
}

type PerformFn = dyn FnOnce(&Cancel) -> Result<Value, String> + Send;

impl Perform {
    pub fn new(
        kind: Slow,
        f: impl FnOnce(&Cancel) -> Result<Value, String> + Send + 'static,
    ) -> Perform {
        Perform {
            call: Box::new(f),
            kind,
        }
    }

    /// How long the effect may wait.
    pub fn kind(&self) -> Slow {
        self.kind
    }

    /// Performs the effect. When `cancel` is stopped meanwhile, the run no longer waits
    /// for the result, and a child process the effect started is killed.
    pub fn run(self, cancel: &Cancel) -> Result<Value, String> {
        (self.call)(cancel)
    }
}

/// What a stop of the run does to a slow effect that runs (`Cancel::stop`): a child
/// process that `process_run` started is killed, and one not started yet is not started.
/// Any other system call runs to its end, and the run drops its result.
#[derive(Default)]
pub struct Cancel {
    state: Mutex<CancelState>,
}

#[derive(Default)]
struct CancelState {
    stopped: bool,
    /// The child process the effect runs, from its start until it exited and before it is
    /// reaped: until then its id names no other process.
    child: Option<u32>,
    /// True when the Unix child was placed in its own process group (`setpgid(0, 0)`)
    /// for a VM timeout, so `stop` can terminate the child's descendant tree safely.
    #[cfg(unix)]
    own_pgrp: bool,
}

impl Cancel {
    /// The run stopped: kills the active child process (and its process group / tree when
    /// isolated by a timeout) the effect runs, if any.
    pub fn stop(&self) {
        #[cfg(unix)]
        {
            // Keep `self.state` held through `libc::kill` so `wait` cannot clear `s.child`
            // and reap the PID before signalling finishes (preventing PID-reuse races).
            let mut s = lock(&self.state);
            s.stopped = true;
            if let Some(pid) = s.child {
                // SAFETY: `kill` has no memory precondition. The lock is held and `wait`
                // uses `WNOWAIT` until it clears `s.child`, so `pid` is still this child.
                unsafe {
                    if s.own_pgrp {
                        crate::proc_tree::kill_descendants(pid);
                        libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
                    }
                    libc::kill(pid as libc::pid_t, libc::SIGKILL);
                }
            }
        }
        #[cfg(not(unix))]
        {
            let pid = {
                let mut s = lock(&self.state);
                s.stopped = true;
                s.child
            };
            #[cfg(windows)]
            if let Some(pid) = pid {
                let _ = std::process::Command::new("taskkill")
                    .args(["/F", "/T", "/PID", &pid.to_string()])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
            #[cfg(not(windows))]
            let _ = pid;
        }
    }

    /// Whether `stop` has been called on this cancel token.
    pub(crate) fn is_stopped(&self) -> bool {
        lock(&self.state).stopped
    }

    /// Starts `command`, unless the run stopped.
    fn spawn(
        &self,
        command: &mut std::process::Command,
        #[cfg_attr(not(unix), allow(unused_variables))] own_pgrp: bool,
    ) -> std::io::Result<std::process::Child> {
        let mut s = lock(&self.state);
        if s.stopped {
            return Err(std::io::Error::other("the run stopped"));
        }
        let child = command.spawn()?;
        s.child = Some(child.id());
        #[cfg(unix)]
        {
            s.own_pgrp = own_pgrp;
        }
        Ok(child)
    }

    /// Waits until `child`, which `spawn` started, exits, and reaps it.
    /// A child that led a group of its own and left other processes in it is given to
    /// `left` in place of being reaped.
    fn wait(
        &self,
        child: &mut std::process::Child,
        #[cfg_attr(not(unix), allow(unused_variables))] left: &LeftBehind,
    ) -> std::io::Result<std::process::ExitStatus> {
        #[cfg(unix)]
        loop {
            // SAFETY: `siginfo_t` is a C struct of integers and pointers, for which all
            // zeros is a value, and `waitid` writes only into it.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            // Waits without reaping (`WNOWAIT`): the id stays the child's until `stop`
            // can no longer kill it.
            // SAFETY: `info` is a valid place for `waitid` to write.
            let r = unsafe {
                libc::waitid(
                    libc::P_PID,
                    child.id() as libc::id_t,
                    &mut info,
                    libc::WEXITED | libc::WNOWAIT,
                )
            };
            // On an error other than an interrupt, `Child::wait` below reports it.
            if r == 0 {
                let mut s = lock(&self.state);
                if s.own_pgrp && !s.stopped && LeftBehind::has_others(child.id()) {
                    s.child = None;
                    left.keep(child.id());
                    return Ok(child_status(&info));
                }
                break;
            }
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                break;
            }
        }
        lock(&self.state).child = None;
        child.wait()
    }
}

/// The status that `info`, which `waitid` wrote for a child that ended, stands for: the
/// word of `wait` has the exit code in its second byte, or the signal in its first.
#[cfg(unix)]
fn child_status(info: &libc::siginfo_t) -> std::process::ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    // SAFETY: `waitid` wrote `info` for a child, so it has the fields of `SIGCHLD`.
    let status = unsafe { info.si_status() };
    std::process::ExitStatus::from_raw(match info.si_code {
        libc::CLD_EXITED => (status & 0xff) << 8,
        _ => status & 0x7f,
    })
}

/// The longest `Bytes` that a trace keeps as an argument of an effect. A program that draws
/// passes hundreds of kilobytes to the GPU for every frame, and a replay reads an argument
/// only to compare it.
pub const MOST_ARGUMENT_BYTES: usize = 1024;

/// An argument of an effect as a trace keeps it.
#[derive(Clone, Debug, PartialEq)]
pub enum TraceArg {
    Value(Value),
    /// A `Bytes` longer than `MOST_ARGUMENT_BYTES`: `{"bytes_sha256":"...","length":N}`. A
    /// result is always whole, because a replay gives it to the program.
    Digest {
        length: usize,
        sha256: [u8; 32],
    },
}

impl From<&Value> for TraceArg {
    fn from(v: &Value) -> TraceArg {
        match v {
            Value::Bytes(b) if b.as_slice().len() > MOST_ARGUMENT_BYTES => TraceArg::Digest {
                length: b.as_slice().len(),
                sha256: crate::pkg::sha256(b.as_slice()),
            },
            _ => TraceArg::Value(detached(v)),
        }
    }
}

impl TraceArg {
    /// The value, or `None` when the trace has only its digest.
    pub fn value(&self) -> Option<&Value> {
        match self {
            TraceArg::Value(v) => Some(v),
            TraceArg::Digest { .. } => None,
        }
    }

    /// Whether the program's argument `v` is the recorded one. A trace from before digests
    /// has a long `Bytes` whole, so the form is that of the trace, not of the length.
    fn is(&self, v: &Value) -> bool {
        match (self, v) {
            (TraceArg::Value(recorded), _) => recorded == v,
            (TraceArg::Digest { length, sha256 }, Value::Bytes(b)) => {
                b.as_slice().len() == *length && crate::pkg::sha256(b.as_slice()) == *sha256
            }
            (TraceArg::Digest { .. }, _) => false,
        }
    }

    pub fn to_json(&self) -> Json {
        match self {
            TraceArg::Value(v) => encode_value(v),
            TraceArg::Digest { length, sha256 } => Json::Object(vec![
                (
                    "bytes_sha256".into(),
                    Json::Str(crate::pkg::hex_of_digest(sha256)),
                ),
                ("length".into(), Json::Num(length.to_string())),
            ]),
        }
    }

    fn from_json(j: &Json) -> Result<TraceArg, String> {
        if let Json::Object(fields) = j
            && let [(k, Json::Str(hex)), (l, Json::Num(length))] = fields.as_slice()
            && k == "bytes_sha256"
            && l == "length"
        {
            let sha256 = crate::pkg::digest_of_hex(hex);
            return match (sha256, length.parse()) {
                (Some(sha256), Ok(length)) => Ok(TraceArg::Digest { length, sha256 }),
                _ => Err(format!("bad digest in trace: {j}")),
            };
        }
        decode_value(j).map(TraceArg::Value)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TraceEntry {
    /// The task that made the effect.
    pub task: TaskId,
    /// The effect, or for a channel operation its name (`Kind::name`).
    pub effect: String,
    pub args: Vec<TraceArg>,
    /// The value the effect returned, or the error that stopped the program. `Unit` for a
    /// channel operation.
    pub result: Result<Value, String>,
    /// For a channel operation: the channel and the operation's number in its order. A
    /// `receive_within` whose time ended first has the effect `TIMED_OUT_OP` and the
    /// number 0: it took no place in the order.
    pub channel: Option<(ChannelId, u64)>,
}

impl TraceEntry {
    /// The line as replay shows it in a divergence.
    fn shown(&self) -> String {
        match &self.channel {
            Some((id, _)) if self.effect == TIMED_OUT_OP => {
                format!("receive_within timed out on channel {id}")
            }
            Some((id, n)) => format!("{} #{n} on channel {id}", self.effect),
            None => show_recorded(&self.effect, &self.args),
        }
    }
}

/// What a task that spawned a task did, in the message of a divergence
/// (`ReplayHost::diverged_early`).
const SPAWNED: &str = "spawned a task";

/// What an entry returned: `Unit` or `Ok`, or `Err` with its text.
#[derive(Clone, Debug, PartialEq)]
pub enum Returned {
    Ok,
    Err(String),
}

impl Returned {
    /// The result of an entry that returns `Unit` or `Result<Unit, Text>`.
    pub fn of_value(value: &Value) -> Returned {
        match value {
            Value::Variant(1, Some(fields)) => Returned::Err(fields[0].as_text().to_string()),
            _ => Returned::Ok,
        }
    }

    /// The text for the `returned_error` field, or `None` for `Ok`.
    pub fn error(&self) -> Option<&str> {
        match self {
            Returned::Ok => None,
            Returned::Err(text) => Some(text),
        }
    }

    pub fn to_json(&self) -> Json {
        match self {
            Returned::Ok => Json::Object(vec![("ok".into(), Json::Bool(true))]),
            Returned::Err(text) => Json::Object(vec![("error".into(), Json::Str(text.clone()))]),
        }
    }

    fn from_json(j: &Json) -> Result<Returned, String> {
        match j {
            Json::Object(f) => match f.as_slice() {
                [(k, Json::Bool(true))] if k == "ok" => Ok(Returned::Ok),
                [(k, Json::Str(text))] if k == "error" => Ok(Returned::Err(text.clone())),
                _ => Err(format!("the trace header has a bad `returned`: {j}")),
            },
            _ => Err(format!("the trace header has a bad `returned`: {j}")),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Trace {
    pub entry: String,
    /// Hash of the program source at record time.
    pub program: String,
    pub entries: Vec<TraceEntry>,
    /// What the entry returned, when the run ended normally. `None` for a run that
    /// stopped with a run-time error, and for a trace recorded before this was kept.
    pub returned: Option<Returned>,
    /// The run stopped because every task waited and none could go on. A replay of
    /// such a run stops the same way; any other replay in which every task waits
    /// diverged.
    pub waiting: bool,
    /// How the run stopped, when it did not end well and could write it: the last line
    /// of the trace. `None` for a run that ended well, a run ended from outside, and a
    /// trace from before this was kept: a replay of such a trace cannot tell a call that
    /// waited when the run stopped from a call the recorded run never made.
    pub stopped: Option<Stopped>,
}

/// Performs real effects. Optionally records each one.
pub struct LiveHost<W: Write> {
    out: W,
    rng: u64,
    /// What `program_args` returns.
    args: Vec<String>,
    /// What `read_line` and `read_stdin_within` read.
    input: Input,
    exit_status: u8,
    /// Saved terminal attributes when `term_raw_enter` is active; restored on `Drop`.
    raw_mode: RawModeGuard,
    /// Optional runtime capability sandbox.
    sandbox: Option<Arc<crate::sandbox::Sandbox>>,
    /// What finished child processes left running, for a run with a time limit.
    left: Arc<LeftBehind>,
    pub recorded: Option<Vec<TraceEntry>>,
    /// How the tasks stood when the run stopped (`Host::stopped`), when it records and
    /// did not end well.
    pub stop: Option<Stop>,
}

impl<W: Write> LiveHost<W> {
    pub fn new(out: W, record: bool) -> LiveHost<W> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        let seed = nanos ^ (std::process::id() as u64).rotate_left(32);
        LiveHost {
            out,
            rng: seed | 1,
            args: Vec::new(),
            input: Input::Stdin,
            exit_status: 0,
            raw_mode: RawModeGuard::default(),
            sandbox: None,
            left: Arc::default(),
            recorded: record.then(Vec::new),
            stop: None,
        }
    }

    /// Makes `read_line` read this text instead of the process's standard input.
    pub fn with_input(mut self, text: String) -> LiveHost<W> {
        self.input = Input::Text(std::io::Cursor::new(text));
        self
    }

    /// Makes `read_line` read from `reader` instead of the process's standard input. A
    /// read may wait, as a read of standard input does: a test gives a pipe here.
    pub fn with_reader(mut self, reader: impl Read + Send + 'static) -> LiveHost<W> {
        let reader: Box<dyn BufRead + Send> = Box::new(std::io::BufReader::new(reader));
        self.input = Input::Reader(Arc::new(Mutex::new(reader)));
        self
    }

    /// Sets the arguments that `program_args` returns.
    pub fn with_args(mut self, args: Vec<String>) -> LiveHost<W> {
        self.args = args;
        self
    }

    /// Attaches a runtime capability sandbox enforced on all live effects and FFI calls.
    pub fn with_sandbox(mut self, sandbox: crate::sandbox::Sandbox) -> LiveHost<W> {
        if !sandbox.is_empty() {
            self.sandbox = Some(Arc::new(sandbox));
        }
        self
    }

    fn next_random(&mut self) -> u64 {
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

impl<W: Write> LiveHost<W> {
    fn perform(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        if let Some(sb) = &self.sandbox {
            sb.check_effect_allowed(name)?;
        }
        Ok(match name {
            "print" => {
                writeln!(self.out, "{}", args[0].as_text())
                    .map_err(|e| format!("cannot write output: {e}"))?;
                Value::Unit
            }
            "print_raw" => {
                write!(self.out, "{}", args[0].as_text())
                    .and_then(|()| self.out.flush())
                    .map_err(|e| format!("cannot write output: {e}"))?;
                Value::Unit
            }
            "term_size" => match query_term_size() {
                Some((cols, rows)) => some(Value::Record(
                    vec![Value::Int(cols), Value::Int(rows)].into(),
                )),
                None => none(),
            },
            "term_raw_enter" => {
                if !matches!(self.input, Input::Stdin) {
                    io_result(Err("standard input is not a terminal".to_string()))
                } else {
                    io_result(self.raw_mode.enter().map(|()| Value::Unit))
                }
            }
            "term_raw_exit" => io_result(self.raw_mode.exit().map(|()| Value::Unit)),
            "now_ms" => {
                let ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as i64);
                Value::Int(ms)
            }
            "random_below" => {
                let limit = args[0].as_int();
                if limit <= 0 {
                    return Err(bad_limit(limit));
                }
                Value::Int((self.next_random() % limit as u64) as i64)
            }
            "random_bytes" => {
                let count = args[0].as_int();
                if !(0..=MAX_RANDOM_BYTES).contains(&count) {
                    return Err(bad_random_bytes_count(count));
                }
                let mut buf = vec![0u8; count as usize];
                crate::ed25519::fill_random_bytes(&mut buf)?;
                Value::Bytes(crate::value::Bytes::from_slice(&buf))
            }
            "eprint" => {
                write_stderr(&mut self.out, args[0].as_text())?;
                Value::Unit
            }
            // A text in memory: the read never waits. Any other input is read by
            // `perform_slow`.
            "read_line" if matches!(self.input, Input::Text(_)) => {
                self.out
                    .flush()
                    .map_err(|e| format!("cannot write output: {e}"))?;
                let Input::Text(input) = &mut self.input else {
                    unreachable!("the input is a text")
                };
                let mut line = String::new();
                let read = input.read_line(&mut line);
                line_read(read, line)?
            }
            "read_stdin_within" if matches!(self.input, Input::Text(_)) => {
                let max = args[0].as_int();
                if max < 1 {
                    return Err(net::bad_max("read_stdin_within", max));
                }
                self.out
                    .flush()
                    .map_err(|e| format!("cannot write output: {e}"))?;
                let Input::Text(input) = &mut self.input else {
                    unreachable!("the input is a text")
                };
                let cap = usize::try_from(max)
                    .unwrap_or(usize::MAX)
                    .min(net::MOST_READ);
                let mut buf = vec![0u8; cap];
                match input.read(&mut buf) {
                    Ok(n) => {
                        io_result(Ok(Value::Bytes(crate::value::Bytes::from_slice(&buf[..n]))))
                    }
                    Err(e) => io_result(Err(format!(
                        "cannot read standard input: {}",
                        io_message(&e)
                    ))),
                }
            }
            "set_exit_status" => {
                let status = args[0].as_int();
                self.exit_status = exit_status(status)?;
                Value::Unit
            }
            "program_args" => Value::List(self.args.iter().map(|a| Value::text(a)).collect()),
            "env_get" => {
                let var = args[0].as_text();
                if let Some(sb) = &self.sandbox
                    && !sb.check_env_get(var)?
                {
                    none()
                } else {
                    match std::env::var(var) {
                        Ok(v) => some(Value::text(&v)),
                        Err(_) => none(),
                    }
                }
            }
            "c_alloc" => crate::ffi::c_alloc(args[0].as_int())?,
            "c_free" => crate::ffi::c_free(args[0].as_int() as u64),
            "c_read_u64" => crate::ffi::c_read_u64(args[0].as_int() as u64, args[1].as_int())?,
            "c_write_u64" => crate::ffi::c_write_u64(
                args[0].as_int() as u64,
                args[1].as_int(),
                args[2].as_int() as u64,
            )?,
            "c_read_bytes" => crate::ffi::c_read_bytes(args[0].as_int() as u64, args[1].as_int())?,
            "c_write_bytes" => crate::ffi::c_write_bytes(
                args[0].as_int() as u64,
                args[1].as_int(),
                args[2].as_bytes().as_slice(),
            )?,
            "c_read_text" => crate::ffi::c_read_text(args[0].as_int() as u64)?,
            other => return Err(format!("the runtime has no effect `{other}`")),
        })
    }

    /// Begins effect `name` with `args`: a short effect, and `read_line` of a text in
    /// memory, is done at once; any other slow effect is a `Perform` of `perform_slow`.
    fn begin_live(&mut self, name: &str, args: &[Value]) -> Begun {
        if let Some(sb) = &self.sandbox
            && let Err(e) = sb.check_effect_allowed(name)
        {
            return Begun::Done(Err(e));
        }
        let Some((slow, kind)) = slow(name) else {
            return Begun::Done(self.perform(name, args));
        };
        if matches!(slow, "read_line" | "read_stdin_within") && matches!(self.input, Input::Text(_))
        {
            return Begun::Done(self.perform(name, args));
        }
        // The output written before the program waits for the world goes out first: a
        // prompt before a read, and a log line before a process, which may run long.
        if kind == Slow::Waits
            && let Err(e) = self.out.flush()
        {
            return Begun::Done(Err(format!("cannot write output: {e}")));
        }
        let reader = match &self.input {
            Input::Reader(r) => Some(Arc::clone(r)),
            Input::Stdin | Input::Text(_) => None,
        };
        let sandbox = self.sandbox.clone();
        let left = Arc::clone(&self.left);
        let args = args.to_vec();
        Begun::Perform(Perform::new(kind, move |cancel| {
            perform_slow(
                slow,
                &args,
                reader.as_deref(),
                sandbox.as_deref(),
                &left,
                cancel,
            )
        }))
    }

    /// Writes the trace line of effect `name` of `task`, when the host records.
    fn record(
        &mut self,
        task: &TaskId,
        name: &str,
        args: &[Value],
        result: &Result<Value, String>,
    ) {
        if let Some(rec) = &mut self.recorded {
            rec.push(TraceEntry {
                task: task.clone(),
                effect: name.to_string(),
                args: args.iter().map(TraceArg::from).collect(),
                result: result.as_ref().map(detached).map_err(String::clone),
                channel: None,
            });
        }
    }
}

/// `v` as a trace keeps it: a listener or a connection as its id and kind only
/// (`net::Socket::recorded`), so that the recording does not hold the socket open after
/// the program let go of it. A socket inside a record, a case, a list, or a map value is
/// kept the same way. The prelude's effects hold a socket only as `Result<Conn, Text>`
/// and `Result<Listener, Text>`, and the types of their parameters and results are
/// fixed, so the depth of `v` is bounded by those types.
pub fn detached(v: &Value) -> Value {
    if let Some(s) = v.opaque::<net::Socket>() {
        return Value::handle(net::Socket::recorded(s.id().clone(), s.kind()));
    }
    if !holds_socket(v) {
        return v.clone();
    }
    match v {
        Value::Variant(tag, Some(fields)) => {
            Value::variant(*tag, fields.iter().map(detached).collect::<Vec<_>>())
        }
        Value::Record(fields) => {
            Value::Record(fields.iter().map(detached).collect::<Vec<_>>().into())
        }
        Value::List(items) => Value::List(items.iter().map(|x| detached(&x)).collect()),
        Value::Map(m) => {
            let mut out = Map::with_capacity(m.len());
            let data = out.make_mut();
            for (k, x) in m.iter() {
                data.insert(Key(k.clone()), detached(x));
            }
            Value::Map(out)
        }
        other => other.clone(),
    }
}

/// Whether `v` is a socket or a value that holds one.
fn holds_socket(v: &Value) -> bool {
    match v {
        Value::Handle(h) => h.get::<net::Socket>().is_some(),
        Value::Variant(_, Some(fields)) | Value::Record(fields) => fields.iter().any(holds_socket),
        Value::List(items) => items.iter().any(|x| holds_socket(&x)),
        Value::Map(m) => m.iter().any(|(_, x)| holds_socket(x)),
        _ => false,
    }
}

/// Performs slow effect `name` with `args`, with what it owns: `read_line` reads `reader`,
/// or the process's standard input when it is `None`. A stop of the run (`cancel`) kills
/// the process `process_run` and `process_run_in` run.
fn perform_slow(
    name: &str,
    args: &[Value],
    reader: Option<&Mutex<Box<dyn BufRead + Send>>>,
    sandbox: Option<&crate::sandbox::Sandbox>,
    left: &LeftBehind,
    cancel: &Cancel,
) -> Result<Value, String> {
    if let Some(sb) = sandbox {
        sb.check_effect_allowed(name)?;
    }
    let resolve_fs = |raw: &str| -> Result<std::path::PathBuf, String> {
        match sandbox {
            Some(sb) => sb.resolve_fs_path(name, raw),
            None => Ok(std::path::PathBuf::from(raw)),
        }
    };
    Ok(match name {
        "read_line" => {
            let mut line = String::new();
            let read = match reader {
                Some(r) => lock(r).read_line(&mut line),
                None => read_stdin_line(&mut line),
            };
            line_read(read, line)?
        }
        "read_stdin_within" => {
            let max = args[0].as_int();
            if max < 1 {
                return Err(net::bad_max("read_stdin_within", max));
            }
            let ms = args[1].as_int();
            let cap = usize::try_from(max)
                .unwrap_or(usize::MAX)
                .min(net::MOST_READ);
            match reader {
                Some(_) => io_result(Err(
                    "cannot read standard input: custom reader does not support timed reads"
                        .to_string(),
                )),
                None => io_result(poll_stdin_within(cap, ms, cancel)),
            }
        }
        "file_read" => {
            let raw = args[0].as_text();
            let path = resolve_fs(raw)?;
            io_result(read::Format::Text.file(&path, raw))
        }
        "file_write" => {
            let raw = args[0].as_text();
            let path = resolve_fs(raw)?;
            fs_unit(std::fs::write(&path, args[1].as_text()), "write", raw)
        }
        "file_append" => {
            let raw = args[0].as_text();
            let path = resolve_fs(raw)?;
            let appended = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(&path)
                .and_then(|mut f| f.write_all(args[1].as_text().as_bytes()));
            fs_unit(appended, "append to", raw)
        }
        "file_read_bytes" => {
            let raw = args[0].as_text();
            let path = resolve_fs(raw)?;
            io_result(read::Format::Bytes.file(&path, raw))
        }
        "file_write_bytes" => {
            let raw = args[0].as_text();
            let path = resolve_fs(raw)?;
            let content = args[1].as_bytes().as_slice();
            fs_unit(std::fs::write(&path, content), "write", raw)
        }
        "file_append_bytes" => {
            let raw = args[0].as_text();
            let path = resolve_fs(raw)?;
            let appended = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(&path)
                .and_then(|mut f| f.write_all(args[1].as_bytes().as_slice()));
            fs_unit(appended, "append to", raw)
        }
        "file_exists" => {
            let raw = args[0].as_text();
            let path = resolve_fs(raw)?;
            Value::Bool(path.exists())
        }
        "file_remove" => {
            let raw = args[0].as_text();
            let path = match sandbox {
                Some(sb) => sb.resolve_fs_remove_path(raw)?,
                None => std::path::PathBuf::from(raw),
            };
            fs_unit(std::fs::remove_file(&path), "remove", raw)
        }
        "dir_list" => {
            let raw = args[0].as_text();
            let path = resolve_fs(raw)?;
            io_result(list_dir(&path).map_err(|e| failed("list", raw, e)))
        }
        "dir_create" => {
            let raw = args[0].as_text();
            let path = resolve_fs(raw)?;
            fs_unit(std::fs::create_dir_all(&path), "create", raw)
        }
        "process_run" => {
            let program = args[0].as_text();
            let cwd_override = sandbox.and_then(|sb| sb.fs_root.as_deref());
            let own_pgrp = sandbox.and_then(|sb| sb.timeout_ms).is_some();
            io_result(run_process(
                program,
                args[1].as_list().values(),
                cwd_override,
                own_pgrp,
                left,
                cancel,
            ))
        }
        "process_run_in" => {
            let raw_dir = args[0].as_text();
            let dir = match sandbox {
                Some(sb) => sb.confine_path("process_run_in", raw_dir, false)?,
                None => std::path::PathBuf::from(raw_dir),
            };
            let program = args[1].as_text();
            let own_pgrp = sandbox.and_then(|sb| sb.timeout_ms).is_some();
            io_result(run_process(
                program,
                args[2].as_list().values(),
                Some(dir.as_path()),
                own_pgrp,
                left,
                cancel,
            ))
        }
        other => return Err(format!("the runtime has no effect `{other}`")),
    })
}

/// Writes a line to standard error after flushing `out`, so the two streams keep
/// program order.
fn write_stderr(out: &mut impl Write, text: &str) -> Result<(), String> {
    out.flush()
        .map_err(|e| format!("cannot write output: {e}"))?;
    writeln!(std::io::stderr(), "{text}")
        .map_err(|e| format!("cannot write to standard error: {e}"))
}

/// Process-wide exclusive ownership flag for raw terminal mode so two `LiveHost`s
/// sharing process stdio cannot overwrite each other's saved terminal snapshot.
#[cfg(any(unix, windows))]
static RAW_MODE_HELD: AtomicBool = AtomicBool::new(false);

/// Saved terminal state for `term_raw_enter` / `term_raw_exit`, automatically restored on run end and `Drop`.
#[derive(Default)]
struct RawModeGuard {
    #[cfg(unix)]
    saved: Option<(libc::c_int, libc::termios)>,
    #[cfg(windows)]
    saved_in: Option<(isize, u32)>,
    #[cfg(windows)]
    saved_out: Option<(isize, u32)>,
}

impl RawModeGuard {
    fn enter(&mut self) -> Result<(), String> {
        #[cfg(unix)]
        {
            if self.saved.is_some() {
                return Ok(());
            }
            if RAW_MODE_HELD
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return Err("terminal is already in raw mode".to_string());
            }
            // SAFETY: `isatty` takes an fd and performs no memory access.
            if unsafe { libc::isatty(libc::STDIN_FILENO) } == 0 {
                RAW_MODE_HELD.store(false, Ordering::Release);
                return Err("standard input is not a terminal".to_string());
            }
            // Retain a dedicated dup of the terminal fd so restoration targets the exact
            // terminal that entered raw mode even if fd 0 is later redirected.
            // SAFETY: `fcntl(F_DUPFD_CLOEXEC)` duplicates a valid open descriptor.
            let fd = unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_DUPFD_CLOEXEC, 0) };
            if fd < 0 {
                RAW_MODE_HELD.store(false, Ordering::Release);
                return Err(format!(
                    "cannot duplicate terminal descriptor: {}",
                    io_message(&std::io::Error::last_os_error())
                ));
            }
            // SAFETY: `libc::termios` is a plain C struct; zero-initializing before `tcgetattr` is valid.
            let mut orig: libc::termios = unsafe { std::mem::zeroed() };
            // SAFETY: `orig` is a valid mutable pointer to `libc::termios` and `fd` is open.
            if unsafe { libc::tcgetattr(fd, &mut orig) } != 0 {
                let err = std::io::Error::last_os_error();
                // SAFETY: `fd` is our private duplicated descriptor.
                unsafe { libc::close(fd) };
                RAW_MODE_HELD.store(false, Ordering::Release);
                return Err(format!("cannot read terminal mode: {}", io_message(&err)));
            }
            let mut raw = orig;
            // SAFETY: `raw` is a valid initialized `libc::termios`.
            unsafe { libc::cfmakeraw(&mut raw) };
            raw.c_cc[libc::VMIN] = 1;
            raw.c_cc[libc::VTIME] = 0;
            // SAFETY: `raw` is a valid initialized `libc::termios` and `fd` is open.
            if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } != 0 {
                let err = std::io::Error::last_os_error();
                // SAFETY: `fd` is our private duplicated descriptor.
                unsafe { libc::close(fd) };
                RAW_MODE_HELD.store(false, Ordering::Release);
                return Err(format!(
                    "cannot set raw terminal mode: {}",
                    io_message(&err)
                ));
            }
            self.saved = Some((fd, orig));
            Ok(())
        }
        #[cfg(windows)]
        {
            if self.saved_in.is_some() {
                return Ok(());
            }
            if RAW_MODE_HELD
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return Err("terminal is already in raw mode".to_string());
            }
            const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
            const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
            const ENABLE_PROCESSED_INPUT: u32 = 0x0001;
            const ENABLE_LINE_INPUT: u32 = 0x0002;
            const ENABLE_ECHO_INPUT: u32 = 0x0004;
            const ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x0200;
            const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
            // SAFETY: Win32 console API calls on valid standard handles and stack locals.
            unsafe {
                let h_in = win_tty::GetStdHandle(STD_INPUT_HANDLE);
                if h_in == 0 || h_in == -1 {
                    RAW_MODE_HELD.store(false, Ordering::Release);
                    return Err("standard input is not a terminal".to_string());
                }
                let mut orig_mode: u32 = 0;
                if win_tty::GetConsoleMode(h_in, &mut orig_mode) == 0 {
                    RAW_MODE_HELD.store(false, Ordering::Release);
                    return Err("standard input is not a terminal".to_string());
                }
                let raw_mode = (orig_mode
                    & !(ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT))
                    | ENABLE_VIRTUAL_TERMINAL_INPUT;
                if win_tty::SetConsoleMode(h_in, raw_mode) == 0 {
                    let err = std::io::Error::last_os_error();
                    RAW_MODE_HELD.store(false, Ordering::Release);
                    return Err(format!(
                        "cannot set raw terminal mode: {}",
                        io_message(&err)
                    ));
                }
                // Best-effort enable ANSI escape processing on stdout, saving the original
                // mode so `exit` / `Drop` restores it cleanly.
                let h_out = win_tty::GetStdHandle(STD_OUTPUT_HANDLE);
                if h_out != 0 && h_out != -1 {
                    let mut out_mode: u32 = 0;
                    if win_tty::GetConsoleMode(h_out, &mut out_mode) != 0
                        && (out_mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING) == 0
                        && win_tty::SetConsoleMode(
                            h_out,
                            out_mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING,
                        ) != 0
                    {
                        self.saved_out = Some((h_out, out_mode));
                    }
                }
                self.saved_in = Some((h_in, orig_mode));
                Ok(())
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            Err("raw terminal mode is not supported on this platform".to_string())
        }
    }

    fn exit(&mut self) -> Result<(), String> {
        #[cfg(unix)]
        {
            let Some((fd, orig)) = self.saved else {
                return Ok(());
            };
            // Retain `self.saved` and `RAW_MODE_HELD` until `tcsetattr` confirms success so
            // a subsequent `term_raw_exit` call or `Drop` can retry restoration.
            // SAFETY: `orig` is the valid `libc::termios` saved by `enter` for open `fd`.
            if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &orig) } != 0 {
                return Err(format!(
                    "cannot restore terminal mode: {}",
                    io_message(&std::io::Error::last_os_error())
                ));
            }
            // SAFETY: `fd` is our private duplicated descriptor from `enter`.
            unsafe { libc::close(fd) };
            self.saved = None;
            RAW_MODE_HELD.store(false, Ordering::Release);
            Ok(())
        }
        #[cfg(windows)]
        {
            if self.saved_in.is_none() && self.saved_out.is_none() {
                return Ok(());
            }
            let mut first_err: Option<String> = None;
            if let Some((h_out, orig_out)) = self.saved_out {
                // SAFETY: `h_out` and `orig_out` were saved from `GetConsoleMode` in `enter`.
                if unsafe { win_tty::SetConsoleMode(h_out, orig_out) } != 0 {
                    self.saved_out = None;
                } else {
                    first_err = Some(format!(
                        "cannot restore terminal output mode: {}",
                        io_message(&std::io::Error::last_os_error())
                    ));
                }
            }
            if let Some((h_in, orig_in)) = self.saved_in {
                // SAFETY: `h_in` and `orig_in` were saved from `GetConsoleMode` in `enter`.
                if unsafe { win_tty::SetConsoleMode(h_in, orig_in) } != 0 {
                    self.saved_in = None;
                } else if first_err.is_none() {
                    first_err = Some(format!(
                        "cannot restore terminal mode: {}",
                        io_message(&std::io::Error::last_os_error())
                    ));
                }
            }
            if self.saved_in.is_none() && self.saved_out.is_none() {
                RAW_MODE_HELD.store(false, Ordering::Release);
            }
            match first_err {
                Some(e) => Err(e),
                None => Ok(()),
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            Ok(())
        }
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        if self.exit().is_err() {
            // Final cleanup attempt failed and no later retry is possible: release the
            // retained descriptor/snapshots and global ownership flag so subsequent runs
            // in the same process are not permanently locked out.
            #[cfg(unix)]
            {
                if let Some((fd, _)) = self.saved.take() {
                    // SAFETY: `fd` is our private duplicated descriptor from `enter`.
                    unsafe { libc::close(fd) };
                }
                RAW_MODE_HELD.store(false, Ordering::Release);
            }
            #[cfg(windows)]
            {
                self.saved_in = None;
                self.saved_out = None;
                RAW_MODE_HELD.store(false, Ordering::Release);
            }
        }
    }
}

#[cfg(windows)]
mod win_tty {
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct Coord {
        pub x: i16,
        pub y: i16,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct SmallRect {
        pub left: i16,
        pub top: i16,
        pub right: i16,
        pub bottom: i16,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct ConsoleScreenBufferInfo {
        pub dw_size: Coord,
        pub dw_cursor_position: Coord,
        pub w_attributes: u16,
        pub sr_window: SmallRect,
        pub dw_maximum_window_size: Coord,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct KeyEventRecord {
        pub b_key_down: i32,
        pub w_repeat_count: u16,
        pub w_virtual_key_code: u16,
        pub w_virtual_scan_code: u16,
        pub unicode_char: u16,
        pub dw_control_key_state: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct InputRecord {
        pub event_type: u16,
        pub _pad: u16,
        pub key_event: KeyEventRecord,
    }

    unsafe extern "system" {
        pub fn GetStdHandle(n_std_handle: u32) -> isize;
        pub fn GetConsoleMode(h_console_handle: isize, lp_mode: *mut u32) -> i32;
        pub fn SetConsoleMode(h_console_handle: isize, dw_mode: u32) -> i32;
        pub fn GetConsoleScreenBufferInfo(
            h_console_output: isize,
            lp_console_screen_buffer_info: *mut ConsoleScreenBufferInfo,
        ) -> i32;
        pub fn GetFileType(h_file: isize) -> u32;
        pub fn PeekNamedPipe(
            h_named_pipe: isize,
            lp_buffer: *mut u8,
            n_buffer_size: u32,
            lp_bytes_read: *mut u32,
            lp_total_bytes_avail: *mut u32,
            lp_bytes_left_this_message: *mut u32,
        ) -> i32;
        pub fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;
        pub fn ReadFile(
            h_file: isize,
            lp_buffer: *mut u8,
            n_number_of_bytes_to_read: u32,
            lp_number_of_bytes_read: *mut u32,
            lp_overlapped: *mut std::ffi::c_void,
        ) -> i32;
        pub fn GetNumberOfConsoleInputEvents(
            h_console_input: isize,
            lp_number_of_events: *mut u32,
        ) -> i32;
        pub fn ReadConsoleInputW(
            h_console_input: isize,
            lp_buffer: *mut InputRecord,
            n_length: u32,
            lp_number_of_events_read: *mut u32,
        ) -> i32;
    }
}

/// Shared descriptor-level stdin buffer used by both `read_line` and `read_stdin_within`
/// so mixing line reads and timed raw reads never loses buffered bytes or races on OS reads.
#[derive(Default)]
struct StdinBuffer {
    buf: VecDeque<u8>,
    /// Incremented whenever bytes are removed from the front of `buf`, so `read_stdin_line`
    /// can scan only newly appended bytes in O(N) total time while staying safe if a
    /// concurrent `read_stdin_within` drains from the front.
    head_seq: u64,
    #[cfg(windows)]
    high_surrogate: Option<u16>,
}

/// Outcome of a single nonblocking OS read into `StdinBuffer`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FillOutcome {
    /// New bytes were appended to `StdinBuffer`.
    Data,
    /// The OS reported a zero-byte read (EOF) for this call (not latched permanently so
    /// canonical terminals can still accept input on later calls).
    Eof,
    /// No data was immediately available (`EAGAIN` / empty pipe / no console key events).
    WouldBlock,
}

static STDIN_STATE: OnceLock<Mutex<StdinBuffer>> = OnceLock::new();
/// Serializes `read_line` callers against each other so line extraction is atomic without
/// holding `STDIN_STATE` across blocking waits (keeping timed reads responsive).
static STDIN_LINE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn stdin_state() -> &'static Mutex<StdinBuffer> {
    STDIN_STATE.get_or_init(|| Mutex::new(StdinBuffer::default()))
}

fn stdin_line_lock() -> &'static Mutex<()> {
    STDIN_LINE_LOCK.get_or_init(|| Mutex::new(()))
}

fn drain_stdin_buf(state: &mut StdinBuffer, cap: usize) -> Vec<u8> {
    let take = cap.min(state.buf.len());
    if take > 0 {
        state.head_seq = state.head_seq.wrapping_add(1);
    }
    state.buf.drain(..take).collect()
}

#[cfg(windows)]
fn pop_pending_line_char(state: &mut StdinBuffer) {
    // Remove one complete UTF-8 character from the end of the pending line, stopping at
    // any earlier line delimiter (`\n` or `\r`) so previously buffered lines stay intact.
    let mut removed = false;
    while let Some(&last) = state.buf.back() {
        if last == b'\n' || last == b'\r' {
            break;
        }
        state.buf.pop_back();
        removed = true;
        // UTF-8 continuation bytes have top bits `10xxxxxx`; stop once we pop the lead byte.
        if (last & 0xC0) != 0x80 {
            break;
        }
    }
    if removed {
        state.head_seq = state.head_seq.wrapping_add(1);
    }
}

#[cfg(windows)]
fn push_console_utf16(state: &mut StdinBuffer, unit: u16) {
    if unit == 0x0008 && !RAW_MODE_HELD.load(Ordering::Acquire) {
        state.high_surrogate = None;
        pop_pending_line_char(state);
        return;
    }
    let mut encode_char = |ch: char| {
        let mut tmp = [0u8; 4];
        let s = ch.encode_utf8(&mut tmp);
        state.buf.extend(s.as_bytes());
    };
    if (0xD800..=0xDBFF).contains(&unit) {
        state.high_surrogate = Some(unit);
    } else if (0xDC00..=0xDFFF).contains(&unit) {
        if let Some(hi) = state.high_surrogate.take() {
            let code = 0x10000 + (((hi as u32 - 0xD800) << 10) | (unit as u32 - 0xDC00));
            if let Some(ch) = char::from_u32(code) {
                encode_char(ch);
            }
        }
    } else {
        state.high_surrogate = None;
        if let Some(ch) = char::from_u32(unit as u32) {
            encode_char(ch);
        }
    }
}

#[cfg(windows)]
fn drain_console_events(h_in: isize, state: &mut StdinBuffer) -> std::io::Result<()> {
    const KEY_EVENT: u16 = 0x0001;
    let mut avail: u32 = 0;
    // SAFETY: `avail` is a valid mutable `u32` and `h_in` is a console input handle.
    if unsafe { win_tty::GetNumberOfConsoleInputEvents(h_in, &mut avail) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    while avail > 0 {
        let mut recs = [win_tty::InputRecord::default(); 32];
        let want = avail.min(recs.len() as u32);
        let mut read_count: u32 = 0;
        // SAFETY: `recs` has `want` slots and `read_count` is a valid mutable `u32`.
        if unsafe { win_tty::ReadConsoleInputW(h_in, recs.as_mut_ptr(), want, &mut read_count) }
            == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        if read_count == 0 {
            break;
        }
        for rec in &recs[..read_count as usize] {
            if rec.event_type == KEY_EVENT
                && rec.key_event.b_key_down != 0
                && rec.key_event.unicode_char != 0
            {
                let repeat = rec.key_event.w_repeat_count.max(1);
                for _ in 0..repeat {
                    push_console_utf16(state, rec.key_event.unicode_char);
                }
            }
        }
        avail = avail.saturating_sub(read_count);
    }
    Ok(())
}

/// Performs a single nonblocking OS read into `state.buf` without caching EOF across calls.
/// Must be called while holding `stdin_state()` so no two callers race on descriptor flags
/// or console input record counts.
#[cfg(unix)]
fn try_fill_stdin_nonblocking(state: &mut StdinBuffer) -> std::io::Result<FillOutcome> {
    // SAFETY: `fcntl` queries and toggles `O_NONBLOCK` on `STDIN_FILENO` while serialized by `stdin_state()`.
    let orig_flags = unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_GETFL) };
    if orig_flags < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let toggled = (orig_flags & libc::O_NONBLOCK) == 0;
    if toggled {
        // SAFETY: `orig_flags | O_NONBLOCK` is a valid descriptor status-flag mask.
        if unsafe {
            libc::fcntl(
                libc::STDIN_FILENO,
                libc::F_SETFL,
                orig_flags | libc::O_NONBLOCK,
            )
        } < 0
        {
            return Err(std::io::Error::last_os_error());
        }
    }
    let mut chunk = [0u8; 4096];
    let res = loop {
        // SAFETY: `chunk` has 4096 writable bytes for `libc::read`.
        let n = unsafe {
            libc::read(
                libc::STDIN_FILENO,
                chunk.as_mut_ptr().cast::<libc::c_void>(),
                chunk.len(),
            )
        };
        if n >= 0 {
            break Ok(n as usize);
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        break Err(err);
    };
    if toggled {
        // SAFETY: restores the original descriptor status flags saved above.
        let _ = unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_SETFL, orig_flags) };
    }
    match res {
        Ok(0) => Ok(FillOutcome::Eof),
        Ok(n) => {
            state.buf.extend(&chunk[..n]);
            Ok(FillOutcome::Data)
        }
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(FillOutcome::WouldBlock),
        Err(e) => Err(e),
    }
}

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum WinStdinKind {
    Pipe,
    Disk,
    Console,
    Other,
}

#[cfg(windows)]
fn win_stdin_handle_and_kind() -> std::io::Result<(isize, WinStdinKind)> {
    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    const FILE_TYPE_PIPE: u32 = 0x0003;
    const FILE_TYPE_DISK: u32 = 0x0001;
    // SAFETY: `GetStdHandle` returns the process standard input handle.
    let h_in = unsafe { win_tty::GetStdHandle(STD_INPUT_HANDLE) };
    if h_in == 0 || h_in == -1 {
        return Err(std::io::Error::other("cannot read standard input"));
    }
    // SAFETY: `GetFileType` queries the handle kind without memory access.
    let ftype = unsafe { win_tty::GetFileType(h_in) };
    if ftype == FILE_TYPE_PIPE {
        return Ok((h_in, WinStdinKind::Pipe));
    }
    if ftype == FILE_TYPE_DISK {
        return Ok((h_in, WinStdinKind::Disk));
    }
    let mut mode: u32 = 0;
    // SAFETY: `GetConsoleMode` queries whether `h_in` is a console input handle.
    if unsafe { win_tty::GetConsoleMode(h_in, &mut mode) } != 0 {
        return Ok((h_in, WinStdinKind::Console));
    }
    Ok((h_in, WinStdinKind::Other))
}

#[cfg(windows)]
fn try_fill_stdin_nonblocking(
    h_in: isize,
    kind: WinStdinKind,
    state: &mut StdinBuffer,
) -> std::io::Result<FillOutcome> {
    match kind {
        WinStdinKind::Pipe => {
            let mut avail: u32 = 0;
            // SAFETY: `PeekNamedPipe` writes available byte count into `avail`.
            let ok = unsafe {
                win_tty::PeekNamedPipe(
                    h_in,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    &mut avail,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(109) {
                    return Ok(FillOutcome::Eof);
                }
                return Err(err);
            }
            if avail == 0 {
                return Ok(FillOutcome::WouldBlock);
            }
            let want = (avail as usize).min(4096);
            let mut chunk = [0u8; 4096];
            let mut n: u32 = 0;
            // SAFETY: `chunk` has at least `want` bytes and `n` is a valid mutable `u32`.
            let rok = unsafe {
                win_tty::ReadFile(
                    h_in,
                    chunk.as_mut_ptr(),
                    want as u32,
                    &mut n,
                    std::ptr::null_mut(),
                )
            };
            if rok == 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(109) {
                    return Ok(FillOutcome::Eof);
                }
                return Err(err);
            }
            if n == 0 {
                Ok(FillOutcome::Eof)
            } else {
                state.buf.extend(&chunk[..n as usize]);
                Ok(FillOutcome::Data)
            }
        }
        WinStdinKind::Disk => {
            let mut chunk = [0u8; 4096];
            let mut n: u32 = 0;
            // SAFETY: `chunk` has 4096 writable bytes and `n` is a valid mutable `u32`.
            let rok = unsafe {
                win_tty::ReadFile(
                    h_in,
                    chunk.as_mut_ptr(),
                    chunk.len() as u32,
                    &mut n,
                    std::ptr::null_mut(),
                )
            };
            if rok == 0 {
                return Err(std::io::Error::last_os_error());
            }
            if n == 0 {
                Ok(FillOutcome::Eof)
            } else {
                state.buf.extend(&chunk[..n as usize]);
                Ok(FillOutcome::Data)
            }
        }
        WinStdinKind::Console => {
            let before = state.buf.len();
            drain_console_events(h_in, state)?;
            if state.buf.len() != before {
                Ok(FillOutcome::Data)
            } else {
                Ok(FillOutcome::WouldBlock)
            }
        }
        WinStdinKind::Other => Err(std::io::Error::other(
            "unsupported handle type for timed reads",
        )),
    }
}

/// Reads a single `\n`-terminated line (or remaining bytes before EOF) atomically from
/// the shared stdin buffer, scanning only newly appended bytes on each refill and keeping
/// blocking waits outside `stdin_state()` so concurrent `read_stdin_within` calls remain responsive.
fn read_stdin_line(out: &mut String) -> std::io::Result<usize> {
    let _line_guard = lock(stdin_line_lock());
    #[cfg(windows)]
    let (h_in, kind) = win_stdin_handle_and_kind()?;
    let mut last_head: Option<u64> = None;
    let mut scan_from: usize = 0;
    let line_bytes: Vec<u8> = loop {
        {
            let mut state = lock(stdin_state());
            if last_head != Some(state.head_seq) || scan_from > state.buf.len() {
                last_head = Some(state.head_seq);
                scan_from = 0;
            }
            let found = state
                .buf
                .iter()
                .skip(scan_from)
                .position(|&b| {
                    #[cfg(windows)]
                    {
                        b == b'\n' || (kind == WinStdinKind::Console && b == b'\r')
                    }
                    #[cfg(not(windows))]
                    {
                        b == b'\n'
                    }
                })
                .map(|rel| scan_from + rel);
            if let Some(pos) = found {
                let delim = state.buf[pos];
                #[allow(unused_mut)]
                let mut bytes: Vec<u8> = state.buf.drain(..=pos).collect();
                state.head_seq = state.head_seq.wrapping_add(1);
                #[cfg(windows)]
                if kind == WinStdinKind::Console && delim == b'\r' {
                    // Convert console CR delimiter to `\n` so `line_read` treats an empty Enter
                    // as `Some("")` (non-zero length) and strips the line ending cleanly.
                    if let Some(last) = bytes.last_mut() {
                        *last = b'\n';
                    }
                    if state.buf.front() == Some(&b'\n') {
                        state.buf.pop_front();
                    }
                }
                let _ = delim;
                break bytes;
            }
            scan_from = state.buf.len();
            #[cfg(unix)]
            let outcome = try_fill_stdin_nonblocking(&mut state)?;
            #[cfg(windows)]
            let outcome = try_fill_stdin_nonblocking(h_in, kind, &mut state)?;
            #[cfg(not(any(unix, windows)))]
            let outcome = {
                let mut chunk = [0u8; 1024];
                let n = std::io::stdin().read(&mut chunk)?;
                if n == 0 {
                    FillOutcome::Eof
                } else {
                    state.buf.extend(&chunk[..n]);
                    FillOutcome::Data
                }
            };
            match outcome {
                FillOutcome::Data => continue,
                FillOutcome::Eof => {
                    if !state.buf.is_empty() {
                        state.head_seq = state.head_seq.wrapping_add(1);
                    }
                    break state.buf.drain(..).collect();
                }
                FillOutcome::WouldBlock => {}
            }
        }
        // Wait outside `stdin_state()` until stdin becomes readable.
        #[cfg(unix)]
        {
            let mut pfd = libc::pollfd {
                fd: libc::STDIN_FILENO,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` is a valid mutable `libc::pollfd` for 1 descriptor.
            let r = unsafe { libc::poll(&mut pfd, 1, 50) };
            if r < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() != std::io::ErrorKind::Interrupted {
                    return Err(err);
                }
            }
        }
        #[cfg(windows)]
        {
            const WAIT_OBJECT_0: u32 = 0;
            const WAIT_TIMEOUT: u32 = 0x0000_0102;
            match kind {
                WinStdinKind::Pipe => std::thread::sleep(Duration::from_millis(5)),
                WinStdinKind::Console => {
                    // SAFETY: `h_in` is a valid console input handle.
                    let w = unsafe { win_tty::WaitForSingleObject(h_in, 50) };
                    if w != WAIT_OBJECT_0 && w != WAIT_TIMEOUT {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                WinStdinKind::Disk | WinStdinKind::Other => {}
            }
        }
    };
    if line_bytes.is_empty() {
        return Ok(0);
    }
    let text = String::from_utf8(line_bytes).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "stream did not contain valid UTF-8",
        )
    })?;
    let len = text.len();
    out.push_str(&text);
    Ok(len)
}

fn query_term_size() -> Option<(i64, i64)> {
    #[cfg(unix)]
    {
        // SAFETY: `isatty` takes an fd and performs no memory access.
        if unsafe { libc::isatty(libc::STDOUT_FILENO) } == 0 {
            return None;
        }
        // SAFETY: `libc::winsize` is a plain C struct of unsigned integers.
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        // SAFETY: `TIOCGWINSZ` writes into `ws`, a valid `libc::winsize`.
        if unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) } != 0 {
            return None;
        }
        if ws.ws_col > 0 && ws.ws_row > 0 {
            Some((ws.ws_col as i64, ws.ws_row as i64))
        } else {
            None
        }
    }
    #[cfg(windows)]
    {
        const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
        let mut info = win_tty::ConsoleScreenBufferInfo::default();
        // SAFETY: Win32 console query on stdout handle into initialized stack struct.
        unsafe {
            let h_out = win_tty::GetStdHandle(STD_OUTPUT_HANDLE);
            if h_out == 0 || h_out == -1 {
                return None;
            }
            if win_tty::GetConsoleScreenBufferInfo(h_out, &mut info) == 0 {
                return None;
            }
        }
        let cols = (info.sr_window.right as i64) - (info.sr_window.left as i64) + 1;
        let rows = (info.sr_window.bottom as i64) - (info.sr_window.top as i64) + 1;
        if cols > 0 && rows > 0 {
            Some((cols, rows))
        } else {
            None
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

fn poll_stdin_within(cap: usize, ms: i64, cancel: &Cancel) -> Result<Value, String> {
    let deadline = if ms <= 0 {
        Some(Instant::now())
    } else {
        Instant::now().checked_add(Duration::from_millis(ms as u64))
    };
    #[cfg(windows)]
    let (h_in, kind) = win_stdin_handle_and_kind()
        .map_err(|e| format!("cannot read standard input: {}", io_message(&e)))?;
    #[cfg(any(unix, windows))]
    {
        loop {
            if cancel.is_stopped() {
                return Err(net::TIMED_OUT.to_string());
            }
            {
                let mut state = lock(stdin_state());
                if !state.buf.is_empty() {
                    let bytes = drain_stdin_buf(&mut state, cap);
                    return Ok(Value::Bytes(crate::value::Bytes::from_slice(&bytes)));
                }
                #[cfg(unix)]
                let filled = try_fill_stdin_nonblocking(&mut state);
                #[cfg(windows)]
                let filled = try_fill_stdin_nonblocking(h_in, kind, &mut state);
                match filled {
                    Ok(FillOutcome::Data) => {
                        if !state.buf.is_empty() {
                            let bytes = drain_stdin_buf(&mut state, cap);
                            return Ok(Value::Bytes(crate::value::Bytes::from_slice(&bytes)));
                        }
                    }
                    Ok(FillOutcome::Eof) => {
                        return Ok(Value::Bytes(crate::value::Bytes::from_slice(&[])));
                    }
                    Ok(FillOutcome::WouldBlock) => {}
                    Err(e) => {
                        return Err(format!("cannot read standard input: {}", io_message(&e)));
                    }
                }
            }
            if ms <= 0 || deadline.is_some_and(|end| Instant::now() >= end) {
                // One final buffer check before reporting timeout in case a peer filled `state.buf`.
                let mut state = lock(stdin_state());
                if !state.buf.is_empty() {
                    let bytes = drain_stdin_buf(&mut state, cap);
                    return Ok(Value::Bytes(crate::value::Bytes::from_slice(&bytes)));
                }
                return Err(net::TIMED_OUT.to_string());
            }
            #[cfg(unix)]
            {
                let wait_ms: libc::c_int = match deadline {
                    Some(end) => end
                        .saturating_duration_since(Instant::now())
                        .as_millis()
                        .min(50) as libc::c_int,
                    None => 50,
                };
                let mut pfd = libc::pollfd {
                    fd: libc::STDIN_FILENO,
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: `pfd` is a valid mutable `libc::pollfd` for 1 descriptor.
                let r = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
                if r > 0 && (pfd.revents & (libc::POLLERR | libc::POLLNVAL)) != 0 {
                    return Err("cannot read standard input".to_string());
                } else if r < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.kind() != std::io::ErrorKind::Interrupted {
                        return Err(format!("cannot read standard input: {}", io_message(&err)));
                    }
                }
            }
            #[cfg(windows)]
            {
                const WAIT_OBJECT_0: u32 = 0;
                const WAIT_TIMEOUT: u32 = 0x0000_0102;
                match kind {
                    WinStdinKind::Pipe => {
                        let sleep_ms = match deadline {
                            Some(end) => end
                                .saturating_duration_since(Instant::now())
                                .as_millis()
                                .min(5) as u64,
                            None => 5,
                        };
                        std::thread::sleep(Duration::from_millis(sleep_ms.max(1)));
                    }
                    WinStdinKind::Console => {
                        let wait_ms: u32 = match deadline {
                            Some(end) => end
                                .saturating_duration_since(Instant::now())
                                .as_millis()
                                .min(50) as u32,
                            None => 50,
                        };
                        // SAFETY: `h_in` is a valid console input handle.
                        let w = unsafe { win_tty::WaitForSingleObject(h_in, wait_ms) };
                        if w != WAIT_OBJECT_0 && w != WAIT_TIMEOUT {
                            return Err(format!(
                                "cannot read standard input: {}",
                                io_message(&std::io::Error::last_os_error())
                            ));
                        }
                    }
                    WinStdinKind::Disk | WinStdinKind::Other => {}
                }
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (cap, ms, cancel, deadline);
        Err("read_stdin_within is not supported on this platform".to_string())
    }
}

/// What `read_line` and `read_stdin_within` read: the process's standard input, a text in memory, or a reader
/// a test gave (`LiveHost::with_reader`).
enum Input {
    Stdin,
    Text(std::io::Cursor<String>),
    Reader(Arc<Mutex<Box<dyn BufRead + Send>>>),
}

/// Locks `m`; a thread that panicked while it held the lock left what it guards whole.
fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The value of `read_line` after a read into `line`: the line without its line ending,
/// or `None` at the end.
fn line_read(read: std::io::Result<usize>, mut line: String) -> Result<Value, String> {
    let n = read.map_err(|e| format!("cannot read standard input: {e}"))?;
    if n == 0 {
        return Ok(none());
    }
    // Remove one line ending, `\n` or `\r\n`, and nothing else.
    if line.ends_with('\n') {
        line.pop();
        if line.ends_with('\r') {
            line.pop();
        }
    }
    Ok(some(Value::text(&line)))
}

fn some(v: Value) -> Value {
    Value::variant(0, [v])
}

fn none() -> Value {
    Value::variant(1, Vec::new())
}

/// An effect's `Result` value: `Ok(v)` or `Err(message)`. The program handles it; it does
/// not stop the program.
fn io_result(r: Result<Value, String>) -> Value {
    match r {
        Ok(v) => Value::variant(0, [v]),
        Err(m) => Value::variant(1, [Value::text(&m)]),
    }
}

/// `Ok(())` or the failure of a file operation, as a `Result<Unit, Text>` value.
fn fs_unit(r: std::io::Result<()>, action: &str, path: &str) -> Value {
    io_result(r.map(|()| Value::Unit).map_err(|e| failed(action, path, e)))
}

fn failed(action: &str, path: &str, e: std::io::Error) -> String {
    format!("cannot {action} `{path}`: {}", io_message(&e))
}

/// The system's message without the trailing `(os error N)`.
fn io_message(e: &std::io::Error) -> String {
    let full = e.to_string();
    match full.rfind(" (os error ") {
        Some(i) => full[..i].to_string(),
        None => full,
    }
}

/// Maximum byte count permitted per `random_bytes` call (1 MiB).
const MAX_RANDOM_BYTES: i64 = 1_048_576;

/// The error of `random_below` with a limit of 0 or less.
fn bad_limit(limit: i64) -> String {
    format!("`random_below` needs a limit above 0, but got {limit}")
}

/// The error of `random_bytes` with a count outside `0..=1_048_576`.
fn bad_random_bytes_count(count: i64) -> String {
    format!("`random_bytes` needs a count from 0 to {MAX_RANDOM_BYTES}, but got {count}")
}

/// The error a live run gives for these arguments before it performs the effect, if it
/// gives one. A replay gives the same error where the trace has a result: a recorded
/// result never stands for a call the program could not have made, and the checker
/// counts on the error at such a call (`crate::stops`, whose table has a check for each
/// of these). `set_exit_status` is checked where its status is kept.
fn refused_arguments(name: &str, args: &[Value]) -> Option<String> {
    match name {
        "random_below" => Some(args[0].as_int()).filter(|&l| l <= 0).map(bad_limit),
        "random_bytes" => Some(args[0].as_int())
            .filter(|&c| !(0..=MAX_RANDOM_BYTES).contains(&c))
            .map(bad_random_bytes_count),
        "net_read" | "net_read_within" | "udp_recv" | "udp_recv_within" => Some(args[1].as_int())
            .filter(|&max| max < 1)
            .map(|max| net::bad_max(name, max)),
        "read_stdin_within" => Some(args[0].as_int())
            .filter(|&max| max < 1)
            .map(|max| net::bad_max(name, max)),
        _ => None,
    }
}

fn exit_status(status: i64) -> Result<u8, String> {
    u8::try_from(status)
        .map_err(|_| format!("`set_exit_status` needs a status from 0 to 255, but got {status}"))
}

/// The names in a directory, sorted, so the result does not depend on the file system.
fn list_dir(path: &std::path::Path) -> std::io::Result<Value> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(path)? {
        let name = entry?.file_name();
        let Some(name) = name.to_str() else {
            return Err(std::io::Error::other(format!(
                "the name `{}` is not UTF-8 text",
                name.to_string_lossy()
            )));
        };
        names.push(name.to_string());
    }
    names.sort();
    Ok(Value::List(names.iter().map(|n| Value::text(n)).collect()))
}

/// Runs a program to completion with no standard input and returns a `ProcessOutput`
/// record: status, then standard output and standard error as text. Bytes that are not
/// UTF-8 become U+FFFD.
fn run_process(
    program: &str,
    args: &[Value],
    dir: Option<&std::path::Path>,
    own_pgrp: bool,
    left: &LeftBehind,
    cancel: &Cancel,
) -> Result<Value, String> {
    let mut command = match dir {
        Some(d) => {
            if !d.is_dir() {
                return Err(format!(
                    "cannot run `{program}` in `{}`: no such directory",
                    d.display()
                ));
            }
            // A relative path like `./tool` names a file from this process's directory,
            // not the child's; resolve it here so the meaning does not depend on the
            // platform.
            let resolved = if program.contains('/') && !program.starts_with('/') {
                std::env::current_dir()
                    .map(|c| c.join(program))
                    .map_err(|e| format!("cannot run `{program}`: {}", io_message(&e)))?
            } else {
                std::path::PathBuf::from(program)
            };
            let mut c = std::process::Command::new(resolved);
            c.current_dir(d);
            c
        }
        None => std::process::Command::new(program),
    };
    command
        .args(args.iter().map(Value::as_text))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(unix)]
    if own_pgrp {
        use std::os::unix::process::CommandExt;
        // Isolate the child in its own process group ONLY when a VM timeout owns cleanup,
        // so runs without a VM timeout remain in the caller's (e.g. MCP worker's) group.
        // SAFETY: `libc::setpgid` is async-signal-safe per POSIX.
        unsafe {
            command.pre_exec(|| {
                let _ = libc::setpgid(0, 0);
                Ok(())
            });
        }
    }
    let out = output(&mut command, own_pgrp, left, cancel).map_err(|e| match dir {
        Some(d) => format!(
            "cannot run `{program}` in `{}`: {}",
            d.display(),
            io_message(&e)
        ),
        None => format!("cannot run `{program}`: {}", io_message(&e)),
    })?;
    let status = match out.status.code() {
        Some(c) => c as i64,
        None => {
            // Killed by a signal: report it the way a shell does.
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                128 + out.status.signal().unwrap_or(0) as i64
            }
            #[cfg(not(unix))]
            {
                -1
            }
        }
    };
    Ok(Value::Record(
        vec![
            Value::Int(status),
            Value::text(&String::from_utf8_lossy(&out.stdout)),
            Value::text(&String::from_utf8_lossy(&out.stderr)),
        ]
        .into(),
    ))
}

/// `Command::output` for `command`, whose standard output and error are pipes, started
/// and reaped through `cancel`, so that a stop of the run can kill the child.
fn output(
    command: &mut std::process::Command,
    own_pgrp: bool,
    left: &LeftBehind,
    cancel: &Cancel,
) -> std::io::Result<std::process::Output> {
    let mut child = cancel.spawn(command, own_pgrp)?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let read = match (stdout, stderr) {
        (Some(o), Some(e)) => read_both(o, e, cancel),
        _ => unreachable!("the command's standard output and error are pipes"),
    };
    // Reaped also when a read failed, so that no child is left.
    let status = cancel.wait(&mut child, left)?;
    let (stdout, stderr) = read?;
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// Reads a child's standard output and error to their ends, both at once, as
/// `Command::output` does, so that a child that fills one pipe while the other is read
/// does not wait for good. Polls with a bounded interval so cancellation breaks out even
/// if an escaped descendant still holds a pipe open.
#[cfg(unix)]
fn read_both(
    mut out: std::process::ChildStdout,
    mut err: std::process::ChildStderr,
    cancel: &Cancel,
) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    use std::os::fd::AsRawFd;
    let mut bufs = (Vec::new(), Vec::new());
    let mut open = [true, true];
    let mut chunk = [0u8; 8192];
    while open[0] || open[1] {
        if cancel.is_stopped() {
            return Err(std::io::Error::other("the run stopped"));
        }
        // `poll` skips a negative descriptor: one at its end.
        let fd = |i: usize, raw: i32| if open[i] { raw } else { -1 };
        let mut fds = [
            libc::pollfd {
                fd: fd(0, out.as_raw_fd()),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: fd(1, err.as_raw_fd()),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: `fds` is an array of two `pollfd`s, as the count says.
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), 2, 50) };
        if rc < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if rc == 0 {
            continue;
        }
        for i in 0..2 {
            if !open[i] || fds[i].revents == 0 {
                continue;
            }
            // The descriptor is ready: the read does not wait.
            let (read, buf) = match i {
                0 => (out.read(&mut chunk), &mut bufs.0),
                _ => (err.read(&mut chunk), &mut bufs.1),
            };
            match read {
                Ok(0) => open[i] = false,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(bufs)
}

#[cfg(not(unix))]
fn read_both(
    mut out: std::process::ChildStdout,
    mut err: std::process::ChildStderr,
    _cancel: &Cancel,
) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        err.read_to_end(&mut buf).map(|_| buf)
    });
    let mut stdout = Vec::new();
    out.read_to_end(&mut stdout)?;
    let stderr = reader
        .join()
        .map_err(|_| std::io::Error::other("a read panicked"))??;
    Ok((stdout, stderr))
}

impl<W: Write + Send> Host for LiveHost<W> {
    fn effect(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Result<Value, String> {
        match self.begin(task, name, args) {
            Begun::Done(result) => result,
            Begun::Perform(p) => {
                let result = p.run(&Cancel::default());
                self.end(task, name, args, &result);
                result
            }
            Begun::Never => unreachable!("a live host begins every effect it performs"),
        }
    }

    fn begin(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Begun {
        let begun = self.begin_live(name, args);
        if let Begun::Done(result) = &begun {
            self.record(task, name, args, result);
        }
        begun
    }

    fn end(&mut self, task: &TaskId, name: &str, args: &[Value], result: &Result<Value, String>) {
        self.record(task, name, args, result);
    }

    fn ffi_call(
        &mut self,
        task: &TaskId,
        effect_name: &str,
        spec: &crate::ffi::CallSpec,
        args: &[Value],
    ) -> Result<Value, String> {
        let result = if let Some(sb) = &self.sandbox {
            match sb.check_ffi_allowed(effect_name) {
                Ok(()) => crate::ffi::call(spec, args),
                Err(e) => Err(e),
            }
        } else {
            crate::ffi::call(spec, args)
        };
        self.record(task, effect_name, args, &result);
        result
    }

    fn sandbox(&self) -> Option<Arc<crate::sandbox::Sandbox>> {
        self.sandbox.clone()
    }

    fn timed_out(&mut self) {
        self.left.kill();
    }

    fn orders_channels(&self) -> bool {
        self.recorded.is_some()
    }

    fn counts(&self) -> Counting {
        match self.recorded {
            Some(_) => Counting::Records,
            None => Counting::No,
        }
    }

    fn stopped(&mut self, stop: Stop) {
        self.stop = Some(stop);
    }

    fn task_cancelled(&mut self, task: &TaskId, steps: Option<u64>) {
        if let Some(rec) = &mut self.recorded {
            rec.push(TraceEntry {
                task: task.clone(),
                effect: CANCELLED_EFFECT.to_string(),
                args: match steps {
                    Some(n) => vec![TraceArg::Value(Value::Int(n as i64))],
                    None => Vec::new(),
                },
                result: Ok(Value::Unit),
                channel: None,
            });
        }
    }

    fn sockets(&self) -> Sockets {
        Sockets::Live {
            record: self.recorded.is_some(),
        }
    }

    fn channel_done(&mut self, task: &TaskId, channel: &ChannelId, kind: Kind, n: u64) {
        if let Some(rec) = &mut self.recorded {
            rec.push(TraceEntry {
                task: task.clone(),
                effect: kind.name().to_string(),
                args: Vec::new(),
                result: Ok(Value::Unit),
                channel: Some((channel.clone(), n)),
            });
        }
    }

    fn channel_timed_out(&mut self, task: &TaskId, channel: &ChannelId) {
        if let Some(rec) = &mut self.recorded {
            rec.push(TraceEntry {
                task: task.clone(),
                effect: TIMED_OUT_OP.to_string(),
                args: Vec::new(),
                result: Ok(Value::Unit),
                channel: Some((channel.clone(), 0)),
            });
        }
    }

    fn select_took(&mut self, task: &TaskId, took: Took) {
        if let Some(rec) = &mut self.recorded {
            rec.push(TraceEntry {
                task: task.clone(),
                effect: SELECT.to_string(),
                args: took.args(),
                result: Ok(Value::Unit),
                channel: None,
            });
        }
    }

    fn exit_status(&self) -> u8 {
        self.exit_status
    }

    fn flush(&mut self) -> Result<(), String> {
        self.out
            .flush()
            .map_err(|e| format!("cannot write output: {e}"))
    }

    fn finish(&mut self) -> Result<(), String> {
        let flushed = Host::flush(self);
        let restored = self.raw_mode.exit();
        flushed?;
        restored
    }

    fn restore_terminal(&mut self) {
        let _ = self.raw_mode.exit();
    }
}

/// Where a replay stopped matching its trace.
#[derive(Clone, Debug, PartialEq)]
pub struct Divergence {
    /// The 1-based number of the line in the trace, counting effects only: the line the
    /// call was matched against, or one past the last line when the trace had none left.
    pub at: usize,
    /// The task whose call or line diverged.
    pub task: TaskId,
    /// The 1-based number of the call among the task's lines.
    pub task_at: usize,
    /// The recorded call as text, or `None` when the trace had ended.
    pub recorded: Option<String>,
    /// The call the program made, or `None` when the program ended early.
    pub called: Option<String>,
}

/// What a matched line of a replay writes.
enum Written {
    Out(String),
    Raw(String),
    Err(String),
}

/// Returns recorded results instead of performing effects. `print` and `eprint` write the
/// recorded text so the replay shows the same output; nothing else touches the world.
///
/// A replay runs on one thread, in the order the program fixes there, but the trace may
/// come from a run on several threads, whose tasks' effects are in the order they
/// happened. So each call is matched against the next line of the task that calls, not
/// the next line of the file, and what a matched line writes waits until every line
/// before it in the file has been matched, so the output comes out in the order of the
/// file. In a trace in which no line has a task, every line is the entry's: the entry's
/// calls are matched line by line in the order of the file, and a spawned task has no
/// line (`none_left`).
pub struct ReplayHost<W: Write> {
    out: W,
    entries: Vec<TraceEntry>,
    /// For each task, the positions of its lines not matched yet, in order, and how many
    /// of its lines were matched.
    by_task: HashMap<TaskId, (VecDeque<usize>, usize)>,
    /// Whether each line has been matched.
    matched: Vec<bool>,
    /// The first line not matched yet: everything before it is matched and written.
    next: usize,
    /// What matched lines after `next` write, by position, until `next` reaches them.
    held: BTreeMap<usize, Written>,
    /// How many calls matched.
    count: usize,
    /// The position of the line matched last.
    last: usize,
    /// No line has a task: match in the order of the file.
    in_order: bool,
    exit_status: u8,
    /// Set when the replay stops because the program and the trace differ.
    pub divergence: Option<Divergence>,
    /// The recorded run stopped because every task waited (`Trace::waiting`).
    waiting: bool,
    /// The recorded run did not end well: it has no `returned` (it stopped with an
    /// error, or was ended from outside), or its entry returned `Err`.
    stopped: bool,
    /// How the recorded run stopped (`Trace::stopped`), when the trace says.
    stop: Option<Followed>,
    /// Tasks stopped by `cancel` in the recorded run: `None` if cancelled before
    /// starting, `Some(steps)` if stopped after counting `steps` steps.
    cancelled_tasks: HashMap<TaskId, Option<u64>>,
    /// The message of the call that diverged (`diverged`).
    diverged_at_a_call: Option<String>,
    /// Optional cooperative wall-clock timeout in milliseconds for replay execution.
    timeout_ms: Option<u64>,
}

/// The record of how a run stopped, as a replay follows it.
struct Followed {
    error: Option<String>,
    frames: Json,
    frames_omitted: usize,
    step_limit: Option<u64>,
    /// The steps the recorded run counted (`Stop::steps`).
    steps: u64,
    /// The task whose error stopped the run (`Stop::by`).
    by: TaskId,
    /// The replay runs with the step limit of the recorded run, not with a smaller one
    /// of its own (`Host::step_limit`).
    limited: bool,
    /// The tasks that had not ended.
    tasks: HashMap<TaskId, TaskStop>,
    /// The tasks that came to where the record lists them: to the operation, for a
    /// task listed in one that the host sees (all but a `wait` for a task), and else to
    /// the count of steps.
    arrived: std::collections::HashSet<TaskId>,
    /// The listed tasks that ended in the replay after they counted their steps.
    ended: std::collections::HashSet<TaskId>,
}

impl Followed {
    /// Whether the record lists `t` in an operation that the host sees.
    fn in_a_call(t: &TaskStop) -> bool {
        !t.in_code() && t.state != ERRORED
    }

    /// Where `t` stood after the last step it counted, when the record says: at its
    /// own run-time error, at the step limit, which it found, at a request for a step
    /// or at a call that the stopping run refused (`TaskStop::at`), or in a `wait` for
    /// a task that the record lists and that has not ended in this replay. In a
    /// replay, a task that has counted its steps and then does anything else has
    /// diverged. `None` for a task of which the record does not say: one that had not
    /// started, and one in a `wait` for a task that the record does not list (it ended
    /// as the recorded run stopped) or that ended in this replay: that `wait` ends here
    /// too.
    fn stopped_by(&self, t: &TaskStop) -> Option<StoppedBy> {
        if t.state == ERRORED {
            Some(StoppedBy::Error)
        } else if self.step_limit.is_some() && t.task == self.by && t.state == RUNNING {
            Some(StoppedBy::Limit)
        } else if t.state == RUNNING {
            // Where the stop of the run found a task in its own code.
            match t.at.as_deref() {
                Some(AT_STEP) => Some(StoppedBy::Step),
                Some(AT_CALL) => Some(StoppedBy::Call),
                Some(AT_ERROR) => Some(StoppedBy::Error),
                _ => None,
            }
        } else if t.state == WAITS_FOR_A_TASK {
            (t.waits_for.as_ref())
                .filter(|a| self.tasks.contains_key(a) && !self.ended.contains(a))
                .map(|a| StoppedBy::Wait(a.clone()))
        } else {
            None
        }
    }

    /// Whether a replay must bring `t` to where the record lists it before it has come
    /// to the place where the recorded run stopped at its step limit: to its operation,
    /// or, for a task that had counted steps, to that count. A task that had counted
    /// none need not start.
    fn expected(t: &TaskStop) -> bool {
        Followed::in_a_call(t) || t.steps > 0
    }
}

/// What stopped a task itself (`Followed::stopped_by`).
#[derive(Clone, Debug, PartialEq, Eq)]
enum StoppedBy {
    Error,
    Limit,
    /// A request for a step that the stopping run refused.
    Step,
    /// A call that the stopping run refused.
    Call,
    /// Its `wait` for this task.
    Wait(TaskId),
}

impl std::fmt::Display for StoppedBy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoppedBy::Error => write!(f, "its own error"),
            StoppedBy::Limit => write!(f, "the step limit"),
            StoppedBy::Step => write!(f, "its request for a step"),
            StoppedBy::Call => write!(f, "its call"),
            StoppedBy::Wait(task) => write!(f, "its wait for task {task}"),
        }
    }
}

/// What a call with no line left of its task does in a replay (`ReplayHost::past`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Past {
    /// The recorded run stopped because every task waited, and this call waited there:
    /// it waits as it did, and counts as waiting when every task waits.
    Waits,
    /// The recorded run ended another way before this call ended: it waits until the
    /// run stops.
    Ended,
    /// The recorded run did not make this call.
    Diverged,
}

impl<W: Write> ReplayHost<W> {
    pub fn new(out: W, trace: Trace) -> ReplayHost<W> {
        let waiting = trace.waiting;
        let stopped = trace.returned != Some(Returned::Ok);
        let stop = trace.stopped.map(|s| Followed {
            error: s.error,
            frames: s.frames,
            frames_omitted: s.frames_omitted,
            step_limit: s.stop.step_limit,
            steps: s.stop.steps,
            by: s.stop.by,
            limited: false,
            tasks: (s.stop.tasks.into_iter())
                .map(|t| (t.task.clone(), t))
                .collect(),
            arrived: Default::default(),
            ended: Default::default(),
        });
        let mut entries = Vec::with_capacity(trace.entries.len());
        let mut cancelled_tasks: HashMap<TaskId, Option<u64>> = HashMap::new();
        for e in trace.entries {
            if e.effect == CANCELLED_EFFECT && e.channel.is_none() {
                let steps = (e.args.first().and_then(TraceArg::value)).map(|v| v.as_int() as u64);
                cancelled_tasks.insert(e.task, steps);
            } else {
                entries.push(e);
            }
        }
        let in_order = entries.iter().all(|e| e.task.is_root());
        let mut by_task: HashMap<TaskId, (VecDeque<usize>, usize)> = HashMap::new();
        if !in_order {
            for (i, e) in entries.iter().enumerate() {
                by_task.entry(e.task.clone()).or_default().0.push_back(i);
            }
        }
        ReplayHost {
            out,
            matched: vec![false; entries.len()],
            entries,
            by_task,
            next: 0,
            held: BTreeMap::new(),
            count: 0,
            last: 0,
            in_order,
            exit_status: 0,
            divergence: None,
            waiting,
            stopped,
            stop,
            cancelled_tasks,
            diverged_at_a_call: None,
            timeout_ms: None,
        }
    }

    /// Attaches an optional cooperative wall-clock timeout (in milliseconds) to this replay.
    pub fn with_timeout(mut self, ms: Option<u64>) -> ReplayHost<W> {
        self.timeout_ms = ms;
        self
    }

    /// How many effect calls have matched the trace so far.
    pub fn matched(&self) -> usize {
        self.count
    }

    /// The position in `entries` of the line matched last.
    pub fn last_matched(&self) -> usize {
        self.last
    }

    /// The lines of the trace, the header left out.
    pub fn entries(&self) -> &[TraceEntry] {
        &self.entries
    }

    /// The lines of the trace, for a caller done with the replay.
    pub fn into_entries(self) -> Vec<TraceEntry> {
        self.entries
    }

    /// The position of the next line of `task`, and the 1-based number of the call among
    /// the task's lines.
    fn next_of(&self, task: &TaskId) -> (Option<usize>, usize) {
        if self.in_order {
            let at = (self.next < self.entries.len()).then_some(self.next);
            return (at, self.next + 1);
        }
        match self.by_task.get(task) {
            Some((left, done)) => (left.front().copied(), done + 1),
            None => (None, 1),
        }
    }

    /// Whether the trace has no line left of `task`. In a trace whose every line is the
    /// entry's, a spawned task has no line.
    fn none_left(&self, task: &TaskId) -> bool {
        self.next_of(task).0.is_none() || (self.in_order && !task.is_root())
    }

    /// What the call `state` of `task` (the name of an operation or of an effect, as a
    /// `TaskStop` has it, on `channel` for a channel operation) does when the trace has
    /// no line left of the task. `waits` says the call can wait: a `close`, a `print`,
    /// and every other call that ends at once cannot.
    ///
    /// A trace that says how its run stopped (`Followed`): the call waits when the
    /// record lists the task as waiting in this call, or as in no operation
    /// (`TaskStop::in_code`: the recorded run stopped the task before this call,
    /// whatever the call is). The task has then counted its recorded steps: with fewer
    /// the call was a divergence before it came here (`early`). Any other task ended in
    /// the recorded run, or waited elsewhere: it did not make this call.
    ///
    /// A trace that does not say (a run ended from outside, or an older trace): a call
    /// that can wait is taken to have waited when the run did not end well. In a trace
    /// of a run in which every task waited, a slow effect is not: such a run had none
    /// in flight.
    fn past(
        &mut self,
        task: &TaskId,
        state: &str,
        channel: Option<&ChannelId>,
        waits: bool,
    ) -> Past {
        if self.cancelled_tasks.contains_key(task) {
            return Past::Ended;
        }
        let how = match self.waiting {
            true => Past::Waits,
            false => Past::Ended,
        };
        let Some(stop) = &mut self.stop else {
            let settled = self.waiting && slow(state).is_some();
            return match waits && (self.waiting || self.stopped) && !settled {
                true => how,
                false => Past::Diverged,
            };
        };
        match stop.tasks.get(task) {
            // A task that stopped by itself after its last step made no call there,
            // but for the one that the stop found at a call.
            Some(t) if (stop.stopped_by(t)).is_some_and(|by| by != StoppedBy::Call) => {
                Past::Diverged
            }
            Some(t) if t.in_code() => {
                stop.arrived.insert(task.clone());
                how
            }
            Some(t) if t.state == state => {
                let same = match (&t.channel, channel) {
                    (Some(recorded), Some(c)) => *recorded == c.to_string(),
                    _ => true,
                };
                if !same {
                    return Past::Diverged;
                }
                stop.arrived.insert(task.clone());
                how
            }
            _ => Past::Diverged,
        }
    }

    /// Records that `task`, which had counted `counted` of the `steps` steps of the
    /// recorded task, did `did` there, and returns the message of the divergence. A
    /// task that spawns may hold steps it has not counted: `counted` is then the most
    /// it can have counted.
    fn diverged_early(
        &mut self,
        task: &TaskId,
        counted: u64,
        steps: u64,
        did: String,
        called: Option<String>,
    ) -> String {
        let who = who(task);
        let place = match did == SPAWNED {
            true => format!("within the first {}", steps_of(counted)),
            false => format!("after {}", steps_of(counted)),
        };
        let message = format!(
            "replay diverged {place} of {who}: the recorded task counted {} and then {}, \
             but the program {did}",
            steps_of(steps),
            self.then(task)
        );
        self.diverged_in_code(task, None, called.unwrap_or(did), message)
    }

    /// What the record of the stop says `task` did after the last step it counted, as
    /// the message of a divergence says it after `the recorded task counted N steps
    /// and then`.
    fn then(&self, task: &TaskId) -> String {
        let Some((stop, t)) = (self.stop.as_ref()).and_then(|s| Some((s, s.tasks.get(task)?)))
        else {
            return "ended".to_string();
        };
        let limited = stop.step_limit.is_some() && t.task == stop.by;
        match (&*t.state, t.at.as_deref(), &t.channel, &t.waits_for) {
            (RUNNING, _, _, _) if limited => "found no steps left".to_string(),
            (RUNNING, Some(AT_STEP), _, _) => "asked for one more when the run stopped".to_string(),
            (RUNNING, Some(AT_CALL), _, _) => "came to a call when the run stopped".to_string(),
            (RUNNING, Some(AT_ERROR), _, _) | (ERRORED, _, _, _) => {
                "stopped with its own error".to_string()
            }
            // Without `at`: `Stopped::from_json` reads no such task but the one above.
            (RUNNING, _, _, _) => "found no steps left".to_string(),
            (NOT_STARTED, _, _, _) => "had not started".to_string(),
            (WAITS_FOR_A_TASK, _, _, Some(awaited)) => format!("waited for task {awaited}"),
            (WAITS_FOR_A_TASK, _, _, None) => "waited for a task".to_string(),
            (call, _, Some(channel), _) => format!("waited in {call} on channel {channel}"),
            (call, _, None, _) => format!("waited in {call}"),
        }
    }

    /// Records that `task`, which counted the `steps` steps of the recorded task, then
    /// did `did`, where `by` stopped the recorded task, and returns the message of the
    /// divergence. `called` is the call when it did one.
    fn diverged_at_count(
        &mut self,
        task: &TaskId,
        steps: u64,
        by: StoppedBy,
        did: String,
        called: Option<String>,
    ) -> String {
        let message = format!(
            "replay diverged after {} of {}: the recorded task counted {} and then {}, but \
             the program {did}",
            steps_of(steps),
            who(task),
            steps_of(steps),
            self.then(task)
        );
        self.diverged_in_code(task, Some(by.to_string()), called.unwrap_or(did), message)
    }

    /// Records a divergence of `task` that is no call matched against a line: the task
    /// made the call `did`, or did `did`, where the recorded task was in its own code,
    /// or was stopped by `recorded`.
    fn diverged_in_code(
        &mut self,
        task: &TaskId,
        recorded: Option<String>,
        did: String,
        message: String,
    ) -> String {
        self.divergence = Some(Divergence {
            at: self.entries.len() + 1,
            task: task.clone(),
            task_at: self.next_of(task).1,
            recorded,
            called: Some(did),
        });
        self.diverged_at_a_call
            .get_or_insert_with(|| message.clone());
        message
    }

    /// Marks line `at` of `task` matched, holds what it writes, and writes what every
    /// line up to the first line not matched holds.
    fn matched_line(
        &mut self,
        at: usize,
        task: &TaskId,
        written: Option<Written>,
    ) -> Result<(), String> {
        self.count += 1;
        self.last = at;
        self.matched[at] = true;
        if let Some((left, done)) = self.by_task.get_mut(task) {
            left.pop_front();
            *done += 1;
        }
        if let Some(w) = written {
            self.held.insert(at, w);
        }
        while self.next < self.entries.len() && self.matched[self.next] {
            match self.held.remove(&self.next) {
                Some(Written::Out(text)) => {
                    writeln!(self.out, "{text}").map_err(|e| format!("cannot write output: {e}"))?
                }
                Some(Written::Raw(text)) => write!(self.out, "{text}")
                    .and_then(|()| self.out.flush())
                    .map_err(|e| format!("cannot write output: {e}"))?,
                Some(Written::Err(text)) => write_stderr(&mut self.out, &text)?,
                None => {}
            }
            self.next += 1;
        }
        Ok(())
    }

    /// Records the divergence `d` and returns its message.
    fn diverged(&mut self, mut d: Divergence) -> String {
        // In a trace whose every line is the entry's, a spawned task has no line: its
        // first call is past the lines of the task, whatever the entry has left.
        let no_line = self.in_order && !d.task.is_root() && d.recorded.is_none();
        if no_line {
            (d.at, d.task_at) = (self.entries.len() + 1, 1);
        }
        let place = if d.task.is_root() || (self.in_order && !no_line) {
            format!("effect #{}", d.at)
        } else {
            format!("effect #{}, effect #{} of task {}", d.at, d.task_at, d.task)
        };
        let called = d.called.clone().unwrap_or_default();
        let message = match &d.recorded {
            None if d.task.is_root() || (self.in_order && !no_line) => {
                format!(
                    "replay diverged at {place}: the trace ended, but the program called {called}"
                )
            }
            None => format!(
                "replay diverged at {place}: the trace has no more effects of the task, but the program called {called}"
            ),
            Some(recorded) => format!(
                "replay diverged at {place}: the trace has {recorded}, but the program called {called}"
            ),
        };
        self.divergence = Some(d);
        self.diverged_at_a_call
            .get_or_insert_with(|| message.clone());
        message
    }
}

/// The functions of the frames of the task an error started in, innermost first, of
/// the frames `report::trace` wrote for the error: those before the line of the task's
/// spawn.
fn functions_of(frames: &Json) -> Vec<&str> {
    let Json::Array(frames) = frames else {
        return Vec::new();
    };
    (frames.iter())
        .take_while(|f| !matches!(f.get("spawn"), Some(Json::Bool(true))))
        .map(|f| match f.get("function") {
            Some(Json::Str(name)) => name.as_str(),
            _ => "?",
        })
        .collect()
}

/// A task in a message: `the entry`, or `task 2.1`.
fn who(task: &TaskId) -> String {
    match task.is_root() {
        true => "the entry".to_string(),
        false => format!("task {task}"),
    }
}

/// A count of steps in a message.
fn steps_of(n: u64) -> String {
    match n {
        1 => "1 step".to_string(),
        _ => format!("{n} steps"),
    }
}

/// A call of the program in the form a trace has it, so that the two calls of a divergence
/// can be compared.
fn show_call(effect: &str, args: &[Value]) -> String {
    let args: Vec<TraceArg> = args.iter().map(TraceArg::from).collect();
    show_recorded(effect, &args)
}

fn show_recorded(effect: &str, args: &[TraceArg]) -> String {
    let shown: Vec<String> = args.iter().map(|a| a.to_json().to_string()).collect();
    format!("{effect}({})", shown.join(", "))
}

impl<W: Write + Send> Host for ReplayHost<W> {
    fn timeout_ms(&self) -> Option<u64> {
        self.timeout_ms
    }

    fn effect(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Result<Value, String> {
        let (at, task_at) = self.next_of(task);
        // In a trace whose every line is the entry's, a spawned task has no line.
        let at = at.filter(|_| !self.none_left(task));
        let Some(at) = at else {
            let d = Divergence {
                at: self.entries.len() + 1,
                task: task.clone(),
                task_at,
                recorded: None,
                called: Some(show_call(name, args)),
            };
            return Err(self.diverged(d));
        };
        let e = &self.entries[at];
        let same_args = || {
            e.args.len() == args.len()
                && e.args.iter().zip(args).all(|(recorded, a)| recorded.is(a))
        };
        if e.channel.is_some() || e.effect != name || !same_args() {
            let d = Divergence {
                at: at + 1,
                task: task.clone(),
                task_at,
                recorded: Some(e.shown()),
                called: Some(show_call(name, args)),
            };
            return Err(self.diverged(d));
        }
        let result = e.result.clone();
        let mut written = None;
        if result.is_ok() {
            if let Some(error) = refused_arguments(name, args) {
                return Err(error);
            }
            match name {
                "print" => written = Some(Written::Out(args[0].as_text().to_string())),
                "print_raw" => written = Some(Written::Raw(args[0].as_text().to_string())),
                "eprint" => written = Some(Written::Err(args[0].as_text().to_string())),
                // The live run flushes a prompt before reading; so does the replay.
                "read_line" | "read_stdin_within" => self
                    .out
                    .flush()
                    .map_err(|e| format!("cannot write output: {e}"))?,
                "set_exit_status" => self.exit_status = exit_status(args[0].as_int())?,
                _ => {}
            }
        }
        self.matched_line(at, task, written)?;
        result
    }

    /// The lines of a call of the `net` effect, a `sleep_ms`, and a slow effect (`SLOW`)
    /// are written when the call ends, and a run that stops does not wait for it. Such
    /// a call with no line left waited when the recorded run ended, when the trace says
    /// so or does not say how its run stopped (`past`): it never ends (`Begun::Never`).
    /// So does any call of a task that the recorded run stopped in its own code. Any
    /// other call is matched by `effect`; a `sleep_ms` or a slow effect with a line
    /// returns at once.
    fn begin(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Begun {
        // A sleep too far for the clock never ended in any run, whatever the trace says
        // of how the run ended.
        if name == crate::tasks::SLEEP_MS
            && crate::poller::deadline(args[0].as_int()) == crate::poller::NEVER
        {
            // The record of a stop lists the task in this sleep: it came to it.
            if self.none_left(task) {
                self.past(task, name, None, true);
            }
            return Begun::Never;
        }
        let waits = net::is_net(name) || name == crate::tasks::SLEEP_MS || slow(name).is_some();
        if self.none_left(task) && self.past(task, name, None, waits) != Past::Diverged {
            return Begun::Never;
        }
        Begun::Done(self.effect(task, name, args))
    }

    fn exit_status(&self) -> u8 {
        self.exit_status
    }

    fn ended(&self) -> bool {
        self.divergence.is_some()
    }

    fn orders_channels(&self) -> bool {
        true
    }

    fn channel_turn(
        &mut self,
        task: &TaskId,
        channel: &ChannelId,
        kind: Kind,
    ) -> Result<Turn, String> {
        let called = format!("{} on channel {channel}", kind.name());
        let (at, task_at) = self.next_of(task);
        // The line of a `send` or a `receive` is written when it is done, so one that
        // waited when the recorded run stopped has none. A `close` never waits.
        let (at, past) = match self.none_left(task) {
            true => (
                None,
                self.past(task, kind.name(), Some(channel), kind != Kind::Close),
            ),
            false => (at, Past::Diverged),
        };
        if past != Past::Diverged {
            return Ok(Turn::Never);
        }
        let Some(at) = at else {
            let d = Divergence {
                at: self.entries.len() + 1,
                task: task.clone(),
                task_at,
                recorded: None,
                called: Some(called),
            };
            return Err(self.diverged(d));
        };
        let e = &self.entries[at];
        let n = match &e.channel {
            Some((id, n)) if id == channel && e.effect == kind.name() => *n,
            _ => {
                let d = Divergence {
                    at: at + 1,
                    task: task.clone(),
                    task_at,
                    recorded: Some(e.shown()),
                    called: Some(called),
                };
                return Err(self.diverged(d));
            }
        };
        self.matched_line(at, task, None)?;
        Ok(Turn::At(n))
    }

    fn timed_receive(
        &mut self,
        task: &TaskId,
        channel: &ChannelId,
    ) -> Result<TimedReceive, String> {
        let (at, task_at) = self.next_of(task);
        // The recorded run stopped with this call waiting. When every task waited, it
        // waited without a limit that could end (a timer set keeps a run from that end):
        // it waits as a `receive` whose turn never comes, and is listed as one.
        let (at, past) = match self.none_left(task) {
            true => (
                None,
                self.past(task, crate::tasks::RECEIVE_WITHIN, Some(channel), true),
            ),
            false => (at, Past::Diverged),
        };
        match past {
            Past::Waits => return Ok(TimedReceive::Receive(Turn::Never)),
            Past::Ended => return Ok(TimedReceive::Never),
            Past::Diverged => {}
        }
        let called = Some(format!("receive_within on channel {channel}"));
        let Some(at) = at else {
            let d = Divergence {
                at: self.entries.len() + 1,
                task: task.clone(),
                task_at,
                recorded: None,
                called,
            };
            return Err(self.diverged(d));
        };
        let e = &self.entries[at];
        let n = match &e.channel {
            Some((id, _)) if id == channel && e.effect == TIMED_OUT_OP => {
                self.matched_line(at, task, None)?;
                return Ok(TimedReceive::TimedOut);
            }
            Some((id, n)) if id == channel && e.effect == Kind::Receive.name() => *n,
            _ => {
                let d = Divergence {
                    at: at + 1,
                    task: task.clone(),
                    task_at,
                    recorded: Some(e.shown()),
                    called,
                };
                return Err(self.diverged(d));
            }
        };
        self.matched_line(at, task, None)?;
        Ok(TimedReceive::Receive(Turn::At(n)))
    }

    fn select_turn(
        &mut self,
        task: &TaskId,
        arms: &[ArmOf<'_>],
        last: crate::tasks::Last,
    ) -> Result<SelectTurn, String> {
        use crate::tasks::Last;
        let (at, task_at) = self.next_of(task);
        // The recorded run stopped with this select waiting. When every task waited, it
        // waited with no time that could end (a timer set keeps a run from that end),
        // and is listed among the tasks that wait.
        let (at, past) = match self.none_left(task) {
            true => (None, self.past(task, SELECT, None, true)),
            false => (at, Past::Diverged),
        };
        match past {
            Past::Waits => return Ok(SelectTurn::Waits),
            Past::Ended => return Ok(SelectTurn::Never),
            Past::Diverged => {}
        }
        let called = Some("select".to_string());
        let Some(at) = at else {
            let d = Divergence {
                at: self.entries.len() + 1,
                task: task.clone(),
                task_at,
                recorded: None,
                called,
            };
            return Err(self.diverged(d));
        };
        let e = &self.entries[at];
        let turn = match &e.channel {
            // The first arm with the recorded operation on the recorded channel: when
            // two arms have it, a run never takes the later one (`tasks::Here::poll`
            // does not try it).
            Some((id, n)) => Kind::parse(&e.effect).and_then(|kind| {
                let arm = arms
                    .iter()
                    .position(|a| matches!(a, ArmOf::Channel(c, k) if *c == id && *k == kind))?;
                Some(SelectTurn::Channel {
                    arm,
                    turn: Turn::At(*n),
                })
            }),
            None if e.effect == SELECT => match (Took::of_args(&e.args), last) {
                (Some(Took::Wait(arm)), _) if matches!(arms.get(arm), Some(ArmOf::Wait)) => {
                    Some(SelectTurn::Wait(arm))
                }
                (Some(Took::After), Last::After(_)) | (Some(Took::Otherwise), Last::Otherwise) => {
                    Some(SelectTurn::Last)
                }
                _ => None,
            },
            None if matches!(e.effect.as_str(), "net_accept" | "net_read" | "udp_recv") => {
                let recorded_sock = e
                    .args
                    .first()
                    .and_then(TraceArg::value)
                    .and_then(|v| v.opaque::<crate::net::Socket>())
                    .map(|s| s.id().clone());
                let arm = recorded_sock.and_then(|sid| {
                    arms.iter()
                        .position(|a| matches!(a, ArmOf::Net(id, op) if *op == e.effect.as_str() && **id == sid))
                });
                arm.map(SelectTurn::Net)
            }
            None => None,
        };
        let Some(turn) = turn else {
            let d = Divergence {
                at: at + 1,
                task: task.clone(),
                task_at,
                recorded: Some(e.shown()),
                called,
            };
            return Err(self.diverged(d));
        };
        // A socket arm's trace line is matched by `Here::effect` when the arm runs,
        // which also returns the recorded Result<...> value (and handles Begun::Never).
        if !matches!(turn, SelectTurn::Net(_)) {
            // The line of a channel operation is matched here, as `channel_turn` matches it:
            // the select performs the operation at its turn without asking again.
            self.matched_line(at, task, None)?;
        }
        Ok(turn)
    }

    fn channel_diverged(
        &mut self,
        task: &TaskId,
        channel: &ChannelId,
        kind: Kind,
        recorded: u64,
        n: u64,
    ) -> String {
        let d = Divergence {
            at: self.count,
            task: task.clone(),
            task_at: 0,
            recorded: Some(format!("{} #{recorded} on channel {channel}", kind.name())),
            called: Some(format!("{} #{n} on channel {channel}", kind.name())),
        };
        let place = d.recorded.clone().unwrap_or_default();
        self.divergence = Some(d);
        format!(
            "replay diverged: task `{task}` made {} #{n} on channel {channel}, but the trace has {place}",
            kind.name()
        )
    }

    fn ends_waits(&self) -> bool {
        !self.waiting
    }

    fn counts(&self) -> Counting {
        // Also for a trace of a run that did not end well and does not say how it
        // stopped: `Counted` counts the channel operations that wait for the end of
        // such a replay (`ends_waits`). Also when any task was cancelled (plan 109), so
        // cancelled tasks stop at their exact recorded step count.
        match self.stop.is_some() || self.stopped || !self.cancelled_tasks.is_empty() {
            true => Counting::Follows,
            false => Counting::No,
        }
    }

    fn replay_cancel(&self, task: &TaskId) -> Option<ReplayCancel> {
        Some(match self.cancelled_tasks.get(task) {
            None => ReplayCancel::NotCancelled,
            Some(None) => ReplayCancel::BeforeStart,
            Some(Some(steps)) => ReplayCancel::AtSteps(*steps),
        })
    }

    fn replay_none_left(&self, task: &TaskId) -> bool {
        self.none_left(task)
    }

    fn followed(&mut self, task: &TaskId) -> Option<u64> {
        Some(self.stop.as_ref()?.tasks.get(task)?.steps)
    }

    fn early(&mut self, task: &TaskId, counted: u64, what: Early<'_>) -> Option<String> {
        let steps = self.followed(task)?;
        // What the task did, and the call when it is one.
        let (did, called) = match what {
            Early::End => ("ended the task".to_string(), None),
            Early::Error(message) => (format!("stopped the task with an error: {message}"), None),
            Early::Step => ("counted more steps".to_string(), None),
            _ if counted < steps && !self.none_left(task) => return None,
            Early::Effect(name, args) => {
                let call = show_call(name, args);
                (format!("called {call}"), Some(call))
            }
            Early::Channel(kind, channel) => {
                let call = format!("{} on channel {channel}", kind.name());
                (format!("called {call}"), Some(call))
            }
            Early::Select => ("called select".to_string(), Some("select".to_string())),
        };
        let by = (self.stop.as_ref()).and_then(|s| s.stopped_by(s.tasks.get(task)?));
        Some(match (counted > steps, by) {
            (true, Some(by)) => self.diverged_at_count(task, steps, by, did, called),
            _ => self.diverged_early(task, counted, steps, did, called),
        })
    }

    fn at_count(&mut self, task: &TaskId) -> AtCount {
        let Some(steps) = self.followed(task) else {
            return AtCount::Waits;
        };
        if !self.none_left(task) {
            let (at, task_at) = self.next_of(task);
            let recorded = at.map(|at| self.entries[at].shown());
            let message = format!(
                "replay diverged after {} of {}: the recorded task had made effect \
                 #{task_at} of the task by then, {}, but the program counted one step more \
                 before it",
                steps_of(steps),
                who(task),
                recorded.clone().unwrap_or_default()
            );
            self.divergence = Some(Divergence {
                at: at.unwrap_or(self.entries.len()) + 1,
                task: task.clone(),
                task_at,
                recorded,
                called: None,
            });
            self.diverged_at_a_call
                .get_or_insert_with(|| message.clone());
            return AtCount::Diverged(message);
        }
        self.arrived(task);
        // At the step limit the recorded task asked for this step too.
        match (self.stop.as_ref()).and_then(|s| s.stopped_by(s.tasks.get(task)?)) {
            Some(StoppedBy::Error | StoppedBy::Call | StoppedBy::Wait(_)) => AtCount::Goes,
            Some(StoppedBy::Limit | StoppedBy::Step) | None => AtCount::Waits,
        }
    }

    fn ended_at_count(&mut self, task: &TaskId, failed: Option<&str>) -> Option<String> {
        let stop = self.stop.as_ref()?;
        let t = stop.tasks.get(task)?;
        let by = stop.stopped_by(t);
        let did = match (&by, failed) {
            // The recorded task stopped with an error here, as this one did.
            (Some(StoppedBy::Error), Some(_)) => None,
            (Some(_), Some(message)) => Some(format!("stopped the task with an error: {message}")),
            (Some(_), None) => Some("ended the task".to_string()),
            (None, _) => None,
        };
        let steps = t.steps;
        match (by, did) {
            (Some(by), Some(did)) => Some(self.diverged_at_count(task, steps, by, did, None)),
            _ => {
                self.arrived(task);
                if let Some(stop) = &mut self.stop {
                    stop.ended.insert(task.clone());
                }
                None
            }
        }
    }

    fn arrived(&mut self, task: &TaskId) {
        if let Some(stop) = &mut self.stop
            && stop
                .tasks
                .get(task)
                .is_some_and(|t| t.in_code() || t.state == ERRORED)
        {
            stop.arrived.insert(task.clone());
        }
    }

    fn spawns(&mut self, task: &TaskId, spawned: u32, counted: u64, steps: u64) -> Spawns {
        let made = (self.stop.as_ref())
            .and_then(|s| s.tasks.get(task))
            .is_none_or(|t| spawned < t.spawned);
        if made || !self.none_left(task) {
            return Spawns::Goes;
        }
        if counted < steps {
            self.diverged_early(task, counted, steps, SPAWNED.to_string(), None);
            return Spawns::Diverged;
        }
        let by = (self.stop.as_ref()).and_then(|s| s.stopped_by(s.tasks.get(task)?));
        if let Some(by) = by {
            self.diverged_at_count(task, steps, by, SPAWNED.to_string(), None);
            return Spawns::Diverged;
        }
        self.arrived(task);
        Spawns::Waits
    }

    fn diverged_at_a_call(&self) -> Option<String> {
        self.diverged_at_a_call.clone()
    }

    fn step_limit(&mut self, given: Option<u64>) -> Option<u64> {
        let Some(stop) = &mut self.stop else {
            return given;
        };
        let Some(recorded) = stop.step_limit else {
            return given;
        };
        stop.limited = given.is_none_or(|given| given >= recorded);
        Some(given.map_or(recorded, |given| given.min(recorded)))
    }

    fn out_of_steps(&mut self) -> Option<String> {
        let stop = self.stop.as_ref().filter(|s| s.limited)?;
        if self.divergence.is_some() {
            return None;
        }
        let limit = stop.step_limit?;
        let message = format!(
            "replay diverged: the program counted more steps than the recorded run, which \
             stopped at its limit of {}",
            steps_of(limit)
        );
        self.divergence = Some(Divergence {
            at: self.entries.len() + 1,
            task: stop.by.clone(),
            task_at: self.next_of(&stop.by).1,
            recorded: Some("the step limit".to_string()),
            called: None,
        });
        Some(message)
    }

    fn missed(&mut self) -> Option<(TaskId, Missed)> {
        let stop = self.stop.as_ref()?;
        if self.divergence.is_some() || self.count != self.entries.len() {
            return None;
        }
        // A replay of a run that stopped at its step limit runs until every task is at
        // its place. One of a run that stopped another way stops where its lines say,
        // and a task in its own code may then be anywhere before its count.
        let limited = stop.step_limit.is_some();
        let missed = (stop.tasks.values())
            .filter(|t| match limited {
                true => Followed::expected(t),
                false => Followed::in_a_call(t),
            })
            .filter(|t| !stop.arrived.contains(&t.task))
            .min_by_key(|t| t.task.parts())?;
        let (place, recorded) = match (Followed::in_a_call(missed), &missed.channel) {
            (true, Some(channel)) => {
                let call = format!("{} on channel {channel}", missed.state);
                (Missed::Call(call.clone()), call)
            }
            (true, None) => (Missed::Call(missed.state.clone()), missed.state.clone()),
            (false, _) => (
                Missed::Steps(missed.steps),
                format!("{} steps", missed.steps),
            ),
        };
        let task = missed.task.clone();
        self.divergence = Some(Divergence {
            at: self.entries.len() + 1,
            task: task.clone(),
            task_at: missed.lines as usize + 1,
            recorded: Some(recorded),
            called: None,
        });
        Some((task, place))
    }

    fn lines_unused(&mut self) -> Option<String> {
        self.stop.as_ref()?;
        let left = self.entries.len() - self.count;
        if self.divergence.is_some() || left == 0 {
            return None;
        }
        // As `finish` for a program that ended well with lines left.
        let first = self.next;
        let next = &self.entries[first];
        let task_at = match self.by_task.get(&next.task) {
            Some((_, done)) => done + 1,
            None => first + 1,
        };
        self.divergence = Some(Divergence {
            at: first + 1,
            task: next.task.clone(),
            task_at,
            recorded: Some(next.shown()),
            called: None,
        });
        Some(format!(
            "replay diverged: the program stopped with {left} recorded effect(s) unused"
        ))
    }

    fn recorded_stop(
        &mut self,
        counted: u64,
        frames_of: &mut dyn FnMut(&TaskId) -> Option<Json>,
    ) -> Option<Result<RecordedError, String>> {
        let stop = self.stop.as_ref()?;
        stop.step_limit?;
        let came = self.divergence.is_none()
            && self.count == self.entries.len()
            && (stop.tasks.values())
                .all(|t| !Followed::expected(t) || stop.arrived.contains(&t.task));
        if !came {
            return None;
        }
        // The recorded count has one step more, the step that found the run over.
        let recorded = stop.steps.saturating_sub(1);
        if counted != recorded {
            let message = format!(
                "replay diverged: the program counted {} to the place where the recorded \
                 run stopped, and the recorded run counted {}",
                steps_of(counted),
                steps_of(recorded)
            );
            self.divergence = Some(Divergence {
                at: self.entries.len() + 1,
                task: stop.by.clone(),
                task_at: self.next_of(&stop.by).1,
                recorded: Some(steps_of(recorded)),
                called: Some(steps_of(counted)),
            });
            return Some(Err(message));
        }
        // The task that found no steps left asked for the same step: in another
        // function, when the program changed in a way that kept the count. The lines
        // and columns of the frames are not compared: they move with any change of the
        // text. So a change that keeps every count and moves the task to another place
        // of the same functions is not found.
        if stop.frames_omitted == 0
            && let Some(now) = frames_of(&stop.by)
            && functions_of(&now) != functions_of(&stop.frames)
        {
            let (was, is) = (functions_of(&stop.frames), functions_of(&now));
            let message = format!(
                "replay diverged: the recorded run found no steps left in {}, in {}, and the \
                 program is in {} after the same steps",
                who(&stop.by),
                was.join(", called from "),
                is.join(", called from ")
            );
            self.divergence = Some(Divergence {
                at: self.entries.len() + 1,
                task: stop.by.clone(),
                task_at: self.next_of(&stop.by).1,
                recorded: Some(was.join(" ")),
                called: Some(is.join(" ")),
            });
            return Some(Err(message));
        }
        Some(Ok(RecordedError {
            message: stop.error.clone().unwrap_or_default(),
            frames: stop.frames.clone(),
            frames_omitted: stop.frames_omitted,
        }))
    }

    fn every_task_waits(&mut self) -> Option<String> {
        if self.waiting || self.divergence.is_some() {
            return None;
        }
        self.divergence = Some(Divergence {
            at: self.next + 1,
            task: TaskId::root(),
            task_at: 0,
            recorded: (self.next < self.entries.len()).then(|| self.entries[self.next].shown()),
            called: None,
        });
        Some(
            "replay diverged: every task waited, but the recorded run did not stop that way".into(),
        )
    }

    fn finish(&mut self) -> Result<(), String> {
        let left = self.entries.len() - self.count;
        if left > 0 {
            let first = self.next;
            let next = &self.entries[first];
            let task_at = match self.by_task.get(&next.task) {
                Some((_, done)) => done + 1,
                None => first + 1,
            };
            self.divergence = Some(Divergence {
                at: first + 1,
                task: next.task.clone(),
                task_at,
                recorded: Some(next.shown()),
                called: None,
            });
            return Err(format!(
                "replay diverged: the program ended with {left} recorded effect(s) unused"
            ));
        }
        Host::flush(self)
    }

    fn flush(&mut self) -> Result<(), String> {
        self.out
            .flush()
            .map_err(|e| format!("cannot write output: {e}"))
    }
}

/// The JSON form of a `Bytes`: a string with one character per byte, the character whose
/// code is the byte, so ASCII stays readable and every byte is exact.
pub fn bytes_text(b: &crate::value::Bytes) -> String {
    b.as_slice().iter().map(|&x| char::from(x)).collect()
}

/// The `Bytes` of the JSON form `bytes_text` writes. A character above 255 is an error.
pub fn text_bytes(t: &str) -> Result<crate::value::Bytes, String> {
    let mut out = Vec::with_capacity(t.len());
    for c in t.chars() {
        match u8::try_from(u32::from(c)) {
            Ok(x) => out.push(x),
            Err(_) => {
                return Err(format!(
                    "bad bytes in trace: the character U+{:04X} is above 255",
                    u32::from(c)
                ));
            }
        }
    }
    Ok(crate::value::Bytes::from_slice(&out))
}

pub fn encode_value(v: &Value) -> Json {
    match v {
        Value::Unit => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Int(i) => Json::Num(i.to_string()),
        Value::F64(f) => Json::Object(vec![("f64".into(), Json::Str(f.to_string()))]),
        Value::Text(t) => Json::Str(t.as_str().to_string()),
        Value::Bytes(b) => Json::Object(vec![("bytes".into(), Json::Str(bytes_text(b)))]),
        Value::Record(fields) => Json::Object(vec![(
            "record".into(),
            Json::Array(fields.iter().map(encode_value).collect()),
        )]),
        Value::List(items) => Json::Object(vec![(
            "list".into(),
            Json::Array(items.iter().map(|v| encode_value(&v)).collect()),
        )]),
        // No effect takes or returns a function value; this keeps the encoder total.
        Value::Func(_) => Json::Object(vec![("function".into(), Json::Null)]),
        // A task or a channel is never an argument or a result of an effect: its type
        // cannot be one.
        // A listener or a connection is written as its id: `{"conn":"2#1"}`.
        Value::Handle(h) => match h.view() {
            handle::View::Socket(s) => {
                Json::Object(vec![(s.kind().key().into(), Json::Str(s.id().to_string()))])
            }
            // A task or a channel is never an argument or a result of an effect: its type
            // cannot be one.
            handle::View::Task(_) | handle::View::Channel(_) => panic!(
                "a task or a channel cannot be written to a trace; the checker should prevent this"
            ),
        },
        Value::Map(m) => Json::Object(vec![(
            "map".into(),
            Json::Array(
                m.iter()
                    .map(|(k, v)| Json::Array(vec![encode_value(k), encode_value(v)]))
                    .collect(),
            ),
        )]),
        Value::Variant(tag, values) => Json::Object(vec![
            ("tag".into(), Json::Num(tag.to_string())),
            (
                "values".into(),
                Json::Array(
                    values
                        .as_deref()
                        .unwrap_or(&[])
                        .iter()
                        .map(encode_value)
                        .collect(),
                ),
            ),
        ]),
    }
}

pub fn decode_value(j: &Json) -> Result<Value, String> {
    Ok(match j {
        Json::Null => Value::Unit,
        Json::Bool(b) => Value::Bool(*b),
        Json::Num(n) => Value::Int(n.parse().map_err(|_| format!("bad integer `{n}`"))?),
        Json::Str(s) => Value::text(s),
        Json::Object(fields) => match fields.as_slice() {
            [(k, Json::Str(f))] if k == "f64" => {
                Value::F64(f.parse().map_err(|_| format!("bad F64 `{f}`"))?)
            }
            [(k, Json::Str(t))] if k == "bytes" => Value::Bytes(text_bytes(t)?),
            [(k, Json::Str(id))] if k == "listener" || k == "conn" || k == "udp" => {
                let kind = match k.as_str() {
                    "listener" => net::Kind::Listener,
                    "udp" => net::Kind::Udp,
                    _ => net::Kind::Conn,
                };
                let id =
                    net::SocketId::parse(id).ok_or_else(|| format!("bad {k} in trace: {j}"))?;
                Value::handle(net::Socket::recorded(id, kind))
            }
            [(k, Json::Array(items))] if k == "record" => Value::Record(
                items
                    .iter()
                    .map(decode_value)
                    .collect::<Result<Vec<_>, _>>()?
                    .into(),
            ),
            [(k, Json::Array(items))] if k == "list" => Value::List(
                items
                    .iter()
                    .map(decode_value)
                    .collect::<Result<Items, _>>()?,
            ),
            [(k, Json::Array(pairs))] if k == "map" => {
                let mut map = Map::with_capacity(pairs.len());
                let data = map.make_mut();
                for pair in pairs {
                    let Json::Array(kv) = pair else {
                        return Err(format!("bad map entry in trace: {pair}"));
                    };
                    let [k, v] = kv.as_slice() else {
                        return Err(format!("bad map entry in trace: {pair}"));
                    };
                    let key = decode_value(k)?;
                    if !Key::allowed(&key) {
                        return Err(format!("bad map key in trace: {k}"));
                    }
                    let key = Key(key);
                    if data.get(&key).is_some() {
                        return Err(format!("repeated map key in trace: {k}"));
                    }
                    data.insert(key, decode_value(v)?);
                }
                Value::Map(map)
            }
            [(t, Json::Num(tag)), (v, Json::Array(items))] if t == "tag" && v == "values" => {
                let tag = tag.parse().map_err(|_| format!("bad tag `{tag}`"))?;
                let values = items
                    .iter()
                    .map(decode_value)
                    .collect::<Result<Vec<_>, _>>()?;
                Value::variant(tag, values)
            }
            _ => return Err(format!("unknown value in trace: {j}")),
        },
        Json::Array(_) => return Err(format!("unknown value in trace: {j}")),
    })
}

pub fn write_trace(trace: &Trace) -> String {
    let mut header = vec![
        ("rift_trace".into(), Json::Num("1".into())),
        ("version".into(), Json::Str(crate::VERSION.into())),
        ("entry".into(), Json::Str(trace.entry.clone())),
        ("program".into(), Json::Str(trace.program.clone())),
    ];
    if let Some(returned) = &trace.returned {
        header.push(("returned".into(), returned.to_json()));
    }
    if trace.waiting {
        header.push(("waiting".into(), Json::Bool(true)));
    }
    let header = Json::Object(header);
    let mut out = format!("{header}\n");
    for e in &trace.entries {
        if let Some((id, n)) = &e.channel {
            let mut fields = vec![
                ("channel".into(), Json::Str(id.to_string())),
                ("op".into(), Json::Str(e.effect.clone())),
            ];
            if e.effect != TIMED_OUT_OP {
                fields.push(("n".into(), Json::Num(n.to_string())));
            }
            if !e.task.is_root() {
                fields.push(("task".into(), Json::Str(e.task.to_string())));
            }
            out.push_str(&format!("{}\n", Json::Object(fields)));
            continue;
        }
        if e.effect == CANCELLED_EFFECT && e.channel.is_none() {
            let mut fields = vec![
                ("cancelled".into(), Json::Bool(true)),
                ("task".into(), Json::Str(e.task.to_string())),
            ];
            match e.args.first() {
                Some(TraceArg::Value(Value::Int(n))) => {
                    fields.push(("steps".into(), Json::Num(n.to_string())))
                }
                _ => fields.push(("started".into(), Json::Bool(false))),
            }
            out.push_str(&format!("{}\n", Json::Object(fields)));
            continue;
        }
        let mut fields = vec![
            ("effect".into(), Json::Str(e.effect.clone())),
            (
                "args".into(),
                Json::Array(e.args.iter().map(TraceArg::to_json).collect()),
            ),
            match &e.result {
                Ok(v) => ("result".into(), encode_value(v)),
                Err(m) => ("error".into(), Json::Str(m.clone())),
            },
        ];
        if !e.task.is_root() {
            fields.push(("task".into(), Json::Str(e.task.to_string())));
        }
        let line = Json::Object(fields);
        out.push_str(&format!("{line}\n"));
    }
    if let Some(stopped) = &trace.stopped {
        out.push_str(&format!("{}\n", stopped.to_json()));
    }
    out
}

pub fn read_trace(text: &str) -> Result<Trace, String> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let header = json::parse(lines.next().ok_or("the trace is empty")?)?;
    if header.get("rift_trace").is_none() {
        return Err("the first line is not a Rift trace header".into());
    }
    let field = |j: &Json, k: &str| -> Result<String, String> {
        match j.get(k) {
            Some(Json::Str(s)) => Ok(s.clone()),
            _ => Err(format!("the trace header has no `{k}`")),
        }
    };
    let mut trace = Trace {
        entry: field(&header, "entry")?,
        program: field(&header, "program")?,
        entries: Vec::new(),
        returned: header
            .get("returned")
            .map(Returned::from_json)
            .transpose()?,
        waiting: match header.get("waiting") {
            None => false,
            Some(Json::Bool(b)) => *b,
            Some(other) => return Err(format!("the trace header has a bad `waiting`: {other}")),
        },
        stopped: None,
    };
    for (i, line) in lines.enumerate() {
        let j = json::parse(line).map_err(|e| format!("trace line {}: {e}", i + 2))?;
        if trace.stopped.is_some() {
            return Err(format!("trace line {}: a line after `stopped`", i + 2));
        }
        if let Some(stopped) = j.get("stopped") {
            let stopped = Stopped::from_json(stopped);
            trace.stopped = Some(stopped.map_err(|e| format!("trace line {}: {e}", i + 2))?);
            continue;
        }
        let task = match j.get("task") {
            None => TaskId::root(),
            Some(Json::Str(t)) => TaskId::parse(t)
                .filter(|id| !id.is_root())
                .ok_or_else(|| format!("trace line {}: a bad `task`: {t:?}", i + 2))?,
            Some(other) => return Err(format!("trace line {}: a bad `task`: {other}", i + 2)),
        };
        if j.get("cancelled") == Some(&Json::Bool(true)) {
            let bad = |what: &str| format!("trace line {}: a bad `{what}`", i + 2);
            let args = match j.get("steps") {
                Some(Json::Num(s)) => match s.parse::<u64>() {
                    Ok(n) => vec![TraceArg::Value(Value::Int(n as i64))],
                    Err(_) => return Err(bad("steps")),
                },
                None => Vec::new(),
                _ => return Err(bad("steps")),
            };
            trace.entries.push(TraceEntry {
                task,
                effect: CANCELLED_EFFECT.to_string(),
                args,
                result: Ok(Value::Unit),
                channel: None,
            });
            continue;
        }
        if let Some(c) = j.get("channel") {
            let bad = |what: &str| format!("trace line {}: a bad `{what}`", i + 2);
            let id = match c {
                Json::Str(s) => ChannelId::parse(s).ok_or_else(|| bad("channel"))?,
                _ => return Err(bad("channel")),
            };
            if let Some(Json::Str(op)) = j.get("op")
                && op == TIMED_OUT_OP
            {
                if j.get("n").is_some() {
                    return Err(bad("n"));
                }
                trace.entries.push(TraceEntry {
                    task,
                    effect: TIMED_OUT_OP.to_string(),
                    args: Vec::new(),
                    result: Ok(Value::Unit),
                    channel: Some((id, 0)),
                });
                continue;
            }
            let kind = match j.get("op") {
                Some(Json::Str(s)) => Kind::parse(s).ok_or_else(|| bad("op"))?,
                _ => return Err(bad("op")),
            };
            let n = match j.get("n") {
                Some(Json::Num(s)) => s
                    .parse::<u64>()
                    .ok()
                    .filter(|&n| n > 0)
                    .ok_or_else(|| bad("n"))?,
                _ => return Err(bad("n")),
            };
            trace.entries.push(TraceEntry {
                task,
                effect: kind.name().to_string(),
                args: Vec::new(),
                result: Ok(Value::Unit),
                channel: Some((id, n)),
            });
            continue;
        }
        let effect = match j.get("effect") {
            Some(Json::Str(s)) => s.clone(),
            _ => return Err(format!("trace line {}: no `effect`", i + 2)),
        };
        let args = match j.get("args") {
            Some(Json::Array(a)) => {
                (a.iter().map(TraceArg::from_json)).collect::<Result<_, _>>()?
            }
            _ => return Err(format!("trace line {}: no `args`", i + 2)),
        };
        let result = match (j.get("result"), j.get("error")) {
            (Some(v), None) => Ok(decode_value(v)?),
            (None, Some(Json::Str(m))) => Err(m.clone()),
            _ => {
                return Err(format!(
                    "trace line {}: needs exactly one of `result` and `error`",
                    i + 2
                ));
            }
        };
        trace.entries.push(TraceEntry {
            task,
            effect,
            args,
            result,
            channel: None,
        });
    }
    Ok(trace)
}

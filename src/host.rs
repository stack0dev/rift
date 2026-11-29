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

use std::io::{BufRead, Read, Write};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use std::collections::{BTreeMap, HashMap, VecDeque};

use crate::channel::{ChannelId, Kind, Turn};
use crate::handle;
use crate::json::{self, Json};
use crate::net;
use crate::observe::Seen;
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
    /// `channel`, from the task's next line. `Err` with the message of a divergence when
    /// the line is not such an operation; the host has then ended.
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
    /// no line left in a trace of a run that did not end well gives `Never`. `Err` with
    /// the message of a divergence for any other line; the host has then ended.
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
    /// rest. No line left in a trace of a run that did not end well gives `Never`. `Err`
    /// with the message of a divergence for any other line; the host has then ended.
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

    /// Whether the run tells the host what each task does (`observe`): the host of
    /// `rift trace` (`crate::observe`). The run reads it once.
    fn observes(&self) -> bool {
        false
    }

    /// In a run whose host observes: `task` did `seen`.
    fn observe(&mut self, _task: &TaskId, _seen: Seen<'_>) {}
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
    fn args(self) -> Vec<Value> {
        match self {
            Took::Wait(arm) => vec![Value::text("wait"), Value::Int(arm as i64 + 1)],
            Took::After => vec![Value::text("after")],
            Took::Otherwise => vec![Value::text("otherwise")],
        }
    }

    /// What the `args` of a `select` line say, or `None` when they are no such line's.
    pub fn of_args(args: &[Value]) -> Option<Took> {
        match args {
            [Value::Text(t), Value::Int(arm)] if t.as_str() == "wait" && *arm >= 1 => {
                Some(Took::Wait(*arm as usize - 1))
            }
            [Value::Text(t)] if t.as_str() == "after" => Some(Took::After),
            [Value::Text(t)] if t.as_str() == "otherwise" => Some(Took::Otherwise),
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
    /// The effect never ends: in a replay of a run that stopped while tasks waited on the
    /// network, a call of the `net` effect that has no line left. Its task waits until the
    /// run stops, as it did in the recorded run.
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
}

impl Cancel {
    /// The run stopped: kills the child process the effect runs, if any.
    pub fn stop(&self) {
        let mut s = lock(&self.state);
        s.stopped = true;
        #[cfg(unix)]
        if let Some(pid) = s.child {
            // SAFETY: `kill` has no memory precondition. The child has not been reaped
            // (`wait`), so `pid` is still its id.
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        }
    }

    /// Starts `command`, unless the run stopped.
    fn spawn(&self, command: &mut std::process::Command) -> std::io::Result<std::process::Child> {
        let mut s = lock(&self.state);
        if s.stopped {
            return Err(std::io::Error::other("the run stopped"));
        }
        let child = command.spawn()?;
        s.child = Some(child.id());
        Ok(child)
    }

    /// Waits until `child`, which `spawn` started, exits, and reaps it.
    fn wait(&self, child: &mut std::process::Child) -> std::io::Result<std::process::ExitStatus> {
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
            if r == 0 || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                break;
            }
        }
        lock(&self.state).child = None;
        child.wait()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TraceEntry {
    /// The task that made the effect.
    pub task: TaskId,
    /// The effect, or for a channel operation its name (`Kind::name`).
    pub effect: String,
    pub args: Vec<Value>,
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
            None => show_call(&self.effect, &self.args),
        }
    }
}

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
}

/// Performs real effects. Optionally records each one.
pub struct LiveHost<W: Write> {
    out: W,
    rng: u64,
    /// What `program_args` returns.
    args: Vec<String>,
    /// What `read_line` reads.
    input: Input,
    exit_status: u8,
    pub recorded: Option<Vec<TraceEntry>>,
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
            recorded: record.then(Vec::new),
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

    fn next_random(&mut self) -> u64 {
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

impl<W: Write> LiveHost<W> {
    fn perform(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        Ok(match name {
            "print" => {
                writeln!(self.out, "{}", args[0].as_text())
                    .map_err(|e| format!("cannot write output: {e}"))?;
                Value::Unit
            }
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
            "set_exit_status" => {
                let status = args[0].as_int();
                self.exit_status = exit_status(status)?;
                Value::Unit
            }
            "program_args" => Value::List(self.args.iter().map(|a| Value::text(a)).collect()),
            "env_get" => match std::env::var(args[0].as_text()) {
                Ok(v) => some(Value::text(&v)),
                Err(_) => none(),
            },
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
        let Some(&(slow, kind)) = SLOW.iter().find(|&&(s, _)| s == name) else {
            return Begun::Done(self.perform(name, args));
        };
        if slow == "read_line" && matches!(self.input, Input::Text(_)) {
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
        let args = args.to_vec();
        Begun::Perform(Perform::new(kind, move |cancel| {
            perform_slow(slow, &args, reader.as_deref(), cancel)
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
                args: args.iter().map(detached).collect(),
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
    cancel: &Cancel,
) -> Result<Value, String> {
    Ok(match name {
        "read_line" => {
            let mut line = String::new();
            let read = match reader {
                Some(r) => lock(r).read_line(&mut line),
                None => std::io::stdin().read_line(&mut line),
            };
            line_read(read, line)?
        }
        "file_read" => {
            let path = args[0].as_text();
            io_result(match std::fs::read(path) {
                Err(e) => Err(failed("read", path, e)),
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(t) => Ok(Value::text(&t)),
                    Err(_) => Err(format!("cannot read `{path}`: the file is not UTF-8 text")),
                },
            })
        }
        "file_write" => {
            let path = args[0].as_text();
            fs_unit(std::fs::write(path, args[1].as_text()), "write", path)
        }
        "file_append" => {
            let path = args[0].as_text();
            let appended = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(path)
                .and_then(|mut f| f.write_all(args[1].as_text().as_bytes()));
            fs_unit(appended, "append to", path)
        }
        "file_read_bytes" => {
            let path = args[0].as_text();
            io_result(match std::fs::read(path) {
                Err(e) => Err(failed("read", path, e)),
                Ok(bytes) => Ok(Value::Bytes(crate::value::Bytes::from_slice(&bytes))),
            })
        }
        "file_write_bytes" => {
            let path = args[0].as_text();
            let content = args[1].as_bytes().as_slice();
            fs_unit(std::fs::write(path, content), "write", path)
        }
        "file_append_bytes" => {
            let path = args[0].as_text();
            let appended = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(path)
                .and_then(|mut f| f.write_all(args[1].as_bytes().as_slice()));
            fs_unit(appended, "append to", path)
        }
        "file_exists" => Value::Bool(std::path::Path::new(args[0].as_text()).exists()),
        "file_remove" => {
            let path = args[0].as_text();
            fs_unit(std::fs::remove_file(path), "remove", path)
        }
        "dir_list" => {
            let path = args[0].as_text();
            io_result(list_dir(path).map_err(|e| failed("list", path, e)))
        }
        "dir_create" => {
            let path = args[0].as_text();
            fs_unit(std::fs::create_dir_all(path), "create", path)
        }
        "process_run" => {
            let program = args[0].as_text();
            io_result(run_process(
                program,
                args[1].as_list().values(),
                None,
                cancel,
            ))
        }
        "process_run_in" => {
            let dir = args[0].as_text();
            let program = args[1].as_text();
            io_result(run_process(
                program,
                args[2].as_list().values(),
                Some(dir),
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

/// What `read_line` reads: the process's standard input, a text in memory, or a reader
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
    Value::variant(0, vec![v])
}

fn none() -> Value {
    Value::variant(1, Vec::new())
}

/// An effect's `Result` value: `Ok(v)` or `Err(message)`. The program handles it; it does
/// not stop the program.
fn io_result(r: Result<Value, String>) -> Value {
    match r {
        Ok(v) => Value::variant(0, vec![v]),
        Err(m) => Value::variant(1, vec![Value::text(&m)]),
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

/// The error of `random_below` with a limit of 0 or less.
fn bad_limit(limit: i64) -> String {
    format!("`random_below` needs a limit above 0, but got {limit}")
}

/// The error a live run gives for these arguments before it performs the effect, if it
/// gives one. A replay gives the same error where the trace has a result: a recorded
/// result never stands for a call the program could not have made, and the checker
/// counts on the error at such a call (`crate::stops`, whose table has a check for each
/// of these). `set_exit_status` is checked where its status is kept.
fn refused_arguments(name: &str, args: &[Value]) -> Option<String> {
    match name {
        "random_below" => Some(args[0].as_int()).filter(|&l| l <= 0).map(bad_limit),
        "net_read" | "net_read_within" | "udp_recv" | "udp_recv_within" => Some(args[1].as_int())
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
fn list_dir(path: &str) -> std::io::Result<Value> {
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
    dir: Option<&str>,
    cancel: &Cancel,
) -> Result<Value, String> {
    let mut command = match dir {
        Some(d) => {
            if !std::path::Path::new(d).is_dir() {
                return Err(format!(
                    "cannot run `{program}` in `{d}`: no such directory"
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
    let out = output(&mut command, cancel).map_err(|e| match dir {
        Some(d) => format!("cannot run `{program}` in `{d}`: {}", io_message(&e)),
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
    cancel: &Cancel,
) -> std::io::Result<std::process::Output> {
    let mut child = cancel.spawn(command)?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let read = match (stdout, stderr) {
        (Some(o), Some(e)) => read_both(o, e),
        _ => unreachable!("the command's standard output and error are pipes"),
    };
    // Reaped also when a read failed, so that no child is left.
    let status = cancel.wait(&mut child)?;
    let (stdout, stderr) = read?;
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// Reads a child's standard output and error to their ends, both at once, as
/// `Command::output` does, so that a child that fills one pipe while the other is read
/// does not wait for good.
#[cfg(unix)]
fn read_both(
    mut out: std::process::ChildStdout,
    mut err: std::process::ChildStderr,
) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    use std::os::fd::AsRawFd;
    let mut bufs = (Vec::new(), Vec::new());
    let mut open = [true, true];
    let mut chunk = [0u8; 8192];
    while open[0] || open[1] {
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
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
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
        let result = crate::ffi::call(spec, args);
        self.record(task, effect_name, args, &result);
        result
    }

    fn orders_channels(&self) -> bool {
        self.recorded.is_some()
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
        Host::flush(self)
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
/// file. A trace in which no line has a task, as before tasks had ids, is matched line by
/// line in the order of the file.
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
}

impl<W: Write> ReplayHost<W> {
    pub fn new(out: W, trace: Trace) -> ReplayHost<W> {
        let waiting = trace.waiting;
        let stopped = trace.returned != Some(Returned::Ok);
        let entries = trace.entries;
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
        }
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
                Some(Written::Err(text)) => write_stderr(&mut self.out, &text)?,
                None => {}
            }
            self.next += 1;
        }
        Ok(())
    }

    /// Records the divergence `d` and returns its message.
    fn diverged(&mut self, d: Divergence) -> String {
        let place = if d.task.is_root() || self.in_order {
            format!("effect #{}", d.at)
        } else {
            format!("effect #{}, effect #{} of task {}", d.at, d.task_at, d.task)
        };
        let called = d.called.clone().unwrap_or_default();
        let message = match &d.recorded {
            None if d.task.is_root() || self.in_order => {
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
        message
    }
}

fn show_call(effect: &str, args: &[Value]) -> String {
    let shown: Vec<String> = args.iter().map(|a| encode_value(a).to_string()).collect();
    format!("{effect}({})", shown.join(", "))
}

impl<W: Write + Send> Host for ReplayHost<W> {
    fn effect(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Result<Value, String> {
        let (at, task_at) = self.next_of(task);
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
        if e.channel.is_some() || e.effect != name || e.args != args {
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
                "eprint" => written = Some(Written::Err(args[0].as_text().to_string())),
                // The live run flushes a prompt before reading; so does the replay.
                "read_line" => self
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

    /// A call of the `net` effect that has no line left, in a trace of a run that did not
    /// end well (every task waited, it stopped with an error, its entry returned `Err`,
    /// or it was ended from outside), waited on the network when the recorded run ended:
    /// it never ends (`Begun::Never`). So does a `sleep_ms` with no line left: the task
    /// slept when the recorded run ended, and the line of a sleep is written at its end.
    /// Any other call is matched by `effect`; a `sleep_ms` with a line returns at once.
    fn begin(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Begun {
        // A sleep too far for the clock never ended in any run, whatever the trace says
        // of how the run ended.
        if name == crate::tasks::SLEEP_MS
            && crate::poller::deadline(args[0].as_int()) == crate::poller::NEVER
        {
            return Begun::Never;
        }
        let waits = net::is_net(name) || name == crate::tasks::SLEEP_MS;
        // In a trace whose every line is the entry's, a spawned task has no line.
        let none_left = |h: &Self| h.next_of(task).0.is_none() || (h.in_order && !task.is_root());
        if (self.waiting || self.stopped) && waits && none_left(self) {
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
        let Some(at) = at else {
            // The recorded run stopped with this operation waiting, when every task
            // waited: it never goes on.
            if self.waiting {
                return Ok(Turn::Never);
            }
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
        let none_left = at.is_none() || (self.in_order && !task.is_root());
        // The recorded run stopped with this call waiting. When every task waited, it
        // waited without a limit that could end (a timer set keeps a run from that end):
        // it waits as a `receive` whose turn never comes, and is listed as one.
        if none_left && self.waiting {
            return Ok(TimedReceive::Receive(Turn::Never));
        }
        if none_left && self.stopped {
            return Ok(TimedReceive::Never);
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
        let none_left = at.is_none() || (self.in_order && !task.is_root());
        // The recorded run stopped with this select waiting. When every task waited, it
        // waited with no time that could end (a timer set keeps a run from that end),
        // and is listed among the tasks that wait.
        if none_left && self.waiting {
            return Ok(SelectTurn::Waits);
        }
        if none_left && self.stopped {
            return Ok(SelectTurn::Never);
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
        // The line of a channel operation is matched here, as `channel_turn` matches it:
        // the select performs the operation at its turn without asking again.
        self.matched_line(at, task, None)?;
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
        let mut fields = vec![
            ("effect".into(), Json::Str(e.effect.clone())),
            (
                "args".into(),
                Json::Array(e.args.iter().map(encode_value).collect()),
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
    };
    for (i, line) in lines.enumerate() {
        let j = json::parse(line).map_err(|e| format!("trace line {}: {e}", i + 2))?;
        let task = match j.get("task") {
            None => TaskId::root(),
            Some(Json::Str(t)) => TaskId::parse(t)
                .filter(|id| !id.is_root())
                .ok_or_else(|| format!("trace line {}: a bad `task`: {t:?}", i + 2))?,
            Some(other) => return Err(format!("trace line {}: a bad `task`: {other}", i + 2)),
        };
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
            Some(Json::Array(a)) => a.iter().map(decode_value).collect::<Result<_, _>>()?,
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

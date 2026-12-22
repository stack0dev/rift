//! `rift trace` (plan 091): a replay of a trace with an observer, which lists what each
//! task did.
//!
//! A replay is exact, so what a trace leaves out is computed again: the value of each
//! channel message, which function each task runs, and where each operation is in the
//! source. The trace format does not change, and a recording does not get slower or
//! larger.
//!
//! The observer is the host of the replay (`Observer`, a `ReplayHost` inside), which says
//! it observes (`Host::observes`). The run reads that once (`tasks::Run::observes`), and
//! the paths that tell it of an event are the ones a replay already takes, or are behind
//! that flag:
//!
//! - an effect and a channel operation reach the host in every replay (`Host::begin`,
//!   `Host::channel_turn`); the value of a send and of a receive is given right after,
//!   behind the flag, on the path of a run that records or replays (`Run::orders`);
//! - a spawn and the end of a task test the flag (`Here::spawn_job`, `Run::finish`);
//! - each way of running tests a flag it read when it started (`Machine::observes`,
//!   `Rust::observes` of machine code; the typed interpreter asks `Effects::observes`)
//!   before an effect, before a channel operation, and after a `wait` got a result, to
//!   tell where it is (`Seen::At`, `Seen::Waited`).
//!
//! Each task's events are kept in its own order. The order of the run is then the trace's
//! line order for effects and channel operations, and each other event (a spawn, a
//! `wait`, a task's end) comes as soon as the events before it in its task are out and
//! what it needs is out: the first event of a spawned task needs its spawn, and a `wait`
//! the end of the task it waited for (`Orderer`). That order depends only on the program
//! and the trace, so it is the same on every thread count.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::Write;

use crate::channel::{ChannelId, Kind as OpKind, Turn};
use crate::check::{Iface, SymbolId, Ty};
use crate::host::{
    Begun, Host, ReplayHost, Sockets, TimedReceive, Trace, TraceArg, TraceEntry, encode_value,
};
use crate::json::Json;
use crate::span::Span;
use crate::store::Workspace;
use crate::tasks::TaskId;
use crate::value::{Outcome, Task, Value};
use crate::vm::{self, Limits, Trap};

/// What a task did, as the run tells the host that observes (`Host::observe`).
pub enum Seen<'a> {
    /// The next effect or channel operation of the task is at this function and span.
    At(SymbolId, Span),
    /// The task spawned `task`, whose id is `child`: a call of `func` with `args`, at `at`.
    Spawned {
        task: &'a Task,
        child: TaskId,
        func: SymbolId,
        args: &'a [Value],
        at: (SymbolId, Span),
    },
    /// The send whose turn the task took last sends this value.
    Sends(&'a Value),
    /// The receive the task made last got this value, or none from a closed channel.
    Received(Option<&'a Value>),
    /// A `wait` of the task at `at` got the result of `task`.
    Waited {
        task: &'a Task,
        at: (SymbolId, Span),
    },
    /// The call of `task` ended with `outcome`. The task `observe` names is not this one.
    Returned {
        task: &'a Task,
        outcome: &'a Outcome,
    },
    /// The line the task matched last is the line of a `select` (plan 095), which took
    /// arm `arm`, counted from 0 among its `receive`, `send`, and `wait` arms, or their
    /// count for `after` and `otherwise`; the arm is at `at`.
    Selected { arm: usize, at: (SymbolId, Span) },
}

/// The kind of an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EventKind {
    Effect,
    Send,
    Receive,
    Close,
    Spawn,
    Wait,
    Return,
    Error,
    /// A `receive_within` whose time ended before a value came (plan 094).
    TimedOut,
    /// A `select` that took its `after` or its `otherwise` arm (plan 095). A `select`
    /// that took another arm is the event of that arm's operation (`send`, `receive`,
    /// `wait`), with the arm's number.
    Select,
}

impl EventKind {
    pub const ALL: [EventKind; 10] = [
        EventKind::Effect,
        EventKind::Send,
        EventKind::Receive,
        EventKind::Close,
        EventKind::Spawn,
        EventKind::Wait,
        EventKind::Return,
        EventKind::Error,
        EventKind::TimedOut,
        EventKind::Select,
    ];

    pub fn name(self) -> &'static str {
        match self {
            EventKind::Effect => "effect",
            EventKind::Send => "send",
            EventKind::Receive => "receive",
            EventKind::Close => "close",
            EventKind::Spawn => "spawn",
            EventKind::Wait => "wait",
            EventKind::Return => "return",
            EventKind::Error => "error",
            EventKind::TimedOut => "timed_out",
            EventKind::Select => "select",
        }
    }

    fn of_op(kind: OpKind) -> EventKind {
        match kind {
            OpKind::Send => EventKind::Send,
            OpKind::Receive => EventKind::Receive,
            OpKind::Close => EventKind::Close,
        }
    }
}

/// A value as the guide prints it, cut to the length the caller set.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub text: String,
    pub cut: bool,
}

/// One event of a task, in the task's own order.
#[derive(Clone, Debug)]
struct Event {
    kind: EventKind,
    /// For an effect or a channel operation: its line among the trace's lines.
    line: Option<usize>,
    at: Option<(SymbolId, Span)>,
    /// For a channel operation: the channel and the operation's number in its order.
    channel: Option<(ChannelId, u64)>,
    /// The value a send sent or a receive got, or a task's result.
    value: Option<Shown>,
    /// For a spawn, the task spawned; for a `wait`, the task waited for.
    other: Option<TaskId>,
    /// For the end of a task whose call stopped with a run-time error: its message.
    failed: Option<String>,
    /// For the event of a `select`: the number of the arm it took among the select's
    /// `receive`, `send`, and `wait` arms, from 1; the number after the last of them for
    /// `after` and `otherwise`.
    arm: Option<usize>,
}

impl Event {
    fn new(kind: EventKind) -> Event {
        Event {
            kind,
            line: None,
            at: None,
            channel: None,
            value: None,
            other: None,
            failed: None,
            arm: None,
        }
    }
}

/// What the observer keeps of a task.
#[derive(Clone, Debug)]
struct Log {
    /// The function the task was spawned with, or the entry.
    func: SymbolId,
    /// The arguments of its spawn, each shown when it is a number, a text, or a `Bool`.
    args: Vec<Option<String>>,
    /// The task that spawned it and the position of the spawn among that task's events.
    spawned: Option<(TaskId, usize)>,
    events: Vec<Event>,
}

/// `Observer::long_args`.
type LongArgs = HashMap<(usize, usize), (Json, bool)>;

/// The host of `rift trace`: a replay that keeps what each task does.
pub struct Observer<'w, W: Write> {
    ws: &'w Workspace,
    replay: ReplayHost<W>,
    /// The most bytes of a value shown.
    value_bytes: usize,
    logs: HashMap<TaskId, Log>,
    /// The id of each task spawned, by the address of its data, which the task keeps while
    /// anything can wait for it.
    ids: HashMap<usize, TaskId>,
    /// Where each task's next effect or channel operation is (`Seen::At`).
    at: HashMap<TaskId, (SymbolId, Span)>,
    /// The element type of the channel at each channel operation, found once.
    elements: HashMap<(SymbolId, Span), Option<Ty>>,
    /// The arguments that the trace has only a digest of (`cut_json`), by the line and the
    /// argument's place. The replay runs the program, which makes them again.
    long_args: LongArgs,
}

impl<'w, W: Write> Observer<'w, W> {
    pub fn new(
        ws: &'w Workspace,
        entry: SymbolId,
        replay: ReplayHost<W>,
        value_bytes: usize,
    ) -> Self {
        let mut logs = HashMap::new();
        logs.insert(
            TaskId::root(),
            Log {
                func: entry,
                args: Vec::new(),
                spawned: None,
                events: Vec::new(),
            },
        );
        Observer {
            ws,
            replay,
            value_bytes,
            logs,
            ids: HashMap::new(),
            at: HashMap::new(),
            elements: HashMap::new(),
            long_args: HashMap::new(),
        }
    }

    fn log(&mut self, task: &TaskId) -> &mut Log {
        self.logs.entry(task.clone()).or_insert_with(|| Log {
            func: SymbolId::MAX,
            args: Vec::new(),
            spawned: None,
            events: Vec::new(),
        })
    }

    /// Adds `e` to the events of `task`, at the place `Seen::At` gave last.
    fn push(&mut self, task: &TaskId, mut e: Event) {
        if e.at.is_none() {
            e.at = self.at.remove(task);
        }
        self.log(task).events.push(e);
    }

    /// The event of the effect `args` was passed to, when the call matched a line.
    fn matched_effect(&mut self, task: &TaskId, before: usize, args: &[Value]) {
        if self.replay.matched() == before {
            return;
        }
        let line = self.replay.last_matched();
        for (i, recorded) in self.replay.entries()[line].args.iter().enumerate() {
            if let (TraceArg::Digest { .. }, Some(Value::Bytes(b))) = (recorded, args.get(i)) {
                // A byte is at least one byte of JSON, so the bytes past the cut are not seen.
                let seen = b.as_slice().len().min(self.value_bytes);
                let seen = crate::value::Bytes::from_slice(&b.as_slice()[..seen]);
                let shown = cut_json(encode_value(&Value::Bytes(seen)), self.value_bytes);
                self.long_args.insert((line, i), shown);
            }
        }
        self.matched_line(task, before);
    }

    /// The event of the line matched last, when the call before matched one.
    fn matched_line(&mut self, task: &TaskId, before: usize) {
        if self.replay.matched() == before {
            return;
        }
        let line = self.replay.last_matched();
        let entry = &self.replay.entries()[line];
        let mut e = match &entry.channel {
            Some((id, n)) => {
                let kind = match entry.effect == crate::host::TIMED_OUT_OP {
                    true => EventKind::TimedOut,
                    false => {
                        OpKind::parse(&entry.effect).map_or(EventKind::Effect, EventKind::of_op)
                    }
                };
                let mut e = Event::new(kind);
                e.channel = Some((id.clone(), *n));
                e
            }
            // The line of a `select` that took a `wait` arm is the event of that `wait`,
            // which gets its task when the `wait` reads the result (`Seen::Waited`).
            None if entry.effect == crate::host::SELECT => {
                match crate::host::Took::of_args(&entry.args) {
                    Some(crate::host::Took::Wait(_)) => Event::new(EventKind::Wait),
                    _ => Event::new(EventKind::Select),
                }
            }
            None => Event::new(EventKind::Effect),
        };
        e.line = Some(line);
        self.push(task, e);
    }

    /// The module whose names a value at `func` is written in.
    fn module_of(&self, func: SymbolId) -> crate::check::ModuleId {
        let header = self.ws.headers.get(func as usize).and_then(Option::as_ref);
        header.map_or(0, |h| h.module)
    }

    /// `v` of type `t` as the guide prints values, in the module of `func`.
    fn shown(&self, v: &Value, t: Option<&Ty>, func: SymbolId) -> Shown {
        match t {
            Some(t) if !holds_param(t) => {
                let (text, cut) =
                    (self.ws).value_text(v, t, self.module_of(func), self.value_bytes);
                Shown { text, cut }
            }
            _ => untyped(v, self.value_bytes),
        }
    }

    /// The element type of the channel of the operation at `at`, from the checker's type
    /// of the call's first argument.
    fn element(&mut self, at: (SymbolId, Span)) -> Option<Ty> {
        if let Some(t) = self.elements.get(&at) {
            return t.clone();
        }
        let t = channel_element(self.ws, at);
        self.elements.insert(at, t.clone());
        t
    }

    /// The value of the channel operation that is the last event of `task`.
    fn channel_value(&mut self, task: &TaskId, v: &Value) {
        let at = self.log(task).events.last().and_then(|e| e.at);
        let element = at.and_then(|at| self.element(at));
        let shown = self.shown(v, element.as_ref(), at.map_or(0, |a| a.0));
        if let Some(e) = self.log(task).events.last_mut() {
            e.value = Some(shown);
        }
    }

    /// The trace's lines and the events of the run, with the end of the entry when it
    /// returned `result`: what `order` reads.
    fn finish_run(mut self, entry: SymbolId, result: &Result<Value, Trap>) -> Run {
        if let Ok(v) = result {
            let ret = function_sig(self.ws, entry).map(|s| s.ret.clone());
            let mut e = Event::new(EventKind::Return);
            e.value = Some(self.shown(v, ret.as_ref(), entry));
            self.log(&TaskId::root()).events.push(e);
        }
        Run {
            entries: self.replay.into_entries(),
            logs: self.logs,
            long_args: self.long_args,
        }
    }
}

/// Whether `t` names a type parameter, which the observer cannot print.
fn holds_param(t: &Ty) -> bool {
    match t {
        Ty::Param(_) | Ty::Error => true,
        Ty::Named(_, args) => args.iter().any(holds_param),
        Ty::Option(x) | Ty::List(x) | Ty::Task(x) | Ty::Channel(x) => holds_param(x),
        Ty::Result(a, b) | Ty::Map(a, b) => holds_param(a) || holds_param(b),
        _ => false,
    }
}

fn function_sig(ws: &Workspace, func: SymbolId) -> Option<&crate::check::FnSig> {
    match ws.ifaces.get(func as usize)? {
        Some(Iface::Function(sig)) => Some(sig),
        _ => None,
    }
}

/// The element type of the channel that the call at `at` takes as its first argument.
fn channel_element(ws: &Workspace, (func, span): (SymbolId, Span)) -> Option<Ty> {
    let def = ws.defs.get(func as usize)?.as_ref()?;
    let parsed = def.parsed.as_ref()?;
    let f = match &parsed.kind {
        crate::ast::DefKind::Function(f) | crate::ast::DefKind::Law(f) => f,
        _ => return None,
    };
    let ann = def.ann.as_ref()?;
    for e in &f.exprs {
        if e.span != span {
            continue;
        }
        if let crate::ast::ExprKind::Call { args, .. } = &e.kind
            && let Some(first) = args.first()
            && let Some(Ty::Channel(t)) = ann.tys.get(first.0 as usize)
        {
            return Some((**t).clone());
        }
    }
    None
}

/// `v` without its type: numbers, texts, `Bool`s, and lists, records, and cases of them,
/// a case as its tag. For a value of a type parameter.
fn untyped(v: &Value, bytes: usize) -> Shown {
    fn write(out: &mut String, v: &Value, limit: usize) {
        use std::fmt::Write as _;
        if out.len() > limit {
            return;
        }
        let each = |out: &mut String, items: &mut dyn Iterator<Item = Value>| {
            for (i, x) in items.enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write(out, &x, limit);
            }
        };
        match v {
            Value::Unit => out.push_str("()"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Int(i) => {
                let _ = write!(out, "{i}");
            }
            Value::F64(f) => out.push_str(crate::text::of_f64(*f).as_text()),
            Value::Text(t) => {
                let _ = write!(out, "{:?}", t.as_str());
            }
            Value::List(items) => {
                out.push('[');
                each(out, &mut items.iter());
                out.push(']');
            }
            Value::Record(fields) => {
                out.push('{');
                each(out, &mut fields.iter().cloned());
                out.push('}');
            }
            Value::Variant(tag, values) => {
                let _ = write!(out, "#{tag}");
                if let Some(values) = values {
                    out.push('(');
                    each(out, &mut values.iter().cloned());
                    out.push(')');
                }
            }
            _ => out.push('?'),
        }
    }
    let mut text = String::new();
    write(&mut text, v, bytes);
    cut_text(text, bytes)
}

/// A trace value as JSON, replaced by a text of its first bytes when its JSON is longer
/// than `bytes`, and whether it was cut.
fn cut_json(j: Json, bytes: usize) -> (Json, bool) {
    let shown = cut_text(j.to_string(), bytes);
    match shown.cut {
        true => (Json::Str(shown.text), true),
        false => (j, false),
    }
}

/// What `cut_json` gives, in a line of text.
fn cut_json_text((j, cut): (Json, bool)) -> String {
    match (j, cut) {
        (Json::Str(text), true) => format!("{text}..."),
        (j, _) => j.to_string(),
    }
}

/// `text` cut to at most `bytes` bytes at a character boundary.
fn cut_text(mut text: String, bytes: usize) -> Shown {
    if text.len() <= bytes {
        return Shown { text, cut: false };
    }
    let mut cut = bytes;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text.truncate(cut);
    Shown { text, cut: true }
}

impl<W: Write + Send> Host for Observer<'_, W> {
    fn effect(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Result<Value, String> {
        let before = self.replay.matched();
        let r = self.replay.effect(task, name, args);
        self.matched_effect(task, before, args);
        r
    }

    fn begin(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Begun {
        let before = self.replay.matched();
        let b = self.replay.begin(task, name, args);
        self.matched_effect(task, before, args);
        b
    }

    fn end(&mut self, task: &TaskId, name: &str, args: &[Value], result: &Result<Value, String>) {
        self.replay.end(task, name, args, result)
    }

    fn exit_status(&self) -> u8 {
        self.replay.exit_status()
    }

    fn flush(&mut self) -> Result<(), String> {
        self.replay.flush()
    }

    fn finish(&mut self) -> Result<(), String> {
        self.replay.finish()
    }

    fn ended(&self) -> bool {
        self.replay.ended()
    }

    fn orders_channels(&self) -> bool {
        self.replay.orders_channels()
    }

    fn channel_turn(
        &mut self,
        task: &TaskId,
        channel: &ChannelId,
        kind: OpKind,
    ) -> Result<Turn, String> {
        let before = self.replay.matched();
        let r = self.replay.channel_turn(task, channel, kind);
        self.matched_line(task, before);
        r
    }

    fn timed_receive(
        &mut self,
        task: &TaskId,
        channel: &ChannelId,
    ) -> Result<TimedReceive, String> {
        let before = self.replay.matched();
        let r = self.replay.timed_receive(task, channel);
        self.matched_line(task, before);
        r
    }

    fn select_turn(
        &mut self,
        task: &TaskId,
        arms: &[crate::host::ArmOf<'_>],
        last: crate::tasks::Last,
    ) -> Result<crate::host::SelectTurn, String> {
        let before = self.replay.matched();
        let r = self.replay.select_turn(task, arms, last);
        self.matched_line(task, before);
        r
    }

    fn channel_done(&mut self, task: &TaskId, channel: &ChannelId, kind: OpKind, n: u64) {
        self.replay.channel_done(task, channel, kind, n)
    }

    fn channel_diverged(
        &mut self,
        task: &TaskId,
        channel: &ChannelId,
        kind: OpKind,
        recorded: u64,
        n: u64,
    ) -> String {
        self.replay
            .channel_diverged(task, channel, kind, recorded, n)
    }

    fn every_task_waits(&mut self) -> Option<String> {
        self.replay.every_task_waits()
    }

    fn ends_waits(&self) -> bool {
        self.replay.ends_waits()
    }

    fn counts(&self) -> crate::host::Counting {
        self.replay.counts()
    }

    fn followed(&mut self, task: &TaskId) -> Option<u64> {
        self.replay.followed(task)
    }

    fn early(
        &mut self,
        task: &TaskId,
        counted: u64,
        what: crate::host::Early<'_>,
    ) -> Option<String> {
        self.replay.early(task, counted, what)
    }

    fn at_count(&mut self, task: &TaskId) -> crate::host::AtCount {
        self.replay.at_count(task)
    }

    fn arrived(&mut self, task: &TaskId) {
        self.replay.arrived(task)
    }

    fn ended_at_count(&mut self, task: &TaskId, failed: Option<&str>) -> Option<String> {
        self.replay.ended_at_count(task, failed)
    }

    fn spawns(
        &mut self,
        task: &TaskId,
        spawned: u32,
        counted: u64,
        steps: u64,
    ) -> crate::host::Spawns {
        self.replay.spawns(task, spawned, counted, steps)
    }

    fn diverged_at_a_call(&self) -> Option<String> {
        self.replay.diverged_at_a_call()
    }

    fn step_limit(&mut self, given: Option<u64>) -> Option<u64> {
        self.replay.step_limit(given)
    }

    fn out_of_steps(&mut self) -> Option<String> {
        self.replay.out_of_steps()
    }

    fn missed(&mut self) -> Option<(TaskId, crate::host::Missed)> {
        self.replay.missed()
    }

    fn recorded_stop(
        &mut self,
        counted: u64,
        frames_of: &mut dyn FnMut(&TaskId) -> Option<crate::json::Json>,
    ) -> Option<Result<crate::host::RecordedError, String>> {
        self.replay.recorded_stop(counted, frames_of)
    }

    fn lines_unused(&mut self) -> Option<String> {
        self.replay.lines_unused()
    }

    fn sockets(&self) -> Sockets {
        self.replay.sockets()
    }

    fn observes(&self) -> bool {
        true
    }

    fn observe(&mut self, task: &TaskId, seen: Seen<'_>) {
        match seen {
            Seen::At(func, span) => {
                self.at.insert(task.clone(), (func, span));
            }
            Seen::Spawned {
                task: t,
                child,
                func,
                args,
                at,
            } => {
                let params = function_sig(self.ws, func).map(|s| s.params.clone());
                let shown = (args.iter().enumerate())
                    .map(|(i, v)| {
                        let t = params.as_ref().and_then(|p| p.get(i)).map(|(_, t)| t);
                        plain(v).then(|| self.shown(v, t, func).text)
                    })
                    .collect();
                self.ids.insert(t.as_ptr() as usize, child.clone());
                let parent = self.log(task);
                let spawn = parent.events.len();
                let mut e = Event::new(EventKind::Spawn);
                e.at = Some(at);
                e.other = Some(child.clone());
                parent.events.push(e);
                self.logs.insert(
                    child,
                    Log {
                        func,
                        args: shown,
                        spawned: Some((task.clone(), spawn)),
                        events: Vec::new(),
                    },
                );
            }
            Seen::Sends(v) => self.channel_value(task, v),
            Seen::Received(v) => match v {
                Some(v) => self.channel_value(task, v),
                None => {
                    if let Some(e) = self.log(task).events.last_mut() {
                        e.value = None;
                    }
                }
            },
            Seen::Waited { task: t, at } => {
                let other = self.ids.get(&(t.as_ptr() as usize)).cloned();
                // The `wait` of an arm of a `select` has its event already, from the
                // select's line.
                if let Some(e) = self.log(task).events.last_mut()
                    && e.kind == EventKind::Wait
                    && e.arm.is_some()
                    && e.other.is_none()
                {
                    e.other = other;
                    return;
                }
                let mut e = Event::new(EventKind::Wait);
                e.at = Some(at);
                e.other = other;
                self.log(task).events.push(e);
            }
            Seen::Selected { arm, at } => {
                if let Some(e) = self.log(task).events.last_mut() {
                    e.arm = Some(arm + 1);
                    e.at = Some(at);
                }
            }
            Seen::Returned { task: t, outcome } => {
                let Some(id) = self.ids.get(&(t.as_ptr() as usize)).cloned() else {
                    return;
                };
                let func = self.log(&id).func;
                let mut e = Event::new(EventKind::Return);
                match outcome {
                    Outcome::Done(v) => {
                        let ret = function_sig(self.ws, func).map(|s| s.ret.clone());
                        e.value = Some(self.shown(v, ret.as_ref(), func));
                    }
                    Outcome::Failed(trap) => e.failed = Some(trap.message.clone()),
                    Outcome::Cancelled => e.failed = Some("cancelled".to_string()),
                }
                self.log(&id).events.push(e);
            }
        }
    }
}

/// Whether a spawn's argument is shown: a number, a text, or a `Bool`.
fn plain(v: &Value) -> bool {
    matches!(
        v,
        Value::Unit | Value::Bool(_) | Value::Int(_) | Value::F64(_) | Value::Text(_)
    )
}

/// What the observer kept of a replay.
struct Run {
    entries: Vec<TraceEntry>,
    logs: HashMap<TaskId, Log>,
    long_args: LongArgs,
}

/// One event of the run, in the run's order.
#[derive(Clone, Debug)]
pub struct Item {
    /// Its number in the run's order, from 1.
    pub seq: u64,
    pub task: TaskId,
    pub kind: EventKind,
    /// For an effect or a channel operation: its line among the trace's lines.
    line: Option<usize>,
    at: Option<(SymbolId, Span)>,
    /// For the error of a recorded run that the replay ended with: its first frame, as
    /// the trace has it, in place of `at`.
    recorded_at: Option<Json>,
    channel: Option<(ChannelId, u64)>,
    /// For a send, the task that received the message; for a receive, the one that
    /// sent it.
    peer: Option<TaskId>,
    value: Option<Shown>,
    other: Option<TaskId>,
    failed: Option<String>,
    /// For the error that ended the run: what each waiting task waited for.
    waiting: Vec<(TaskId, &'static str)>,
    /// For the event of a `select`: the number of the arm it took (`Event::arm`).
    arm: Option<usize>,
}

/// The events of a replay, in the run's order, and what a listing prints of them.
pub struct Listing<'w> {
    ws: &'w Workspace,
    entries: Vec<TraceEntry>,
    /// Each task's function and the arguments of its spawn shown.
    tasks: BTreeMap<TaskId, (SymbolId, Vec<Option<String>>)>,
    pub items: Vec<Item>,
    value_bytes: usize,
    long_args: LongArgs,
}

/// Replays `trace` of `entry` with an observer, which prints nothing of the program's
/// output, and lists the run's events. A run that stops gives its events and then an
/// `error` event with the run's error, at the innermost frame of its call stack.
pub fn replay(
    ws: &Workspace,
    entry: SymbolId,
    trace: Trace,
    limits: Limits,
    value_bytes: usize,
) -> Listing<'_> {
    let replay = ReplayHost::new(std::io::sink(), trace);
    let mut host = Observer::new(ws, entry, replay, value_bytes);
    let result = vm::run(ws, entry, Vec::new(), &mut host, limits);
    let run = host.finish_run(entry, &result);
    let mut listing = order(ws, run, value_bytes);
    if let Err(trap) = &result {
        let seq = listing.items.len() as u64 + 1;
        listing.items.push(Item {
            seq,
            task: TaskId::root(),
            kind: EventKind::Error,
            line: None,
            at: trap.frames.first().copied(),
            recorded_at: match trap.recorded() {
                Some(Json::Array(frames)) => frames.first().cloned(),
                _ => None,
            },
            channel: None,
            peer: None,
            value: None,
            other: None,
            failed: Some(trap.message.clone()),
            waiting: (trap.waiting.iter())
                .map(|w| (w.task.clone(), w.waits.name()))
                .collect(),
            arm: None,
        });
    }
    listing
}

/// Puts the events of every task in the run's order (see the module's comment).
fn order(ws: &Workspace, run: Run, value_bytes: usize) -> Listing<'_> {
    let Run {
        entries,
        logs,
        long_args,
    } = run;
    let mut ids: Vec<TaskId> = logs.keys().cloned().collect();
    ids.sort();
    let index: HashMap<TaskId, usize> = ids
        .iter()
        .enumerate()
        .map(|(i, t)| (t.clone(), i))
        .collect();
    let logs: Vec<&Log> = ids.iter().map(|t| &logs[t]).collect();
    // The events of each line of the trace, by line.
    let mut by_line: Vec<(usize, usize, usize)> = Vec::new();
    for (t, log) in logs.iter().enumerate() {
        for (i, e) in log.events.iter().enumerate() {
            if let Some(line) = e.line {
                by_line.push((line, t, i));
            }
        }
    }
    by_line.sort();
    let spawner: Vec<Option<(usize, usize)>> = (logs.iter())
        .map(|l| {
            l.spawned
                .as_ref()
                .and_then(|(p, i)| Some((*index.get(p)?, *i)))
        })
        .collect();
    let mut o = Orderer {
        logs: &logs,
        index: &index,
        spawner: &spawner,
        done: vec![0; logs.len()],
        blocked: HashMap::new(),
        queue: VecDeque::from([0]),
        out: Vec::new(),
    };
    o.drain();
    for &(_, t, i) in &by_line {
        // What comes before the line in its task is out already, unless the events
        // contradict the trace; every event is kept anyway.
        o.force(t, i);
        o.put(t);
        o.queue.push_back(t);
        o.drain();
    }
    for (t, log) in logs.iter().enumerate() {
        o.force(t, log.events.len());
    }
    let out = o.out;
    // The two ends of each message.
    let mut ends: HashMap<(ChannelId, u64), (Option<usize>, Option<usize>)> = HashMap::new();
    for &(t, i) in &out {
        let e = &logs[t].events[i];
        if let Some(c) = &e.channel {
            let slot = ends.entry(c.clone()).or_default();
            match e.kind {
                EventKind::Send => slot.0 = Some(t),
                EventKind::Receive => slot.1 = Some(t),
                _ => {}
            }
        }
    }
    let items = (out.iter().enumerate())
        .map(|(k, &(t, i))| {
            let e = &logs[t].events[i];
            let peer = e.channel.as_ref().and_then(|c| {
                let (send, receive) = ends.get(c)?;
                match e.kind {
                    EventKind::Send => receive.map(|r| ids[r].clone()),
                    EventKind::Receive => send.map(|s| ids[s].clone()),
                    _ => None,
                }
            });
            Item {
                seq: k as u64 + 1,
                task: ids[t].clone(),
                kind: e.kind,
                line: e.line,
                at: e.at,
                recorded_at: None,
                channel: e.channel.clone(),
                peer,
                value: e.value.clone(),
                other: e.other.clone(),
                failed: e.failed.clone(),
                waiting: Vec::new(),
                arm: e.arm,
            }
        })
        .collect();
    let tasks = (ids.iter().zip(&logs))
        .map(|(t, l)| (t.clone(), (l.func, l.args.clone())))
        .collect();
    Listing {
        ws,
        entries,
        tasks,
        items,
        value_bytes,
        long_args,
    }
}

/// Merges the events of the tasks into one order: each event of a trace line in the
/// trace's order, and each other event as soon as what comes before it is out.
struct Orderer<'a> {
    logs: &'a [&'a Log],
    index: &'a HashMap<TaskId, usize>,
    /// The task that spawned each task, and the position of the spawn among its events.
    spawner: &'a [Option<(usize, usize)>],
    /// How many events of each task are in `out`.
    done: Vec<usize>,
    /// The tasks whose next event is a `wait` for a task not out to its end, by that task.
    blocked: HashMap<usize, Vec<usize>>,
    /// The tasks whose next event may be ready.
    queue: VecDeque<usize>,
    /// The events in the run's order: the task and the position among its events.
    out: Vec<(usize, usize)>,
}

impl Orderer<'_> {
    /// Whether the next event of task `t` can go out now: it is no trace line's, the
    /// task's spawn is out, and the task a `wait` waited for is out to its end.
    fn ready(&mut self, t: usize) -> bool {
        let p = self.done[t];
        let Some(e) = self.logs[t].events.get(p) else {
            return false;
        };
        if e.line.is_some() {
            return false;
        }
        if p == 0
            && let Some((parent, spawn)) = self.spawner[t]
            && self.done[parent] <= spawn
        {
            return false;
        }
        if e.kind == EventKind::Wait
            && let Some(&c) = e.other.as_ref().and_then(|c| self.index.get(c))
            && self.done[c] < self.logs[c].events.len()
        {
            self.blocked.entry(c).or_default().push(t);
            return false;
        }
        true
    }

    /// Puts the next event of task `t` out, and queues the tasks that may go on after it.
    fn put(&mut self, t: usize) {
        let p = self.done[t];
        self.out.push((t, p));
        self.done[t] += 1;
        let e = &self.logs[t].events[p];
        if e.kind == EventKind::Spawn
            && let Some(&c) = e.other.as_ref().and_then(|c| self.index.get(c))
        {
            self.queue.push_back(c);
        }
        if self.done[t] == self.logs[t].events.len()
            && let Some(waiters) = self.blocked.remove(&t)
        {
            self.queue.extend(waiters);
        }
    }

    /// Puts out every event that is ready, task by task in the order of the queue.
    fn drain(&mut self) {
        while let Some(t) = self.queue.pop_front() {
            while self.ready(t) {
                self.put(t);
            }
        }
    }

    /// Puts the events of task `t` before position `end` out, in the task's order, ready
    /// or not.
    fn force(&mut self, t: usize, end: usize) {
        while self.done[t] < end {
            self.put(t);
        }
    }
}

/// What `rift trace` and `rift_trace_events` ask for: the filters, each of which an
/// event must pass, and how much to print.
#[derive(Clone, Debug, Default)]
pub struct Query {
    pub tasks: Vec<TaskId>,
    pub func: Option<String>,
    pub channel: Option<ChannelId>,
    pub effect: Option<String>,
    pub from: Option<u64>,
    pub to: Option<u64>,
    pub grep: Option<String>,
    pub around: Option<u64>,
    pub context: usize,
    pub message: Option<(ChannelId, u64)>,
    pub summary: bool,
    pub limit: Option<usize>,
}

/// The number of events before and after the event of `--around` by default.
pub const CONTEXT: usize = 5;

/// The most bytes of a value an event shows by default.
pub const VALUE_BYTES: usize = 200;

/// `CHANNEL:N`, the `--message` of `rift trace`.
pub fn parse_message(text: &str) -> Option<(ChannelId, u64)> {
    let (c, n) = text.rsplit_once(':')?;
    let n: u64 = n.parse().ok().filter(|&n| n > 0)?;
    Some((ChannelId::parse(c)?, n))
}

/// How a listing prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Json,
    Text,
}

impl<'w> Listing<'w> {
    /// The events that pass every filter of `q`, before `limit`: `grep` reads each line as
    /// `format` prints it.
    pub fn select(&self, q: &Query, format: Format) -> Vec<&Item> {
        let around = q.around.and_then(|seq| self.around(seq, q.context));
        // The tasks that run the function of `--fn`.
        let running: Option<HashSet<&TaskId>> = (q.func.as_deref()).map(|f| {
            let tasks = self.tasks.keys();
            tasks.filter(|t| self.names_function(t, f)).collect()
        });
        let mut out = Vec::new();
        for it in &self.items {
            if !q.tasks.is_empty() && !q.tasks.contains(&it.task) {
                continue;
            }
            if running.as_ref().is_some_and(|r| !r.contains(&it.task)) {
                continue;
            }
            if q.channel
                .as_ref()
                .is_some_and(|c| it.channel.as_ref().map(|x| &x.0) != Some(c))
            {
                continue;
            }
            if let Some(name) = &q.effect
                && !(it.kind == EventKind::Effect
                    && it.line.is_some_and(|l| self.entries[l].effect == *name))
            {
                continue;
            }
            if q.from.is_some_and(|f| it.seq < f) || q.to.is_some_and(|t| it.seq > t) {
                continue;
            }
            if let Some(m) = &q.message
                && it.channel.as_ref() != Some(m)
            {
                continue;
            }
            if q.around.is_some() && !around.as_ref().is_some_and(|a| a.contains(&it.seq)) {
                continue;
            }
            if let Some(g) = &q.grep {
                let line = match format {
                    Format::Json => self.json(it).to_string(),
                    Format::Text => self.text(it),
                };
                if !line.contains(g.as_str()) {
                    continue;
                }
            }
            out.push(it);
        }
        out
    }

    /// The events within `context` of the event `seq` among the events of the tasks that
    /// took part in it: its task, the other end of a message, and the task a spawn made
    /// or a `wait` waited for.
    fn around(&self, seq: u64, context: usize) -> Option<HashSet<u64>> {
        let center = self.items.get(seq.checked_sub(1)? as usize)?;
        let mut tasks = vec![center.task.clone()];
        tasks.extend(center.peer.clone());
        tasks.extend(center.other.clone());
        let theirs: Vec<u64> = (self.items.iter())
            .filter(|it| tasks.contains(&it.task) || it.seq == seq)
            .map(|it| it.seq)
            .collect();
        let at = theirs.iter().position(|&s| s == seq)?;
        let from = at.saturating_sub(context);
        let to = (at + context + 1).min(theirs.len());
        Some(theirs[from..to].iter().copied().collect())
    }

    /// Whether task `t` runs the function `name`, written as `module.function` or as the
    /// function's name alone.
    fn names_function(&self, t: &TaskId, name: &str) -> bool {
        let Some((func, _)) = self.tasks.get(t) else {
            return false;
        };
        let qualified = self.ws.qualified_name(*func);
        qualified == name || qualified.rsplit_once('.').is_some_and(|(_, f)| f == name)
    }

    /// The function a task runs and the arguments of its spawn, as `kv.worker(3, _)`.
    fn function(&self, t: &TaskId) -> (String, Vec<Option<String>>) {
        match self.tasks.get(t) {
            Some((func, args)) if *func != SymbolId::MAX => {
                (self.ws.qualified_name(*func), args.clone())
            }
            _ => ("?".into(), Vec::new()),
        }
    }

    fn call_text(&self, t: &TaskId) -> String {
        let (name, args) = self.function(t);
        if args.is_empty() {
            return name;
        }
        let args: Vec<&str> = args.iter().map(|a| a.as_deref().unwrap_or("_")).collect();
        format!("{name}({})", args.join(", "))
    }

    /// The arguments of the effect on line `line` as `cut_json` gives them.
    fn args(&self, line: usize) -> impl Iterator<Item = (Json, bool)> {
        let args = self.entries[line].args.iter().enumerate();
        args.map(move |(i, a)| match self.long_args.get(&(line, i)) {
            Some(shown) => shown.clone(),
            None => cut_json(a.to_json(), self.value_bytes),
        })
    }

    /// An event as one JSON object.
    pub fn json(&self, it: &Item) -> Json {
        let s = |t: &str| Json::Str(t.to_string());
        let n = |v: u64| Json::Num(v.to_string());
        let (name, args) = self.function(&it.task);
        let mut f: Vec<(String, Json)> = vec![
            ("seq".into(), n(it.seq)),
            ("task".into(), s(&it.task.to_string())),
            ("fn".into(), s(&name)),
        ];
        if !args.is_empty() {
            let args = args
                .iter()
                .map(|a| a.as_deref().map_or(Json::Null, s))
                .collect();
            f.push(("fn_args".into(), Json::Array(args)));
        }
        f.push(("kind".into(), s(it.kind.name())));
        if let Some(place) = &it.recorded_at {
            f.push(("at".into(), place.clone()));
        } else if let Some((func, span)) = it.at {
            f.push(("at".into(), crate::report::place(self.ws, func, span)));
        }
        let mut cut = false;
        match it.kind {
            EventKind::Effect => {
                if let Some(line) = it.line {
                    let e = &self.entries[line];
                    f.push(("effect".into(), s(&e.effect)));
                    let args = (self.args(line))
                        .map(|(j, c)| {
                            cut |= c;
                            j
                        })
                        .collect();
                    f.push(("args".into(), Json::Array(args)));
                    match &e.result {
                        Ok(v) => {
                            let (j, c) = cut_json(encode_value(v), self.value_bytes);
                            cut |= c;
                            f.push(("result".into(), j));
                        }
                        Err(m) => f.push(("error".into(), s(m))),
                    }
                }
            }
            EventKind::Send | EventKind::Receive | EventKind::Close => {
                if let Some((c, k)) = &it.channel {
                    f.push(("channel".into(), s(&c.to_string())));
                    f.push(("n".into(), n(*k)));
                }
                if let Some(v) = &it.value {
                    f.push(("value".into(), s(&v.text)));
                    cut |= v.cut;
                }
                match it.kind {
                    EventKind::Send if it.peer.is_some() => {
                        f.push((
                            "to".into(),
                            s(&it
                                .peer
                                .as_ref()
                                .map(ToString::to_string)
                                .unwrap_or_default()),
                        ));
                    }
                    EventKind::Receive if it.peer.is_some() => {
                        f.push((
                            "from".into(),
                            s(&it
                                .peer
                                .as_ref()
                                .map(ToString::to_string)
                                .unwrap_or_default()),
                        ));
                    }
                    _ => {}
                }
            }
            EventKind::TimedOut => {
                if let Some((c, _)) = &it.channel {
                    f.push(("channel".into(), s(&c.to_string())));
                }
            }
            EventKind::Spawn => {
                if let Some(child) = &it.other {
                    f.push(("child".into(), s(&child.to_string())));
                    f.push(("child_fn".into(), s(&self.call_text(child))));
                }
            }
            EventKind::Wait => {
                if let Some(t) = &it.other {
                    f.push(("waited".into(), s(&t.to_string())));
                }
            }
            EventKind::Return => match (&it.value, &it.failed) {
                (_, Some(m)) => f.push(("failed".into(), s(m))),
                (Some(v), None) => {
                    f.push(("result".into(), s(&v.text)));
                    cut |= v.cut;
                }
                (None, None) => {}
            },
            EventKind::Error => {
                f.push(("message".into(), s(it.failed.as_deref().unwrap_or(""))));
                if !it.waiting.is_empty() {
                    let waiting = (it.waiting.iter())
                        .map(|(t, w)| {
                            Json::Object(vec![
                                ("task".into(), s(&t.to_string())),
                                ("waits".into(), s(w)),
                            ])
                        })
                        .collect();
                    f.push(("waiting".into(), Json::Array(waiting)));
                }
            }
            EventKind::Select => {
                if let Some(took) = self.took(it) {
                    f.push(("took".into(), s(took)));
                }
            }
        }
        if let Some(arm) = it.arm {
            f.push(("select_arm".into(), n(arm as u64)));
        }
        if cut {
            f.push(("cut".into(), Json::Bool(true)));
        }
        if let Some(line) = it.line {
            // The header is line 1 of the file.
            f.push(("trace_line".into(), n(line as u64 + 2)));
        }
        Json::Object(f)
    }

    /// An event as one line of text: its number, task, function, kind, what it did, and
    /// where.
    pub fn text(&self, it: &Item) -> String {
        let task = if it.task.is_root() {
            "-".to_string()
        } else {
            it.task.to_string()
        };
        let detail = match it.kind {
            EventKind::Effect => match it.line {
                Some(line) => {
                    let e = &self.entries[line];
                    let args: Vec<String> = self.args(line).map(cut_json_text).collect();
                    let result = match &e.result {
                        Ok(v) => cut_json_text(cut_json(encode_value(v), self.value_bytes)),
                        Err(m) => format!("error {m:?}"),
                    };
                    format!("{}({}) -> {result}", e.effect, args.join(", "))
                }
                None => String::new(),
            },
            EventKind::Send | EventKind::Receive | EventKind::Close => {
                let mut d = match &it.channel {
                    Some((c, k)) => format!("{c} n={k}"),
                    None => String::new(),
                };
                match (it.kind, &it.peer) {
                    (EventKind::Send, Some(p)) => d.push_str(&format!(" to {}", shown_task(p))),
                    (EventKind::Receive, Some(p)) => {
                        d.push_str(&format!(" from {}", shown_task(p)))
                    }
                    _ => {}
                }
                match (&it.value, it.kind) {
                    (Some(v), _) => {
                        d.push_str(": ");
                        d.push_str(&v.text);
                        if v.cut {
                            d.push_str("...");
                        }
                    }
                    (None, EventKind::Receive) => d.push_str(": closed"),
                    _ => {}
                }
                d
            }
            EventKind::Spawn => match &it.other {
                Some(child) => format!("{} {}", child, self.call_text(child)),
                None => String::new(),
            },
            EventKind::Wait => match &it.other {
                Some(t) => format!("for {}", shown_task(t)),
                None => String::new(),
            },
            EventKind::TimedOut => match &it.channel {
                Some((c, _)) => c.to_string(),
                None => String::new(),
            },
            EventKind::Return => match (&it.value, &it.failed) {
                (_, Some(m)) => format!("failed: {m}"),
                (Some(v), None) if v.cut => format!("{}...", v.text),
                (Some(v), None) => v.text.clone(),
                (None, None) => String::new(),
            },
            EventKind::Error => {
                let mut d = it.failed.clone().unwrap_or_default();
                for (t, w) in &it.waiting {
                    d.push_str(&format!("; {} waits in {w}", shown_task(t)));
                }
                d
            }
            EventKind::Select => self.took(it).unwrap_or("").to_string(),
        };
        let detail = match (it.arm, it.kind) {
            (Some(arm), k) if k != EventKind::Select => {
                let gap = if detail.is_empty() { "" } else { " " };
                format!("{detail}{gap}(select arm {arm})")
            }
            _ => detail,
        };
        let mut line = format!(
            "{:>7}  {:<5} {:<24} {:<7} {}",
            it.seq,
            task,
            cut_chars(&self.call_text(&it.task), 24),
            it.kind.name(),
            detail
        );
        if let Some((func, span)) = it.at {
            line.push_str("  at ");
            line.push_str(&self.ws.qualified_name(func));
            if let Some(at) = self.ws.locate_span(func, span) {
                line.push_str(&format!(" ({}:{})", at.file, at.line));
            }
        }
        line
    }

    /// For the event of a `select` that took `after` or `otherwise`: which, from its
    /// trace line.
    fn took(&self, it: &Item) -> Option<&'static str> {
        let e = &self.entries[it.line?];
        match crate::host::Took::of_args(&e.args)? {
            crate::host::Took::After => Some("after"),
            crate::host::Took::Otherwise => Some("otherwise"),
            crate::host::Took::Wait(_) => None,
        }
    }

    /// Per task, its function, how many events of each kind it has, and its first and last
    /// event; per channel, its element type, its sends and receives, and whether it was
    /// closed. One JSON object or line of text each.
    pub fn summary(&self, format: Format) -> Vec<String> {
        struct PerTask {
            counts: BTreeMap<EventKind, u64>,
            first: u64,
            last: u64,
        }
        struct PerChannel {
            element: Option<String>,
            sends: u64,
            receives: u64,
            closed: bool,
        }
        let mut tasks: BTreeMap<TaskId, PerTask> = BTreeMap::new();
        let mut channels: BTreeMap<String, (ChannelId, PerChannel)> = BTreeMap::new();
        for it in &self.items {
            let t = tasks.entry(it.task.clone()).or_insert(PerTask {
                counts: BTreeMap::new(),
                first: it.seq,
                last: it.seq,
            });
            *t.counts.entry(it.kind).or_default() += 1;
            t.last = it.seq;
            if let Some((c, _)) = &it.channel {
                let key = format!("{:?}{c}", c.maker.parts());
                let (_, ch) = channels.entry(key).or_insert((
                    c.clone(),
                    PerChannel {
                        element: None,
                        sends: 0,
                        receives: 0,
                        closed: false,
                    },
                ));
                match it.kind {
                    EventKind::Send => ch.sends += 1,
                    EventKind::Receive => ch.receives += 1,
                    EventKind::Close => ch.closed = true,
                    _ => {}
                }
                if ch.element.is_none()
                    && let Some(at) = it.at
                    && let Some(t) = channel_element(self.ws, at)
                {
                    let module = self.ws.headers[at.0 as usize]
                        .as_ref()
                        .map_or(0, |h| h.module);
                    ch.element = Some(self.ws.type_source(&t, module));
                }
            }
        }
        let s = |t: &str| Json::Str(t.to_string());
        let n = |v: u64| Json::Num(v.to_string());
        let mut out = Vec::new();
        for (id, t) in &tasks {
            match format {
                Format::Json => {
                    let counts = (t.counts.iter())
                        .map(|(k, c)| (k.name().to_string(), n(*c)))
                        .collect();
                    let (name, args) = self.function(id);
                    let mut f = vec![
                        ("task".to_string(), s(&id.to_string())),
                        ("fn".into(), s(&name)),
                    ];
                    if !args.is_empty() {
                        let args = args
                            .iter()
                            .map(|a| a.as_deref().map_or(Json::Null, s))
                            .collect();
                        f.push(("fn_args".into(), Json::Array(args)));
                    }
                    f.push(("events".into(), Json::Object(counts)));
                    f.push(("first".into(), n(t.first)));
                    f.push(("last".into(), n(t.last)));
                    out.push(Json::Object(f).to_string());
                }
                Format::Text => {
                    let counts: Vec<String> = t
                        .counts
                        .iter()
                        .map(|(k, c)| format!("{} {c}", k.name()))
                        .collect();
                    out.push(format!(
                        "task {:<5} {:<24} {:>7} to {:<7} {}",
                        shown_task(id),
                        cut_chars(&self.call_text(id), 24),
                        t.first,
                        t.last,
                        counts.join(", ")
                    ));
                }
            }
        }
        for (id, ch) in channels.values() {
            let element = ch.element.clone().unwrap_or_else(|| "?".into());
            match format {
                Format::Json => out.push(
                    Json::Object(vec![
                        ("channel".into(), s(&id.to_string())),
                        ("element".into(), s(&element)),
                        ("sends".into(), n(ch.sends)),
                        ("receives".into(), n(ch.receives)),
                        ("closed".into(), Json::Bool(ch.closed)),
                    ])
                    .to_string(),
                ),
                Format::Text => out.push(format!(
                    "channel {:<6} {:<24} sends {}, receives {}{}",
                    id.to_string(),
                    cut_chars(&element, 24),
                    ch.sends,
                    ch.receives,
                    if ch.closed { ", closed" } else { "" }
                )),
            }
        }
        out
    }
}

/// A task's id as a line of text shows it: `-` for the entry.
fn shown_task(t: &TaskId) -> String {
    match t.is_root() {
        true => "-".into(),
        false => t.to_string(),
    }
}

/// `text` cut to `n` characters.
fn cut_chars(text: &str, n: usize) -> String {
    match text.char_indices().nth(n) {
        Some((i, _)) => text[..i].to_string(),
        None => text.to_string(),
    }
}

/// The lines `rift trace` prints for `q`: the summary, or the selected events up to the
/// limit.
pub fn lines(listing: &Listing, q: &Query, format: Format) -> Vec<String> {
    if q.summary {
        return listing.summary(format);
    }
    let items = listing.select(q, format);
    let limit = q.limit.unwrap_or(usize::MAX);
    (items.iter().take(limit))
        .map(|it| match format {
            Format::Json => listing.json(it).to_string(),
            Format::Text => listing.text(it),
        })
        .collect()
}

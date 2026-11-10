//! Which functions run in the typed form. Every checked function with a body has a
//! typed form (`lower`), so a function qualifies unless it or a function it can call is
//! held back (`Workspace::hold_back`, which tests use to get bytecode that calls typed
//! code). The name `NumberFunctions` dates from when the typed form held only numbers.
//!
//! A function's own typed form is kept with its bytecode and dropped under the same
//! rule. A caller's typed form is not dropped when only a callee's body changes, so the
//! answer for a whole call graph is not kept on the definition. The workspace keeps it
//! in `Answers`, with the graph's machine code and its code for the typed interpreter,
//! and every run and every thread shares it. The rule that keeps an answer right: an
//! answer is dropped when the typed form of any function it was decided from is dropped.
//! `Workspace::drop_code` is the one place that drops the typed form of a definition
//! after the workspace is built, and it calls `Answers::forget`. Dropping a typed form
//! needs `&mut Workspace`, so no run is in progress then.
//!
//! A call of a function value (`Op::CallValue`) can reach any function value, so its
//! target is not known where the call is written. Two rules keep every target typed:
//!
//! 1. `Func::callees` lists every function a typed function or its function values name
//!    in `Op::FuncRef`, so every function value a typed function can make has its target
//!    in the graph.
//! 2. A graph that calls a function value is used only in a run whose entry is typed
//!    (`NumberFunctions::entry`). No bytecode runs then, so every function value was made
//!    by a typed function, and by rule 1 its target is typed. In a run whose entry is
//!    bytecode, such a function runs as bytecode. A typed function that only makes or
//!    passes function values has no such limit: bytecode can call the values it makes,
//!    because the typed form and bytecode hold the same `Value::Func`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use super::lower::{kind_of, owned_type};
use super::run::Program;
use super::{Func, Kind, Op, Val};
use crate::check::{Iface, SymbolId, Ty};
use crate::native::TypedCode;
use crate::store::Workspace;

/// What the workspace keeps about the call graph of one function: whether it runs in the
/// typed form, and, built the first time a run needs them, the graph, its machine code,
/// and its code for the typed interpreter.
pub struct Answer {
    symbol: SymbolId,
    /// `None` when the function or one it can call is held back. Else whether the graph
    /// calls a function value (rule 2 above).
    calls_values: Option<bool>,
    /// Whether every function of the graph holds only numbers, `Bool`, and `Unit`.
    numbers: bool,
    graph: OnceLock<Box<[SymbolId]>>,
    /// Boxed, as `Answers::cells` are: most answers never get code or a program.
    code: OnceLock<Option<Box<TypedCode>>>,
    program: OnceLock<Box<Program>>,
}

impl Answer {
    fn new(symbol: SymbolId, calls_values: Option<bool>, numbers: bool) -> Answer {
        Answer {
            symbol,
            calls_values,
            numbers,
            graph: OnceLock::new(),
            code: OnceLock::new(),
            program: OnceLock::new(),
        }
    }

    /// Whether the function and every function it can call have a typed form.
    pub fn qualifies(&self) -> bool {
        self.calls_values.is_some()
    }

    /// Whether the graph calls a function value, so that it runs in the typed form only
    /// in a run whose entry does.
    pub fn calls_values(&self) -> bool {
        self.calls_values == Some(true)
    }

    /// Whether every function of the graph holds only numbers, `Bool`, and `Unit`.
    pub fn holds_only_numbers(&self) -> bool {
        self.numbers
    }

    /// The function and every function it can call, that function first, in the order
    /// of a breadth-first walk of `Func::callees`. The function qualifies.
    pub fn graph(&self, ws: &Workspace) -> &[SymbolId] {
        self.graph.get_or_init(|| {
            let mut out = vec![self.symbol];
            let mut seen = HashSet::from([self.symbol]);
            let mut i = 0;
            while i < out.len() {
                let f = typed(ws, out[i]);
                i += 1;
                for c in &f.callees {
                    if seen.insert(c.symbol) {
                        out.push(c.symbol);
                    }
                }
            }
            out.into_boxed_slice()
        })
    }

    /// The machine code of the graph, built by `build` the first time it is asked for.
    /// `None` when the graph has none.
    pub fn code(&self, build: impl FnOnce() -> Option<TypedCode>) -> Option<&TypedCode> {
        self.code.get_or_init(|| build().map(Box::new)).as_deref()
    }

    /// The graph's code for the typed interpreter, translated the first time it is asked
    /// for.
    pub fn program(&self, ws: &Workspace) -> &Program {
        self.program
            .get_or_init(|| Box::new(Program::new(ws, self.graph(ws), self.calls_values())))
    }
}

/// The typed form of `id`, which qualifies.
fn typed(ws: &Workspace, id: SymbolId) -> &Func {
    match ws.typed(id) {
        Ok(f) => f,
        Err(reason) => panic!("symbol {id} has no typed form: {reason}"),
    }
}

/// The answers of a workspace, by symbol, decided the first time a run asks.
#[derive(Default)]
pub struct Answers {
    /// Boxed, so that a cell with no answer takes one word.
    cells: Vec<OnceLock<Box<Answer>>>,
    /// What `forget` needs. Only `decide` locks it, once per decision.
    deps: Mutex<Deps>,
    /// How many times a run decided a graph (`decide`).
    decisions: AtomicU64,
}

#[derive(Default)]
struct Deps {
    /// For each function, the decisions that read its typed form, by the symbol each
    /// decision was for.
    users: HashMap<SymbolId, HashSet<SymbolId>>,
    /// For each decision, the answers it set. Each set answer is in one group: a
    /// decision sets only empty cells, and `forget` empties every cell of a group it
    /// drops.
    groups: HashMap<SymbolId, Vec<SymbolId>>,
}

impl Answers {
    /// Room for the answers of `n` symbols, none decided.
    pub fn new(n: usize) -> Answers {
        Answers {
            cells: (0..n).map(|_| OnceLock::new()).collect(),
            ..Answers::default()
        }
    }

    /// Room for the answer of one more symbol.
    pub fn push(&mut self) {
        self.cells.push(OnceLock::new());
    }

    /// Drops every answer decided from the typed form of `id`. The workspace calls it
    /// whenever it drops that typed form.
    pub fn forget(&mut self, id: SymbolId) {
        let deps = self.deps.get_mut().unwrap_or_else(PoisonError::into_inner);
        let Some(users) = deps.users.remove(&id) else {
            return;
        };
        for user in users {
            for s in deps.groups.remove(&user).unwrap_or_default() {
                self.cells[s as usize] = OnceLock::new();
            }
        }
    }

    /// How many times a run decided a graph.
    pub fn decisions(&self) -> u64 {
        self.decisions.load(Ordering::Relaxed)
    }

    /// The answer for function `id`, decided now if no run has decided it since the
    /// last change to a function it depends on. `None` for an id that is not a
    /// definition.
    pub fn get<'w>(&'w self, ws: &'w Workspace, id: SymbolId) -> Option<&'w Answer> {
        let cell = self.cells.get(id as usize)?;
        if let Some(a) = cell.get() {
            return Some(a);
        }
        self.decide(ws, id);
        cell.get().map(|a| &**a)
    }

    /// Decides the answer for `id` and for every function of its graph whose answer is
    /// not decided yet. Two threads can decide the same graph at once; the first to set
    /// an answer wins, and both answers are the same.
    fn decide(&self, ws: &Workspace, id: SymbolId) {
        self.decisions.fetch_add(1, Ordering::Relaxed);
        let mut read = Vec::new();
        let answers: Vec<Answer> = match reach(ws, id, &mut read) {
            Err(_) => vec![Answer::new(id, None, false)],
            Ok(graph) => {
                let calls = calls_values_in(&graph);
                let numbers = numbers_in(&graph);
                (graph.iter().zip(calls).zip(numbers))
                    .map(|((f, calls), numbers)| Answer::new(f.symbol, Some(calls), numbers))
                    .collect()
            }
        };
        let mut deps = self.deps.lock().unwrap_or_else(PoisonError::into_inner);
        let mut set = Vec::new();
        for a in answers {
            let s = a.symbol;
            // Every function of the graph has a cell: ids come from the workspace.
            if self.cells[s as usize].set(Box::new(a)).is_ok() {
                set.push(s);
            }
        }
        for r in read {
            deps.users.entry(r).or_default().insert(id);
        }
        deps.groups.entry(id).or_default().extend(set);
    }
}

/// The functions of one run that qualify, from the workspace's `Answers`.
pub struct NumberFunctions<'w> {
    ws: &'w Workspace,
    /// Whether the run's entry runs in the typed form, so no bytecode runs and a graph
    /// that calls a function value can be used (rule 2 above).
    typed_entry: bool,
}

impl<'w> NumberFunctions<'w> {
    pub fn new(ws: &'w Workspace) -> NumberFunctions<'w> {
        NumberFunctions {
            ws,
            typed_entry: false,
        }
    }

    /// The typed form of the run's entry `id` when it qualifies, before the run starts.
    /// The whole run is then in the typed form, so its graph may call function values.
    pub fn entry(&mut self, id: SymbolId) -> Option<&'w Func> {
        if !self.ws.typed_answer(id)?.qualifies() {
            return None;
        }
        self.typed_entry = true;
        Some(typed(self.ws, id))
    }

    /// The typed form of `id` when it qualifies and the run can use it: in a run whose
    /// entry is bytecode, not when its graph calls a function value.
    pub fn get(&self, id: SymbolId) -> Option<&'w Func> {
        let a = self.ws.typed_answer(id)?;
        let usable = a.qualifies() && (self.typed_entry || !a.calls_values());
        usable.then(|| typed(self.ws, id))
    }

    /// The answer for a function that `get` or `entry` accepted, or for one it can call.
    pub fn answer(&self, id: SymbolId) -> &'w Answer {
        match self.ws.typed_answer(id) {
            Some(a) if a.qualifies() => a,
            _ => panic!("symbol {id} does not qualify in this run"),
        }
    }

    /// The typed form of a function that `get` or `entry` accepted, or of one it can
    /// call.
    pub fn func(&self, id: SymbolId) -> &'w Func {
        self.answer(id);
        typed(self.ws, id)
    }

    /// The typed forms of a function that `get` accepted and of every function it can
    /// call, that function first.
    pub fn graph(&self, id: SymbolId) -> Vec<&'w Func> {
        let ids = self.answer(id).graph(self.ws);
        ids.iter().map(|&s| typed(self.ws, s)).collect()
    }
}

/// Whether function `id` runs in the typed interpreter, and if not, why.
pub fn qualifies(ws: &Workspace, id: SymbolId) -> Result<(), String> {
    reach(ws, id, &mut Vec::new()).map(|_| ())
}

/// Whether the graph of function `id`, which qualifies, calls a function value, so that
/// it runs in the typed form only in a run whose entry does; if it does not qualify,
/// why.
pub fn calls_values(ws: &Workspace, id: SymbolId) -> Result<bool, String> {
    let funcs = reach(ws, id, &mut Vec::new())?;
    Ok(calls_values_in(&funcs)[0])
}

/// For each function of a call graph, whether every function it can call, and itself,
/// holds only numbers, `Bool`, and `Unit`: machine code can run such a graph. `graph`
/// holds every function each of them can call.
fn numbers_in(graph: &[&Func]) -> Vec<bool> {
    let at: HashMap<SymbolId, usize> = graph
        .iter()
        .enumerate()
        .map(|(i, f)| (f.symbol, i))
        .collect();
    let mut numbers: Vec<bool> = graph.iter().map(|f| !f.holds_owned()).collect();
    // A function holds owned values when a callee does; repeat until no answer changes.
    let mut changed = true;
    while changed {
        changed = false;
        for (i, f) in graph.iter().enumerate() {
            if numbers[i] && f.callees.iter().any(|c| !numbers[at[&c.symbol]]) {
                numbers[i] = false;
                changed = true;
            }
        }
    }
    numbers
}

/// For each function of a call graph, whether it or a function it can call has an
/// `Op::CallValue`, in itself or in one of its function values. `graph` holds every
/// function each of them can call; its first is the function the graph is of.
fn calls_values_in(graph: &[&Func]) -> Vec<bool> {
    let at: HashMap<SymbolId, usize> = graph
        .iter()
        .enumerate()
        .map(|(i, f)| (f.symbol, i))
        .collect();
    let own = |f: &Func| {
        std::iter::once(f)
            .chain(&f.lambdas)
            .flat_map(|g| g.blocks.iter().flat_map(|b| &b.insts))
            .any(|i| matches!(i.op, Op::CallValue { .. }))
    };
    let mut calls: Vec<bool> = graph.iter().map(|f| own(f)).collect();
    // A function calls a function value when a callee does; repeat until no answer
    // changes.
    let mut changed = true;
    while changed {
        changed = false;
        for (i, f) in graph.iter().enumerate() {
            if !calls[i] && f.callees.iter().any(|c| calls[at[&c.symbol]]) {
                calls[i] = true;
                changed = true;
            }
        }
    }
    calls
}

/// The typed forms of `id` and of every function it can call, or why one of them does
/// not run in the typed form. `read` gets every function whose typed form it read.
fn reach<'w>(
    ws: &'w Workspace,
    id: SymbolId,
    read: &mut Vec<SymbolId>,
) -> Result<Vec<&'w Func>, String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut todo = vec![id];
    seen.insert(id);
    while let Some(n) = todo.pop() {
        read.push(n);
        if ws.held_back(n) {
            return Err(if n == id {
                "it is held back (`Workspace::hold_back`)".into()
            } else {
                format!("it can call `{}`, which is held back", ws.qualified_name(n))
            });
        }
        let f = match ws.typed(n) {
            Ok(f) => f,
            Err(reason) if n == id => return Err(reason.to_string()),
            Err(reason) => {
                return Err(format!(
                    "it can call `{}`, which has no typed form: {reason}",
                    ws.qualified_name(n)
                ));
            }
        };
        for c in &f.callees {
            if seen.insert(c.symbol) {
                todo.push(c.symbol);
            }
        }
        out.push(f);
    }
    for f in &out {
        check_calls(ws, f);
        for l in &f.lambdas {
            check_calls(ws, l);
        }
    }
    Ok(out)
}

/// Panics when a call in `f` does not match its callee's typed form or signature: the
/// caller's form is dropped whenever a callee's signature changes, so a mismatch is a
/// compiler bug.
fn check_calls(ws: &Workspace, f: &Func) {
    for inst in f.blocks.iter().flat_map(|b| &b.insts) {
        if let Op::CallExtern { func, args, .. } = &inst.op {
            check_extern(ws, f, *func, args, inst.dst);
            continue;
        }
        let Op::Call { func, args } = &inst.op else {
            continue;
        };
        let Ok(callee) = ws.typed(*func) else {
            continue;
        };
        let given: Vec<_> = args.iter().map(|&a| f.kind(a)).collect();
        let taken: Vec<_> = callee.params.iter().map(|&p| callee.kind(p)).collect();
        let result = inst.dst.map(|d| f.kind(d));
        assert!(
            given == taken && result == Some(callee.ret),
            "the typed form of `{}` calls `{}` with {given:?} for {result:?}, but it takes {taken:?} and returns {:?}",
            f.name,
            callee.name,
            callee.ret
        );
    }
}

/// Panics when a call of a prelude function in `f` does not pass and define the kinds
/// its signature gives: an owned value for the owned types (`owned_type`), type
/// parameters among them, and a number, `Bool`, or `Unit` as itself.
fn check_extern(ws: &Workspace, f: &Func, func: SymbolId, args: &[Val], dst: Option<Val>) {
    let Some(Iface::Function(sig)) = &ws.ifaces[func as usize] else {
        panic!(
            "the typed form of `{}` calls `{func}`, which is not a function",
            f.name
        );
    };
    let kind = |t: &Ty| match t {
        t if owned_type(ws, t) => Some(Kind::Value),
        t => kind_of(ws, t),
    };
    let given: Vec<_> = args.iter().map(|&a| Some(f.kind(a))).collect();
    let taken: Vec<_> = sig.params.iter().map(|(_, t)| kind(t)).collect();
    let result = dst.map(|d| f.kind(d));
    assert!(
        given == taken && result == kind(&sig.ret),
        "the typed form of `{}` calls `{}` with {given:?} for {result:?}, but it takes {taken:?} and returns {:?}",
        f.name,
        ws.qualified_name(func),
        kind(&sig.ret)
    );
}

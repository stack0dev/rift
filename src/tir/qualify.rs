//! Which functions run in the typed form. A function qualifies when it has a typed form
//! by itself (`lower` succeeds) and so does every function it can call. The name
//! `NumberFunctions` dates from when the typed form held only numbers.
//!
//! A function's own typed form is kept with its bytecode and dropped under the same
//! rule. A caller's bytecode is not dropped when only a callee's body changes, so the
//! answer for a whole call graph is not kept on the definition: each run decides it
//! again, once per function.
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

use super::lower::{kind_of, owned_type};
use super::{Func, Kind, Op, Val};
use crate::check::{Iface, SymbolId, Ty};
use crate::store::Workspace;

#[derive(Clone, Copy)]
enum State<'w> {
    Unknown,
    No,
    /// It qualifies, and its graph calls no function value.
    Yes(&'w Func),
    /// It qualifies, and its graph calls a function value.
    Values(&'w Func),
}

/// The functions of one run that qualify, decided the first time each is called.
pub struct NumberFunctions<'w> {
    ws: &'w Workspace,
    state: Vec<State<'w>>,
    /// Whether the run's entry runs in the typed form, so no bytecode runs and a graph
    /// that calls a function value can be used (rule 2 above).
    typed_entry: bool,
}

impl<'w> NumberFunctions<'w> {
    pub fn new(ws: &'w Workspace) -> NumberFunctions<'w> {
        NumberFunctions {
            ws,
            state: vec![State::Unknown; ws.headers.len()],
            typed_entry: false,
        }
    }

    /// The typed form of the run's entry `id` when it qualifies, before the run starts.
    /// The whole run is then in the typed form, so its graph may call function values.
    pub fn entry(&mut self, id: SymbolId) -> Option<&'w Func> {
        let f = self.decide(id)?;
        self.typed_entry = true;
        Some(f)
    }

    /// The typed form of `id` when it qualifies and the run can use it: in a run whose
    /// entry is bytecode, not when its graph calls a function value.
    pub fn get(&mut self, id: SymbolId) -> Option<&'w Func> {
        match *self.state.get(id as usize)? {
            State::Yes(f) => Some(f),
            State::Values(f) => self.typed_entry.then_some(f),
            State::No => None,
            State::Unknown => {
                self.decide(id)?;
                self.get(id)
            }
        }
    }

    /// The typed form of `id` when it qualifies, whether or not its graph calls a
    /// function value.
    fn decide(&mut self, id: SymbolId) -> Option<&'w Func> {
        match *self.state.get(id as usize)? {
            State::Yes(f) | State::Values(f) => return Some(f),
            State::No => return None,
            State::Unknown => {}
        }
        let Ok(funcs) = reach(self.ws, id, &self.state) else {
            self.state[id as usize] = State::No;
            return None;
        };
        // Everything a qualifying function can call qualifies too.
        for f in funcs {
            self.state[f.symbol as usize] = State::Yes(f);
        }
        let graph = self.graph(id);
        for (f, calls) in graph.iter().zip(calls_values_in(&graph)) {
            if calls {
                self.state[f.symbol as usize] = State::Values(f);
            }
        }
        Some(self.func(id))
    }

    /// The typed form of a function that `get` or `entry` accepted, or of one it can
    /// call.
    pub fn func(&self, id: SymbolId) -> &'w Func {
        match self.state[id as usize] {
            State::Yes(f) | State::Values(f) => f,
            _ => panic!("symbol {id} does not qualify in this run"),
        }
    }

    /// The typed forms of a function that `get` accepted and of every function it can
    /// call, that function first.
    pub fn graph(&self, id: SymbolId) -> Vec<&'w Func> {
        let mut out = vec![self.func(id)];
        let mut seen = std::collections::HashSet::from([id]);
        let mut i = 0;
        while i < out.len() {
            let f = out[i];
            i += 1;
            for c in &f.callees {
                if seen.insert(c.symbol) {
                    out.push(self.func(c.symbol));
                }
            }
        }
        out
    }
}

/// Whether function `id` runs in the typed interpreter, and if not, why.
pub fn qualifies(ws: &Workspace, id: SymbolId) -> Result<(), String> {
    reach(ws, id, &[]).map(|_| ())
}

/// Whether the graph of function `id`, which qualifies, calls a function value, so that
/// it runs in the typed form only in a run whose entry does; if it does not qualify,
/// why.
pub fn calls_values(ws: &Workspace, id: SymbolId) -> Result<bool, String> {
    let funcs = reach(ws, id, &[])?;
    Ok(calls_values_in(&funcs)[0])
}

/// For each function of a call graph, whether it or a function it can call has an
/// `Op::CallValue`, in itself or in one of its function values. `graph` holds every
/// function each of them can call; its first is the function the graph is of.
fn calls_values_in(graph: &[&Func]) -> Vec<bool> {
    let at: std::collections::HashMap<SymbolId, usize> = graph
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

/// The typed forms of `id` and of every function it can call that `known` does not
/// already accept, or why one of them has no typed form.
fn reach<'w>(
    ws: &'w Workspace,
    id: SymbolId,
    known: &[State<'w>],
) -> Result<Vec<&'w Func>, String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut todo = vec![id];
    seen.insert(id);
    while let Some(n) = todo.pop() {
        match known.get(n as usize) {
            // Everything it can call is accepted already.
            Some(State::Yes(_) | State::Values(_)) => continue,
            Some(State::No) => {
                return Err(format!(
                    "it can call `{}`, which has no typed form",
                    ws.qualified_name(n)
                ));
            }
            _ => {}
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

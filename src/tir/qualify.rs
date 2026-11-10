//! Which functions run in the typed form. A function qualifies when it has a typed form
//! by itself (`lower` succeeds) and so does every function it can call. The name
//! `NumberFunctions` dates from when the typed form held only numbers.
//!
//! A function's own typed form is kept with its bytecode and dropped under the same
//! rule. A caller's bytecode is not dropped when only a callee's body changes, so the
//! answer for a whole call graph is not kept on the definition: each run decides it
//! again, once per function.

use super::lower::{kind_of, owned_type};
use super::{Func, Kind, Op, Val};
use crate::check::{Iface, SymbolId, Ty};
use crate::store::Workspace;

#[derive(Clone, Copy)]
enum State<'w> {
    Unknown,
    No,
    Yes(&'w Func),
}

/// The functions of one run that qualify, decided the first time each is called.
pub struct NumberFunctions<'w> {
    ws: &'w Workspace,
    state: Vec<State<'w>>,
}

impl<'w> NumberFunctions<'w> {
    pub fn new(ws: &'w Workspace) -> NumberFunctions<'w> {
        NumberFunctions {
            ws,
            state: vec![State::Unknown; ws.headers.len()],
        }
    }

    /// The typed form of `id` when it qualifies.
    pub fn get(&mut self, id: SymbolId) -> Option<&'w Func> {
        match *self.state.get(id as usize)? {
            State::Yes(f) => Some(f),
            State::No => None,
            State::Unknown => match reach(self.ws, id, &self.state) {
                Ok(funcs) => {
                    // Everything a qualifying function can call qualifies too.
                    for f in funcs {
                        self.state[f.symbol as usize] = State::Yes(f);
                    }
                    match self.state[id as usize] {
                        State::Yes(f) => Some(f),
                        _ => unreachable!("`reach` returns the function itself"),
                    }
                }
                Err(_) => {
                    self.state[id as usize] = State::No;
                    None
                }
            },
        }
    }

    /// The typed form of a function that `get` accepted, or of one it can call.
    pub fn func(&self, id: SymbolId) -> &'w Func {
        match self.state[id as usize] {
            State::Yes(f) => f,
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
            Some(State::Yes(_)) => continue,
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
/// its signature gives: an owned value for a type parameter and for the owned types
/// (`owned_type`), and a number, `Bool`, or `Unit` as itself.
fn check_extern(ws: &Workspace, f: &Func, func: SymbolId, args: &[Val], dst: Option<Val>) {
    let Some(Iface::Function(sig)) = &ws.ifaces[func as usize] else {
        panic!(
            "the typed form of `{}` calls `{func}`, which is not a function",
            f.name
        );
    };
    let kind = |t: &Ty| match t {
        Ty::Param(_) => Some(Kind::Value),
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

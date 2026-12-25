//! Which functions run in the typed form. Every checked function with a body has a
//! typed form (`lower`), so a function qualifies when it has one: every function it can
//! call has one too.
//!
//! A function's own typed form is kept with its bytecode and dropped under the same
//! rule, and when an answer of `lend` it follows is dropped. A caller's typed form follows
//! only its callees' signatures and the parameters they borrow, so the answer for a whole
//! call graph is not kept on the definition. The workspace keeps it
//! in `Answers`, and every run and every thread shares it. The code of the typed
//! interpreter and machine code are kept per function, not per graph (`run::Programs`,
//! `native::CodeStore`), under a rule of their own. The rule that keeps an answer right: an
//! answer is dropped when the typed form of any function it was decided from is dropped.
//! `Workspace::drop_code` is the one place that drops the typed form of a definition
//! after the workspace is built, and it calls `Answers::forget`. Dropping a typed form
//! needs `&mut Workspace`, so no run is in progress then.
//!
//! The tests of a definition (its `example` lines, or a law's `requires` lines and body)
//! have an answer of their own (`Answers::get_tests`), for the graph that runs them: the
//! definition, what it and its lines can call, and the lines as entries.
//!
//! A call of a function value (`Op::CallValue`) can reach any function value, so its
//! target is not known where the call is written. `Func::callees` lists every function a
//! typed function or its function values name in `Op::FuncRef`, so every function value
//! a typed function can make has its target in the graph. A run in the typed form runs
//! no bytecode, so every function value it calls was made by a typed function.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use super::lower::{kind_of, owned_type};
use super::{Callee, Func, Kind, Op, Tests, Val};
use crate::check::{Iface, SymbolId, Ty};
use crate::store::Workspace;
use crate::vm::Builtin;

/// What the workspace keeps about the call graph of one function, or of the tests of one
/// definition: whether it runs in the typed form, and, built the first time a run needs
/// it, the graph.
///
/// The graph of a definition's tests (`Workspace::tests`) starts with the definition's
/// form that has the function values of the lines (`Tests::owner`), holds every function
/// the definition and its lines can call, and runs the lines' forms (`Tests::parts`) as
/// entries of their own. One graph runs every line, so a check builds its code once.
pub struct Answer {
    symbol: SymbolId,
    /// Whether this is the answer for the tests of `symbol`.
    tests: bool,
    /// Whether the function and every function it can call have a typed form.
    qualifies: bool,
    /// Whether every function of the graph of `symbol`'s own form holds only numbers,
    /// `Bool`, and `Unit`.
    numbers: bool,
    /// For tests: whether the lines' forms hold only numbers, `Bool`, and `Unit`, and
    /// every function they call does too.
    lines_numbers: bool,
    graph: OnceLock<Box<[SymbolId]>>,
}

impl Answer {
    fn new(symbol: SymbolId, qualifies: bool, numbers: bool) -> Answer {
        Answer {
            symbol,
            tests: false,
            qualifies,
            numbers,
            lines_numbers: false,
            graph: OnceLock::new(),
        }
    }

    /// Whether the function and every function it can call have a typed form.
    pub fn qualifies(&self) -> bool {
        self.qualifies
    }

    /// Whether every function of the graph holds only numbers, `Bool`, and `Unit`. For
    /// tests, this is of the definition's own form and what it can call.
    pub fn holds_only_numbers(&self) -> bool {
        self.numbers
    }

    /// For tests: whether the forms of the lines, and every function they can call, hold
    /// only numbers, `Bool`, and `Unit`. False for the answer of a function.
    pub fn lines_hold_only_numbers(&self) -> bool {
        self.lines_numbers
    }

    /// The function, or the definition whose tests these are, and every function it can
    /// call, that function first, in the order of a breadth-first walk of
    /// `Func::callees` (`Tests::callees` for the first of a graph of tests). The function
    /// qualifies.
    pub fn graph(&self, ws: &Workspace) -> &[SymbolId] {
        self.graph.get_or_init(|| {
            let mut out = vec![self.symbol];
            let mut seen = HashSet::from([self.symbol]);
            let mut i = 0;
            while i < out.len() {
                let callees = if i == 0 && self.tests {
                    &tests(ws, self.symbol).callees
                } else {
                    &typed(ws, out[i]).callees
                };
                i += 1;
                for c in callees {
                    if seen.insert(c.symbol) {
                        out.push(c.symbol);
                    }
                }
            }
            out.into_boxed_slice()
        })
    }

    /// The typed forms of the graph, in the order of `graph`. For tests, the first is
    /// `Tests::owner`.
    pub fn funcs<'w>(&self, ws: &'w Workspace) -> Vec<&'w Func> {
        let graph = self.graph(ws);
        let mut out: Vec<&Func> = graph.iter().map(|&s| typed(ws, s)).collect();
        if self.tests {
            out[0] = &tests(ws, self.symbol).owner;
        }
        out
    }

    /// The functions the first function of the graph and its function values call or
    /// name; for tests, those the lines call or name too (`Tests::callees`).
    pub fn first_callees<'w>(&self, ws: &'w Workspace) -> &'w [Callee] {
        if self.tests {
            &tests(ws, self.symbol).callees
        } else {
            &typed(ws, self.symbol).callees
        }
    }

    /// For tests, the forms of the lines (`Tests::parts`), which run in the graph. Empty
    /// for a function.
    pub fn lines<'w>(&self, ws: &'w Workspace) -> Vec<&'w Func> {
        if self.tests {
            tests(ws, self.symbol).parts().collect()
        } else {
            Vec::new()
        }
    }
}

/// The typed form of `id`, which qualifies.
fn typed(ws: &Workspace, id: SymbolId) -> &Func {
    match ws.typed(id) {
        Ok(f) => f,
        Err(reason) => panic!("symbol {id} has no typed form: {reason}"),
    }
}

/// The typed forms of the tests of `id`, which qualify.
fn tests(ws: &Workspace, id: SymbolId) -> &Tests {
    match ws.tests(id) {
        Ok(t) => t,
        Err(reason) => panic!("symbol {id} has no typed forms of its tests: {reason}"),
    }
}

/// Where a typed run or a typed call starts: the form that runs, the graph it runs in,
/// and which of the graph's entries it is.
#[derive(Clone, Copy)]
pub struct Start<'w> {
    /// The form that runs: its parameters and its result.
    pub func: &'w Func,
    pub answer: &'w Answer,
    /// `None` for the first function of the graph; `Some(k)` for form `k` of the lines
    /// (`Tests::parts`).
    pub line: Option<u32>,
}

impl<'w> Start<'w> {
    /// The start of a call of the first function of `answer`'s graph, `func`.
    pub fn of(answer: &'w Answer, func: &'w Func) -> Start<'w> {
        Start {
            func,
            answer,
            line: None,
        }
    }

    /// Whether what runs, and every function it can call, holds only numbers, `Bool`,
    /// and `Unit`.
    pub fn holds_only_numbers(&self) -> bool {
        match self.line {
            None => self.answer.holds_only_numbers(),
            Some(_) => self.answer.lines_hold_only_numbers(),
        }
    }
}

/// The answers of a workspace, by symbol, decided the first time a run asks: one for each
/// function's graph, and one for each definition's tests.
#[derive(Default)]
pub struct Answers {
    len: usize,
    /// Boxed, so that a cell with no answer takes one word. Allocated lazily on first run.
    cells: OnceLock<Vec<OnceLock<Box<Answer>>>>,
    /// The answers for the tests of each definition. Allocated lazily on first run.
    tests: OnceLock<Vec<OnceLock<Box<Answer>>>>,
    /// What `forget` needs. Only `decide` locks it, once per decision.
    deps: Mutex<Deps>,
    /// How many times a run decided a graph (`decide`).
    decisions: AtomicU64,
}

/// A cell of `Answers`: a symbol, and whether it is the cell of its tests.
type Cell = (SymbolId, bool);

#[derive(Default)]
struct Deps {
    /// For each function, the decisions that read its typed form, by the cell each
    /// decision was for.
    users: HashMap<SymbolId, HashSet<Cell>>,
    /// For each decision, the answers it set. Each set answer is in one group: a
    /// decision sets only empty cells, and `forget` empties every cell of a group it
    /// drops.
    groups: HashMap<Cell, Vec<Cell>>,
}

impl Answers {
    /// Room for the answers of `n` symbols, none decided.
    pub fn new(n: usize) -> Answers {
        Answers {
            len: n,
            ..Answers::default()
        }
    }

    fn cells(&self, tests: bool) -> &[OnceLock<Box<Answer>>] {
        let slot = if tests { &self.tests } else { &self.cells };
        slot.get_or_init(|| (0..self.len).map(|_| OnceLock::new()).collect())
    }

    /// Room for the answer of one more symbol.
    pub fn push(&mut self) {
        self.len += 1;
        if let Some(v) = self.cells.get_mut() {
            v.push(OnceLock::new());
        }
        if let Some(v) = self.tests.get_mut() {
            v.push(OnceLock::new());
        }
    }

    /// Drops every answer decided from the typed form of `id`, or from the typed forms
    /// of its tests. The workspace calls it whenever it drops those forms.
    pub fn forget(&mut self, id: SymbolId) {
        let deps = self.deps.get_mut().unwrap_or_else(PoisonError::into_inner);
        let Some(users) = deps.users.remove(&id) else {
            return;
        };
        for user in users {
            for (s, tests) in deps.groups.remove(&user).unwrap_or_default() {
                let cells = if tests {
                    self.tests.get_mut()
                } else {
                    self.cells.get_mut()
                };
                if let Some(cells) = cells {
                    cells[s as usize] = OnceLock::new();
                }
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
        self.get_cell(ws, (id, false))
    }

    /// The answer for the tests of definition `id`, decided the same way.
    pub fn get_tests<'w>(&'w self, ws: &'w Workspace, id: SymbolId) -> Option<&'w Answer> {
        self.get_cell(ws, (id, true))
    }

    fn get_cell<'w>(&'w self, ws: &'w Workspace, at: Cell) -> Option<&'w Answer> {
        let cells = self.cells(at.1);
        let cell = cells.get(at.0 as usize)?;
        if let Some(a) = cell.get() {
            return Some(a);
        }
        self.decide(ws, at);
        cell.get().map(|a| &**a)
    }

    /// Decides the answer for cell `at` and for every function of its graph whose answer
    /// is not decided yet; a decision for tests does not decide the answer of the
    /// definition itself, whose form there has the lines' function values. Two threads
    /// can decide the same graph at once; the first to set an answer wins, and both
    /// answers are the same.
    fn decide(&self, ws: &Workspace, at: Cell) {
        self.decisions.fetch_add(1, Ordering::Relaxed);
        let (id, for_tests) = at;
        // The decision reads `id` even when it has no typed form, so an edit that gives
        // it one drops the answer.
        let mut read = vec![id];
        let start = if for_tests {
            ws.tests(id).map(|t| Root::Tests(id, t))
        } else {
            ws.typed(id).map(Root::Func)
        };
        let reached = match start {
            Ok(root) => reach(ws, root, &mut read).map(|graph| (root, graph)),
            Err(reason) => Err(reason.to_string()),
        };
        // Each answer, and the cell it goes in.
        let answers: Vec<(Answer, bool)> = match reached {
            Err(_) => {
                let mut a = Answer::new(id, false, false);
                a.tests = for_tests;
                vec![(a, for_tests)]
            }
            Ok((root, mut graph)) => {
                // Each function of the graph gets its answer from the definition's own
                // form, which has no function values of the lines.
                if let Root::Tests(id, _) = root {
                    graph[0] = typed(ws, id);
                }
                let numbers = numbers_in(&graph);
                let mut answers: Vec<(Answer, bool)> = (graph.iter().zip(&numbers))
                    .map(|(f, &n)| (Answer::new(f.symbol, true, n), false))
                    .collect();
                if let Root::Tests(_, t) = root {
                    let at: HashMap<SymbolId, usize> = (graph.iter().enumerate())
                        .map(|(i, f)| (f.symbol, i))
                        .collect();
                    let callees_numbers = t.callees.iter().all(|c| numbers[at[&c.symbol]]);
                    let first = &mut answers[0].0;
                    first.tests = true;
                    first.lines_numbers = callees_numbers && t.parts().all(|p| !p.holds_owned());
                    answers[0].1 = true;
                }
                answers
            }
        };
        let mut deps = self.deps.lock().unwrap_or_else(PoisonError::into_inner);
        let mut set = Vec::new();
        for (a, tests) in answers {
            let s = a.symbol;
            let cells = self.cells(tests);
            // Every function of the graph has a cell: ids come from the workspace.
            if cells[s as usize].set(Box::new(a)).is_ok() {
                set.push((s, tests));
            }
        }
        for r in read {
            deps.users.entry(r).or_default().insert(at);
        }
        deps.groups.entry(at).or_default().extend(set);
    }
}

/// The functions of a workspace that qualify, with their typed forms and the answers
/// for their graphs, read from the workspace's `Answers`. A run in the typed form starts
/// at one of them (`entry`, `tests_entry`) and looks up the functions it calls here.
pub struct Qualified<'w> {
    ws: &'w Workspace,
}

impl<'w> Qualified<'w> {
    pub fn new(ws: &'w Workspace) -> Qualified<'w> {
        Qualified { ws }
    }

    /// The start of a run whose entry is function `id`, when it qualifies. The whole run
    /// is then in the typed form.
    pub fn entry(&self, id: SymbolId) -> Option<Start<'w>> {
        let answer = self.ws.typed_answer(id)?;
        if !answer.qualifies() {
            return None;
        }
        Some(Start::of(answer, typed(self.ws, id)))
    }

    /// The start of a run of the tests of definition `id` when they qualify, before the
    /// run starts: form `line` of its lines (`Tests::parts`), or for `None` the
    /// definition's own form, which is how a law's body runs. The whole run is then in
    /// the typed form.
    pub fn tests_entry(&self, id: SymbolId, line: Option<u32>) -> Option<Start<'w>> {
        let answer = self.ws.tests_answer(id)?;
        if !answer.qualifies() {
            return None;
        }
        let t = tests(self.ws, id);
        let func = match line {
            Some(k) => t.parts().nth(k as usize)?,
            None => &t.owner,
        };
        Some(Start { func, answer, line })
    }

    /// The answer for a function that qualifies, such as one that `entry` accepted or one
    /// it can call.
    pub fn answer(&self, id: SymbolId) -> &'w Answer {
        match self.ws.typed_answer(id) {
            Some(a) if a.qualifies() => a,
            _ => panic!("symbol {id} does not qualify in this run"),
        }
    }

    /// The typed form of a function that qualifies.
    pub fn func(&self, id: SymbolId) -> &'w Func {
        self.answer(id);
        typed(self.ws, id)
    }

    /// The typed forms of a function that qualifies and of every function it can call,
    /// that function first.
    pub fn graph(&self, id: SymbolId) -> Vec<&'w Func> {
        self.answer(id).funcs(self.ws)
    }
}

/// Whether function `id` runs in the typed interpreter, and if not, why.
pub fn qualifies(ws: &Workspace, id: SymbolId) -> Result<(), String> {
    let f = ws.typed(id)?;
    reach(ws, Root::Func(f), &mut Vec::new()).map(|_| ())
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

/// Where a walk of a call graph starts: a function's typed form, or the tests of a
/// definition, whose first form is `Tests::owner` and whose callees are
/// `Tests::callees`.
#[derive(Clone, Copy)]
enum Root<'w> {
    Func(&'w Func),
    Tests(SymbolId, &'w Tests),
}

/// The typed forms of the functions of the graph from `root`, the first form first, or
/// why one of them does not run in the typed form. `read` gets every function whose
/// typed form it read.
fn reach<'w>(
    ws: &'w Workspace,
    root: Root<'w>,
    read: &mut Vec<SymbolId>,
) -> Result<Vec<&'w Func>, String> {
    let (first, callees) = match root {
        Root::Func(f) => (f, &f.callees),
        Root::Tests(_, t) => (&t.owner, &t.callees),
    };
    let id = first.symbol;
    let mut out = Vec::new();
    let mut seen = HashSet::from([id]);
    let mut todo = Vec::new();
    read.push(id);
    let mut push = |todo: &mut Vec<SymbolId>, callees: &[Callee]| {
        for c in callees {
            if seen.insert(c.symbol) {
                todo.push(c.symbol);
            }
        }
    };
    push(&mut todo, callees);
    out.push(first);
    while let Some(n) = todo.pop() {
        read.push(n);
        let f = ws.typed(n).map_err(|reason| {
            format!(
                "it can call `{}`, which has no typed form: {reason}",
                ws.qualified_name(n)
            )
        })?;
        push(&mut todo, &f.callees);
        out.push(f);
    }
    for f in &out {
        check_calls(ws, f, &f.lambdas);
        for l in &f.lambdas {
            check_calls(ws, l, &f.lambdas);
        }
    }
    if let Root::Tests(_, t) = root {
        for p in t.parts() {
            check_calls(ws, p, &t.owner.lambdas);
        }
    }
    Ok(out)
}

/// Panics when a call in `f`, whose definition's function values are `lambdas`, does not
/// match its callee's typed form or signature, or passes borrowed other arguments than
/// the callee borrows (`Func::borrows`): the caller's form is dropped whenever a callee's
/// signature changes or an answer it follows is dropped (`lend`), so a mismatch is a
/// compiler bug.
fn check_calls(ws: &Workspace, f: &Func, lambdas: &[Func]) {
    for inst in f.blocks.iter().flat_map(|b| &b.insts) {
        if let Op::CallExtern {
            func,
            args,
            builtin,
            borrows,
            ..
        } = &inst.op
        {
            check_extern(ws, f, *func, args, inst.dst);
            let mut runs = super::lower::extern_call(ws, *func);
            if (*builtin, runs.0) == (Some(Builtin::ListPart), Some(Builtin::ListSlice)) {
                runs = (*builtin, Builtin::ListPart.row().reads());
            }
            assert_eq!(
                (*builtin, *borrows),
                runs,
                "the typed form of `{}` names another built-in than `{}`, or passes borrowed other arguments than it only reads",
                f.name,
                ws.qualified_name(*func)
            );
            continue;
        }
        if let Op::Spawn { func, args, ret } = &inst.op {
            let Ok(callee) = ws.typed(*func) else {
                continue;
            };
            let given: Vec<_> = args.iter().map(|&a| f.kind(a)).collect();
            let taken: Vec<_> = callee.params.iter().map(|&p| callee.kind(p)).collect();
            assert!(
                given == taken
                    && *ret == callee.ret
                    && inst.dst.map(|d| f.kind(d)) == Some(Kind::Value),
                "the typed form of `{}` spawns `{}` with {given:?} for {ret:?}, but it takes {taken:?} and returns {:?}",
                f.name,
                callee.name,
                callee.ret
            );
            continue;
        }
        if let Op::CallLambda { index, borrows, .. } = &inst.op {
            let callee = &lambdas[*index as usize];
            assert_eq!(
                *borrows, callee.borrows,
                "the typed form of `{}` passes borrowed other arguments than `{}` borrows",
                f.name, callee.name
            );
            continue;
        }
        let Op::Call {
            func,
            args,
            borrows,
            proved,
        } = &inst.op
        else {
            continue;
        };
        let Ok(callee) = ws.typed(*func) else {
            continue;
        };
        assert!(
            !proved || matches!(callee.blocks[0].end, super::End::Entry { .. }),
            "the typed form of `{}` has a proved call of `{}`, whose form has no side for one",
            f.name,
            callee.name
        );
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
        assert_eq!(
            *borrows, callee.borrows,
            "the typed form of `{}` passes borrowed other arguments than `{}` borrows",
            f.name, callee.name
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proved_call_of_a_function_whose_form_has_no_entry_end_is_refused() {
        // `prove::mark` never makes one (`lower::proved_entry`); this is the check
        // that would find it. Such a call would enter at `Code::proved_start` of a
        // form that has none in the interpreter, and at the word before the function
        // in machine code.
        let src = "module t\nfunction h(x: I64) -> I64 {\nreturn x\n}\nfunction f(x: I64) -> I64 {\nreturn h(x)\n}\n";
        let ws = Workspace::build(vec![("t.rift".to_string(), src.to_string())], 1).0;
        assert!(ws.errors().is_empty());
        let mut f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap().clone();
        check_calls(&ws, &f, &[]);
        let call = (f.blocks.iter_mut().flat_map(|b| &mut b.insts))
            .find_map(|i| match &mut i.op {
                Op::Call { proved, .. } => Some(proved),
                _ => None,
            })
            .expect("`f` calls `h`");
        *call = true;
        let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            check_calls(&ws, &f, &[]);
        }));
        let message = refused.expect_err("the call is refused");
        let message = message.downcast_ref::<String>().expect("a message");
        assert_eq!(
            message,
            "the typed form of `t.f` has a proved call of `t.h`, whose form has no side for one"
        );
    }
}

//! Which parameters a function borrows (plan 068), and the table of answers the
//! workspace keeps (`Lending`).
//!
//! The property. A function borrows owned parameter `p` when every use of `p` in its form
//! as lowering builds it, before `borrow` and `own` run (`param_uses` reads that form), is
//! one of these:
//!
//! - an operand that an instruction of `Op::reads_borrowed` borrows (`Use::Borrow`): a
//!   read of a part, of a list, a comparison, or `Concat`;
//! - an argument of `Op::Call` of a function with a body, or of `Op::CallLambda` of a
//!   function value of the same definition, at a position the callee borrows;
//! - an argument of `Op::CallExtern` at a position the built-in only reads
//!   (`vm::Row::reads`), which is a read of the first kind.
//!
//! Any other use takes `p` (`Taken`): a return or a jump argument, a value stored in a
//! list, record, case, or map, a capture of a function value that is made, an update in
//! place, an argument where the callee takes it (a parameter of a prelude function that
//! the function takes, a function value, a parameter the callee takes, or an argument of
//! `Op::Spawn`, which takes every argument), and every other use
//! (`Unbox`, `ErrMade`, `ErrPassed`). A parameter at position 64 or above, and every
//! parameter of a form without code, is taken. Number parameters are not owned values and
//! have no answer.
//!
//! A function's answer depends on its callees' answers only through the second kind of
//! use, so the answers of the functions such uses reach are decided together as the
//! greatest fixed point: every parameter without a taking use starts borrowed, and a
//! parameter passed where the callee takes it is taken, until nothing changes. So a
//! function that passes its parameter to itself borrows it, and a cycle of functions
//! that pass a parameter around borrows it unless one of them takes it.
//!
//! Where the answers live. The workspace keeps the uses of each definition's parameters
//! (`Workspace::param_uses`) and the answers (`Lending`), each until the definition's
//! typed form is dropped. A typed form reads the answers of its own parameters and of
//! each function it calls, and its calls and its frame follow them, so `Lending` keeps,
//! for each answer, the forms that read it (`readers`). When `Workspace::drop_code`
//! drops a definition, `forget` drops every answer decided from its uses and returns the
//! forms that read one, and the workspace drops those forms too, with their answers in
//! `Answers` and their code. The code of every caller of a dropped function is dropped
//! by the validity rule of `native::CodeStore` already; this rule adds the typed forms of
//! the callers whose calls follow an answer that may change. Dropping needs `&mut
//! Workspace`, so no run is in progress then.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock, PoisonError};

use super::{Borrows, End, Func, Kind, Op, Use};
use crate::check::SymbolId;
use crate::store::Workspace;

/// Why a function takes a parameter. The order is the order of the report of
/// `taken_reasons`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Taken {
    /// Returned, or passed to a block as a jump argument.
    Returned,
    /// Stored in a list, a record, a case, or a map.
    Stored,
    /// Captured by a function value that is made.
    Captured,
    /// Updated in place, or given to an instruction that may change it.
    Updated,
    /// Passed where the callee takes it: to a prelude function at a position it takes, to
    /// a function value, or at a position the callee takes.
    PassedOn,
    /// Any other use, and a parameter at position 64 or above or of a form without code.
    Other,
}

impl Taken {
    pub fn name(self) -> &'static str {
        match self {
            Taken::Returned => "returned or passed to a block",
            Taken::Stored => "stored",
            Taken::Captured => "captured",
            Taken::Updated => "updated in place",
            Taken::PassedOn => "passed where the callee takes it",
            Taken::Other => "other",
        }
    }
}

/// The function a parameter is passed to: a function with a body, or function value `k`
/// of the same definition (`Op::CallLambda`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum To {
    Named(SymbolId),
    Lambda(u32),
}

/// How a form uses one of its parameters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParamUse {
    /// A number, `Bool`, or `Unit`: not an owned value.
    Number,
    /// A use takes it.
    Taken(Taken),
    /// Every use reads it or passes it to a call: the callee and the position of each
    /// such argument. It is borrowed when every callee borrows its position.
    Passed(Box<[(To, u32)]>),
}

/// How each form of a definition uses its parameters: the function's form first, then
/// each function value's in the order of `Func::lambdas`, each by parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uses {
    pub forms: Vec<Vec<ParamUse>>,
}

/// How the forms of `func`, as lowering builds them before `borrow` and `own` run, use
/// their parameters.
pub fn param_uses(func: &Func) -> Uses {
    let forms = std::iter::once(func)
        .chain(&func.lambdas)
        .map(form_uses)
        .collect();
    Uses { forms }
}

fn form_uses(f: &Func) -> Vec<ParamUse> {
    let mut uses: Vec<ParamUse> = (f.params.iter().enumerate())
        .map(|(i, &p)| match f.kind(p) {
            Kind::Value if i >= 64 || !f.has_code() => ParamUse::Taken(Taken::Other),
            Kind::Value => ParamUse::Passed(Box::new([])),
            _ => ParamUse::Number,
        })
        .collect();
    // The position of each owned parameter, by `Val`.
    let mut param = vec![None; f.kinds.len()];
    for (i, &p) in f.params.iter().enumerate() {
        if matches!(uses[i], ParamUse::Passed(_)) {
            param[p.0 as usize] = Some(i);
        }
    }
    let mut passed: Vec<Vec<(To, u32)>> = vec![Vec::new(); f.params.len()];
    let take = |uses: &mut [ParamUse], i: usize, why: Taken| {
        if matches!(uses[i], ParamUse::Passed(_)) {
            uses[i] = ParamUse::Taken(why);
        }
    };
    for b in &f.blocks {
        for inst in &b.insts {
            let mut position = 0u32;
            inst.op.each_operand(|v, how| {
                let at = position;
                position += 1;
                let Some(i) = param[v.0 as usize] else {
                    return;
                };
                match &inst.op {
                    Op::Call { func, .. } => passed[i].push((To::Named(*func), at)),
                    Op::CallLambda { index, .. } => passed[i].push((To::Lambda(*index), at)),
                    op if how == Use::Borrow && op.reads_borrowed() => {}
                    op => take(&mut uses, i, reason(op, how, at)),
                }
            });
        }
        if let End::Return(v) = &b.end
            && let Some(i) = param[v.0 as usize]
        {
            take(&mut uses, i, Taken::Returned);
        }
        for t in b.end.each_target() {
            for a in &t.args {
                if let Some(i) = param[a.0 as usize] {
                    take(&mut uses, i, Taken::Returned);
                }
            }
        }
    }
    for (u, p) in uses.iter_mut().zip(passed) {
        if let ParamUse::Passed(to) = u {
            *to = p.into_boxed_slice();
        }
    }
    uses
}

/// Why operand `at` of `op`, used as `how`, takes a parameter: any use but a read and a
/// call's argument.
fn reason(op: &Op, how: Use, at: u32) -> Taken {
    if how == Use::Write {
        return Taken::Updated;
    }
    match op {
        // Lowering copies a list or a map that `list_update` or `map_update` then writes
        // in place.
        Op::Dup { .. } => Taken::Updated,
        Op::MakeList { .. } | Op::MakeRecord { .. } | Op::MakeVariant { .. } => Taken::Stored,
        // The first operand is the value changed; the others are stored in it.
        Op::UpdateRecord { .. }
        | Op::ListSet { .. }
        | Op::ListPush { .. }
        | Op::BytesPush { .. }
        | Op::ListPutAt { .. }
        | Op::ElementUpdate { .. }
        | Op::MapPutAt { .. } => {
            if at == 0 {
                Taken::Updated
            } else {
                Taken::Stored
            }
        }
        // A `send` keeps its value in the channel, also as an arm of a `select`.
        Op::MapTakeAt { .. } | Op::Channel { .. } | Op::Select { .. } => Taken::Stored,
        Op::MakeClosure { .. } => Taken::Captured,
        Op::CallExtern { .. }
        | Op::CallValue { .. }
        | Op::CallBuiltin { .. }
        | Op::Spawn { .. } => Taken::PassedOn,
        _ => Taken::Other,
    }
}

/// The answers of a workspace: for each definition, the parameters each of its forms
/// borrows, decided the first time a form or a run asks, and what `forget` needs.
#[derive(Default)]
pub struct Lending {
    len: usize,
    /// By symbol: one set per form, the function's first, then its function values'.
    /// Allocated lazily on first run so cold checks pay nothing.
    cells: OnceLock<Vec<OnceLock<Box<[Borrows]>>>>,
    deps: Mutex<Deps>,
}

#[derive(Default)]
struct Deps {
    /// For each definition, the decisions that read its uses, by the symbol each started
    /// at.
    users: HashMap<SymbolId, HashSet<SymbolId>>,
    /// For each decision, the answers it set. A decision sets only empty cells, so each
    /// set answer is in one group.
    groups: HashMap<SymbolId, Vec<SymbolId>>,
    /// For each answer, the definitions whose typed forms, or the typed forms of whose
    /// tests, read it.
    readers: HashMap<SymbolId, HashSet<SymbolId>>,
}

impl Lending {
    /// Room for the answers of `n` symbols, none decided.
    pub fn new(n: usize) -> Lending {
        Lending {
            len: n,
            ..Lending::default()
        }
    }

    fn cells(&self) -> &[OnceLock<Box<[Borrows]>>] {
        self.cells
            .get_or_init(|| (0..self.len).map(|_| OnceLock::new()).collect())
    }

    /// Room for the answer of one more symbol.
    pub fn push(&mut self) {
        self.len += 1;
        if let Some(cells) = self.cells.get_mut() {
            cells.push(OnceLock::new());
        }
    }

    /// The parameters each form of definition `id` borrows, decided now if no form has
    /// asked since the last change to a definition it depends on; `reader` is the
    /// definition whose typed form follows the answer. Empty for an id with no typed
    /// form.
    pub fn get<'w>(&'w self, ws: &'w Workspace, id: SymbolId, reader: SymbolId) -> &'w [Borrows] {
        let Some(cell) = self.cells().get(id as usize) else {
            return &[];
        };
        let answer = match cell.get() {
            Some(a) => a,
            None => {
                self.decide(ws, id);
                cell.get().expect("`decide` sets the answer of its start")
            }
        };
        let mut deps = self.deps.lock().unwrap_or_else(PoisonError::into_inner);
        deps.readers.entry(id).or_default().insert(reader);
        answer
    }

    /// Drops every answer decided from the uses of `id`, and returns the definitions
    /// whose typed forms read one of them. The workspace calls it whenever it drops the
    /// typed form of `id`.
    pub fn forget(&mut self, id: SymbolId) -> HashSet<SymbolId> {
        let deps = self.deps.get_mut().unwrap_or_else(PoisonError::into_inner);
        let mut readers = HashSet::new();
        let Some(users) = deps.users.remove(&id) else {
            return readers;
        };
        let mut cells = self.cells.get_mut();
        for user in users {
            for s in deps.groups.remove(&user).unwrap_or_default() {
                if let Some(cells) = cells.as_deref_mut() {
                    cells[s as usize] = OnceLock::new();
                }
                readers.extend(deps.readers.remove(&s).unwrap_or_default());
            }
        }
        readers
    }

    /// Decides the answers of `id` and of every definition its parameters are passed to,
    /// through calls, from there on, whose answers are not decided yet. Two threads can
    /// decide the same answers at once; the first to set one wins, and both are the same.
    fn decide(&self, ws: &Workspace, id: SymbolId) {
        // The definitions reached, each with its uses, or none without a typed form.
        let mut reached: Vec<(SymbolId, Option<&Uses>)> = Vec::new();
        let mut at: HashMap<SymbolId, usize> = HashMap::new();
        let mut todo = vec![id];
        while let Some(s) = todo.pop() {
            if at.contains_key(&s) {
                continue;
            }
            at.insert(s, reached.len());
            let uses = ws.param_uses(s).ok();
            for u in uses.iter().flat_map(|u| u.forms.iter().flatten()) {
                if let ParamUse::Passed(to) = u {
                    for &(t, _) in to.iter() {
                        if let To::Named(g) = t
                            && !at.contains_key(&g)
                        {
                            todo.push(g);
                        }
                    }
                }
            }
            reached.push((s, uses));
        }
        // Each parameter of each form, numbered: `first[d][form] + param`.
        let mut first: Vec<Vec<usize>> = Vec::with_capacity(reached.len());
        let mut n = 0;
        for (_, uses) in &reached {
            let forms = uses.map_or(&[][..], |u| &u.forms[..]);
            first.push(
                forms
                    .iter()
                    .map(|f| {
                        n += f.len();
                        n - f.len()
                    })
                    .collect(),
            );
        }
        let node = |d: usize, form: usize, param: usize| first[d][form] + param;
        // Whether each parameter is taken, and the parameters passed to each.
        let mut taken = vec![false; n];
        let mut passed_to: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut todo: Vec<usize> = Vec::new();
        for (d, (_, uses)) in reached.iter().enumerate() {
            let Some(uses) = uses else { continue };
            for (form, params) in uses.forms.iter().enumerate() {
                for (param, u) in params.iter().enumerate() {
                    let me = node(d, form, param);
                    let to = match u {
                        ParamUse::Number => continue,
                        ParamUse::Taken(_) => {
                            taken[me] = true;
                            todo.push(me);
                            continue;
                        }
                        ParamUse::Passed(to) => to,
                    };
                    for &(t, position) in to.iter() {
                        let target = match t {
                            To::Named(g) => {
                                let gd = at[&g];
                                reached[gd].1.and_then(|u| {
                                    let p = u.forms[0].get(position as usize)?;
                                    matches!(p, ParamUse::Passed(_) | ParamUse::Taken(_))
                                        .then(|| node(gd, 0, position as usize))
                                })
                            }
                            To::Lambda(k) => {
                                let form = k as usize + 1;
                                let p = uses.forms.get(form).and_then(|f| f.get(position as usize));
                                matches!(p, Some(ParamUse::Passed(_) | ParamUse::Taken(_)))
                                    .then(|| node(d, form, position as usize))
                            }
                        };
                        match target {
                            Some(t) => passed_to[t].push(me),
                            // A callee without a typed form, or an argument that is not
                            // an owned parameter of the callee: the call takes it.
                            None => {
                                if !taken[me] {
                                    taken[me] = true;
                                    todo.push(me);
                                }
                            }
                        }
                    }
                }
            }
        }
        while let Some(t) = todo.pop() {
            for &u in &passed_to[t] {
                if !taken[u] {
                    taken[u] = true;
                    todo.push(u);
                }
            }
        }
        let mut deps = self.deps.lock().unwrap_or_else(PoisonError::into_inner);
        let mut set = Vec::new();
        for (d, (s, uses)) in reached.iter().enumerate() {
            let answer: Box<[Borrows]> = match uses {
                None => Box::new([]),
                Some(uses) => (uses.forms.iter().enumerate())
                    .map(|(form, params)| {
                        let mut b = Borrows::NONE;
                        for (param, u) in params.iter().enumerate() {
                            if matches!(u, ParamUse::Passed(_)) && !taken[node(d, form, param)] {
                                b = b.with(param);
                            }
                        }
                        b
                    })
                    .collect(),
            };
            if self.cells()[*s as usize].set(answer).is_ok() {
                set.push(*s);
            }
            deps.users.entry(*s).or_default().insert(id);
        }
        deps.groups.entry(id).or_default().extend(set);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// The `.rift` files of each program under `dir`: a directory, or one file.
    fn programs(dir: &str) -> Vec<Vec<(String, String)>> {
        let root = format!("{}/{dir}", env!("CARGO_MANIFEST_DIR"));
        let mut paths: Vec<_> = (std::fs::read_dir(&root).unwrap())
            .map(|e| e.unwrap().path())
            .collect();
        paths.sort();
        let read = |p: &std::path::Path| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read_to_string(p).unwrap())
        };
        let mut out = Vec::new();
        for p in paths {
            if p.is_dir() {
                let mut files: Vec<_> = (std::fs::read_dir(&p).unwrap())
                    .map(|e| e.unwrap().path())
                    .filter(|f| f.extension().is_some_and(|x| x == "rift"))
                    .map(|f| read(&f))
                    .collect();
                files.sort();
                out.push(files);
            } else if p.extension().is_some_and(|x| x == "rift") {
                out.push(vec![read(&p)]);
            }
        }
        out
    }

    /// Adds to `out` the owned parameters of every form with code of the definitions of
    /// `ws` that `keep` keeps: how many are borrowed, and the taken ones by reason.
    fn tally(ws: &Workspace, keep: impl Fn(SymbolId) -> bool, out: &mut BTreeMap<String, u64>) {
        for id in 0..ws.headers.len() as SymbolId {
            if !keep(id) {
                continue;
            }
            let (Ok(uses), Ok(f)) = (ws.param_uses(id), ws.typed(id)) else {
                continue;
            };
            let lent = ws.lent(id, id);
            let forms = std::iter::once(f).chain(&f.lambdas);
            for (form, (params, f)) in uses.forms.iter().zip(forms).enumerate() {
                // The form of a function value lowered in place of its call has no frame.
                if !f.has_code() {
                    continue;
                }
                for (i, u) in params.iter().enumerate() {
                    let key = match u {
                        ParamUse::Number => continue,
                        _ if lent[form].has(i) => "borrowed".to_string(),
                        ParamUse::Taken(why) => format!("taken: {}", why.name()),
                        ParamUse::Passed(_) => format!("taken: {}", Taken::PassedOn.name()),
                    };
                    *out.entry(key).or_default() += 1;
                }
            }
        }
    }

    /// Prints how many owned parameters of the benchmarks, the prelude, and the programs
    /// under `examples/` are borrowed and how many are taken, by reason:
    /// `cargo test --release --lib the_borrowed_parameters -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn the_borrowed_parameters_of_the_benchmarks_the_prelude_and_the_examples_printed() {
        for (what, dir) in [("benchmarks", "bench/lang/rift"), ("examples", "examples")] {
            let mut counts = BTreeMap::new();
            for files in programs(dir) {
                let (ws, _) = Workspace::build(files, 1);
                let prelude = ws.prelude;
                let outside = |id: SymbolId| {
                    ws.headers[id as usize]
                        .as_ref()
                        .is_some_and(|h| Some(h.module) != prelude)
                };
                tally(&ws, outside, &mut counts);
            }
            println!("{what}: {counts:?}");
        }
        let (ws, _) = Workspace::build(Vec::new(), 1);
        let mut counts = BTreeMap::new();
        let prelude = ws.prelude;
        let inside = |id: SymbolId| {
            ws.headers[id as usize]
                .as_ref()
                .is_some_and(|h| Some(h.module) == prelude)
        };
        tally(&ws, inside, &mut counts);
        println!("prelude: {counts:?}");
    }

    /// Prints the time to decide which parameters every definition of the program of
    /// `rift bench --defs 100000` borrows, after the uses of their parameters are found:
    /// `cargo test --release --lib the_answers_of_a_large_program -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn the_answers_of_a_large_program_timed() {
        let files = crate::synth::generate(100_000, 1);
        let (ws, _) = Workspace::build(files, 1);
        let ids = 0..ws.headers.len() as SymbolId;
        let start = std::time::Instant::now();
        let with_uses = ids.clone().filter(|&id| ws.param_uses(id).is_ok()).count();
        let uses = start.elapsed();
        let start = std::time::Instant::now();
        for id in ids {
            ws.lent(id, id);
        }
        println!(
            "{with_uses} definitions with a typed form: uses {uses:?}, answers {:?}",
            start.elapsed()
        );
    }
}

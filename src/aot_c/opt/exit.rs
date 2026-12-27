//! Give nothing up when the program is about to end: the system takes the memory of the
//! process back at once, and giving up a large value visits each of its parts.
//!
//! A point of a function is final when the function runs once, at the end of the program,
//! and no loop and no call that can take time or memory follows it before the exit.
use super::*;
use tir::dominance::reverse_postorder;

/// Whether the instruction takes little time and memory.
fn short(ws: &Workspace, op: &Op) -> bool {
    match op {
        Op::Step
        | Op::Const(_)
        | Op::ConstValue(_)
        | Op::Dup { .. }
        | Op::Drop { .. }
        | Op::Box { .. }
        | Op::Unbox { .. }
        | Op::IntArith { .. }
        | Op::IntBit { .. }
        | Op::IntNot { .. }
        | Op::IntNeg { .. }
        | Op::Compare { .. }
        | Op::Not { .. }
        | Op::CallBuiltin { .. }
        | Op::ListLen { .. }
        | Op::ListGet { .. }
        | Op::Index { .. }
        | Op::BytesLen { .. }
        | Op::BytesGet { .. }
        | Op::Concat { .. }
        | Op::MakeRecord { .. }
        | Op::Field { .. }
        | Op::FieldNumber { .. }
        | Op::TakeField { .. }
        | Op::MakeVariant { .. }
        | Op::TagIs { .. }
        | Op::Payload { .. }
        | Op::PayloadNumber { .. }
        | Op::Borrow { .. }
        | Op::ErrMade { .. }
        | Op::ErrPassed { .. }
        | Op::Enter(_)
        | Op::Leave(_)
        | Op::Check { .. } => true,
        Op::CallExtern { func, .. } => ws.headers[*func as usize].as_ref().is_some_and(|h| {
            matches!(
                &*h.name,
                "print"
                    | "print_raw"
                    | "eprint"
                    | "set_exit_status"
                    | "text_of_int"
                    | "text_of_f64"
            )
        }),
        _ => false,
    }
}

/// For each block, the index of the first instruction after which only short work follows
/// before the function returns, or `None` when what follows the block is not short.
fn tails(ws: &Workspace, f: &Func) -> Vec<Option<usize>> {
    let mut tails = vec![None; f.blocks.len()];
    // A jump back in a loop goes to a block that is not decided yet, which stays `None`.
    for b in reverse_postorder(f).into_iter().rev() {
        let block = &f.blocks[b];
        let mut next = block.end.each_target().map(|t| t.block.0 as usize);
        if next.all(|to| tails[to] == Some(0)) {
            let long = block.insts.iter().rposition(|i| !short(ws, &i.op));
            tails[b] = Some(long.map_or(0, |i| i + 1));
        }
    }
    tails
}

/// The functions that run once and after whose return only short work follows: the entry,
/// and a function whose one call in the program is at a final point of such a function.
pub(in crate::aot_c) fn last_functions(
    ws: &Workspace,
    funcs: &BTreeMap<SymbolId, &Func>,
    refs: &BTreeSet<SymbolId>,
    entry: SymbolId,
) -> BTreeSet<SymbolId> {
    let mut calls: BTreeMap<SymbolId, usize> = BTreeMap::new();
    for f in funcs.values() {
        for body in std::iter::once(*f).chain(&f.lambdas) {
            for inst in body.blocks.iter().flat_map(|b| &b.insts) {
                match inst.op {
                    Op::Call { func, .. } => *calls.entry(func).or_default() += 1,
                    // A task can run at any time.
                    Op::Spawn { func, .. } => *calls.entry(func).or_default() += 2,
                    // The other end of a connection sees when its last handle is given up.
                    Op::CallExtern { func, .. }
                        if ws.headers[func as usize]
                            .as_ref()
                            .is_some_and(|h| crate::net::is_net(&h.name)) =>
                    {
                        return BTreeSet::new();
                    }
                    _ => {}
                }
            }
        }
    }
    let mut last = BTreeSet::new();
    let mut pending = Vec::new();
    if !calls.contains_key(&entry) && !refs.contains(&entry) {
        pending.push(entry);
    }
    while let Some(id) = pending.pop() {
        last.insert(id);
        let f = funcs[&id];
        for (block, tail) in f.blocks.iter().zip(tails(ws, f)) {
            let Some(at) = tail.and_then(|at| at.checked_sub(1)) else {
                continue;
            };
            if let Op::Call { func, .. } = block.insts[at].op
                && calls[&func] == 1
                && !refs.contains(&func)
            {
                pending.push(func);
            }
        }
    }
    last
}

impl Plan {
    /// Leaves out what a function of `last_functions` gives up at its end.
    pub(in crate::aot_c) fn end_of_program(&mut self, ws: &Workspace, f: &Func) {
        self.tails = tails(ws, f);
    }

    /// The code of a `Drop` whose place decides what it does: none where the program ends
    /// soon after it.
    pub(in crate::aot_c) fn code_of_drop(&self, block: usize, at: usize) -> Option<&str> {
        match self.tails.get(block) {
            Some(&Some(from)) if at >= from => Some(""),
            _ => self.emptied.get(&(block, at)).map(String::as_str),
        }
    }
}

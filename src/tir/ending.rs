//! Where a program is about to end. The system takes the memory of the process back at once,
//! and giving up a large value visits each of its parts, so nothing is given up there: by
//! compiled programs (`aot_c/opt/exit.rs`), and by machine code when the process ends after
//! the run (`Workspace::process_ends_with`, [`lower`]).
//!
//! A point of a function is final when the function runs once, at the end of the program,
//! and no loop and no call that can take time or memory follows it before the exit.
use super::dominance::reverse_postorder;
use super::{Func, Op};
use crate::check::SymbolId;
use crate::store::Workspace;
use std::collections::{BTreeMap, BTreeSet};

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
pub(crate) fn tails(ws: &Workspace, f: &Func) -> Vec<Option<usize>> {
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
/// and a function whose one use in the program is a call at a final point of such a function.
pub(crate) fn last_functions(
    ws: &Workspace,
    funcs: &BTreeMap<SymbolId, &Func>,
    entry: SymbolId,
) -> BTreeSet<SymbolId> {
    let is_net = |func: SymbolId| {
        ws.headers[func as usize]
            .as_ref()
            .is_some_and(|h| crate::net::is_net(&h.name))
    };
    let mut uses: BTreeMap<SymbolId, usize> = BTreeMap::new();
    for f in funcs.values() {
        for body in std::iter::once(*f).chain(&f.lambdas) {
            for inst in body.blocks.iter().flat_map(|b| &b.insts) {
                match inst.op {
                    // The other end of a connection sees when its last handle is given up.
                    Op::CallExtern { func, .. } | Op::FuncRef(func) if is_net(func) => {
                        return BTreeSet::new();
                    }
                    Op::Call { func, .. } | Op::Spawn { func, .. } | Op::FuncRef(func) => {
                        *uses.entry(func).or_default() += 1;
                    }
                    _ => {}
                }
            }
        }
    }
    let mut last = BTreeSet::new();
    let mut pending = Vec::new();
    if !uses.contains_key(&entry) {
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
                && uses[&func] == 1
            {
                pending.push(func);
            }
        }
    }
    last
}

/// The functions of `last_functions` for a run of `entry`.
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) fn of_entry(ws: &Workspace, entry: SymbolId) -> BTreeSet<SymbolId> {
    let mut funcs = BTreeMap::new();
    let mut pending = vec![entry];
    while let Some(id) = pending.pop() {
        if funcs.contains_key(&id) || crate::vm::is_extern(ws, id) {
            continue;
        }
        let Ok(f) = ws.typed(id) else {
            return BTreeSet::new();
        };
        funcs.insert(id, f);
        for body in std::iter::once(f).chain(&f.lambdas) {
            for inst in body.blocks.iter().flat_map(|b| &b.insts) {
                if let Op::Call { func, .. } | Op::Spawn { func, .. } | Op::FuncRef(func) = inst.op
                {
                    pending.push(func);
                }
            }
        }
    }
    last_functions(ws, &funcs, entry)
}

/// `f`, a function of `last_functions`, with `Builtin::Leave` in place of each `Drop` at a
/// final point, or `None` when it has none.
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) fn lower(f: &Func, ws: &Workspace, checks: super::Checks) -> Option<Func> {
    use super::{Kind, Val};
    use crate::check::IntKind;
    use crate::vm::Builtin;

    // The call needs a function of the prelude to name, one that every run has (`IMPLICIT`
    // in `store/run_prelude.rs`).
    let func = ws.lookup("prelude", "list_push")?;
    let tails = tails(ws, f);
    let is_drop = |i: &super::Inst| matches!(i.op, Op::Drop { .. });
    if !(f.blocks.iter().zip(&tails))
        .any(|(block, tail)| tail.is_some_and(|from| block.insts[from..].iter().any(is_drop)))
    {
        return None;
    }
    let mut g = f.clone();
    for (block, tail) in g.blocks.iter_mut().zip(tails) {
        let Some(from) = tail else { continue };
        for inst in &mut block.insts[from..] {
            let Op::Drop { a } = inst.op else { continue };
            inst.dst = Some(Val(g.kinds.len() as u32));
            g.kinds.push(Kind::Int(IntKind::I64));
            inst.op = Op::CallExtern {
                func,
                builtin: Some(Builtin::Leave),
                types: Box::new([]),
                args: vec![a],
                borrows: Builtin::Leave.row().reads(),
            };
        }
    }
    checks.accept(&g).then_some(g)
}

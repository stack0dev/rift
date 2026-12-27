//! Lists that a loop fills, reads, gives up, and starts again as `[]`. The new list can have
//! the memory of the old one, so a pass allocates and frees nothing for it.
//!
//! [`find`] says where, for the C backend (`aot_c/opt/buffers.rs`) and for machine code,
//! whose private copies (`native::store::private`) call `Builtin::ListEmptied` in place of
//! the `Drop` ([`lower`]).

use super::loops::Facts;
use super::{Block, Func, Op, Val};
use std::collections::BTreeSet;

/// How many values of one variable are followed, which bounds the work in a large function.
const MOST_FOLLOWED: usize = 64;

/// A list that a block gives up before it makes an empty one for the same variable.
pub(crate) struct Emptied {
    pub block: usize,
    /// The index of the `Drop` of `old`.
    pub dropped: usize,
    pub old: Val,
    pub new: Val,
}

/// The lists of `f` that the memory of an old one can be given to, each value named once.
/// `ordinary` says whether the caller can change the two instructions of a pair.
pub(crate) fn find(f: &Func, facts: &Facts, ordinary: impl Fn(Val, Val) -> bool) -> Vec<Emptied> {
    let mut found: Vec<Emptied> = Vec::new();
    for (bi, block) in f.blocks.iter().enumerate() {
        for (dropped, old, new) in pairs(block) {
            let used = |e: &Emptied| e.old == old || e.new == new;
            if !found.iter().any(used) && ordinary(old, new) && becomes(f, facts, new, old) {
                found.push(Emptied {
                    block: bi,
                    dropped,
                    old,
                    new,
                });
            }
        }
    }
    found
}

/// Each value that `block` gives up before a `[]`, with the index of its `Drop`, and that
/// empty list.
fn pairs(block: &Block) -> Vec<(usize, Val, Val)> {
    let mut given_up = Vec::new();
    let mut pairs = Vec::new();
    for (at, inst) in block.insts.iter().enumerate() {
        match (&inst.op, inst.dst) {
            (&Op::Drop { a }, _) => given_up.push((at, a)),
            (Op::MakeList { items }, Some(new)) if items.is_empty() => {
                pairs.extend(given_up.iter().map(|&(at, old)| (at, old, new)));
            }
            _ => {}
        }
    }
    pairs
}

/// Whether a loop passes `new` on to `old`, so that both are one variable of the program.
fn becomes(f: &Func, facts: &Facts, new: Val, old: Val) -> bool {
    let mut seen = BTreeSet::from([new]);
    let mut pending = vec![new];
    while let Some(v) = pending.pop() {
        if v == old {
            return true;
        }
        if seen.len() > MOST_FOLLOWED {
            return false;
        }
        for (to, block) in f.blocks.iter().enumerate() {
            let params = facts.incoming[to]
                .iter()
                .flat_map(|(_, t)| t.args.iter().zip(&block.params))
                .filter(|&(&arg, _)| arg == v)
                .map(|(_, &param)| param);
            let pushed = block.insts.iter().filter_map(|i| match i.op {
                Op::ListPush { list, .. } if list == v => i.dst,
                _ => None,
            });
            for next in params.chain(pushed) {
                if seen.insert(next) {
                    pending.push(next);
                }
            }
        }
    }
    false
}

/// `f` with a `Builtin::ListEmptied` in place of the `Drop` of each list that [`find`]
/// names, or `None` when it names none. The empty list is then made where the old one was
/// given up, a few instructions earlier than before; making it stops nothing and counts no
/// step.
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) fn lower(f: &Func, ws: &crate::store::Workspace) -> Option<Func> {
    use crate::vm::Builtin;

    let found = find(f, &Facts::collect(f), |_, _| true);
    if found.is_empty() {
        return None;
    }
    let func = ws.lookup("prelude", "list_push")?;
    let mut g = f.clone();
    for e in &found {
        let drop = &mut g.blocks[e.block].insts[e.dropped];
        drop.dst = Some(e.new);
        drop.op = Op::CallExtern {
            func,
            builtin: Some(Builtin::ListEmptied),
            types: Box::new([]),
            args: vec![e.old],
            borrows: Builtin::ListEmptied.row().reads(),
        };
    }
    for block in &mut g.blocks {
        block.insts.retain(|i| {
            !matches!(i.op, Op::MakeList { .. }) || !found.iter().any(|e| i.dst == Some(e.new))
        });
    }
    super::verify(&g, ws.audits_proofs()).ok()?;
    Some(g)
}

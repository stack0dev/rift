//! Lists that a loop fills, reads, gives up, and starts again as `[]`. The new list can have
//! the memory of the old one, so a pass allocates and frees nothing for it.
//!
//! [`find`] says where, for the C backend (`aot_c/opt/buffers.rs`) and for machine code,
//! whose private copies (`native::store::private`) call `Builtin::ListEmptied` in place of
//! the `Drop` ([`lower`]).

use super::loops::Facts;
use super::{Func, Inst, Op, Val};
use std::collections::{BTreeMap, BTreeSet};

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

fn is_empty_list(i: &Inst) -> bool {
    matches!(&i.op, Op::MakeList { items } if items.is_empty())
}

fn makes_empty_list(f: &Func) -> bool {
    f.blocks.iter().flat_map(|b| &b.insts).any(is_empty_list)
}

/// The lists of `f` that the memory of an old one can be given to, each value named once.
/// `ordinary` says whether the caller can change the two instructions of a pair.
pub(crate) fn find(f: &Func, facts: &Facts, ordinary: impl Fn(Val, Val) -> bool) -> Vec<Emptied> {
    if !makes_empty_list(f) {
        return Vec::new();
    }
    let next = later_values(f, facts);
    let mut found = Vec::new();
    for (bi, block) in f.blocks.iter().enumerate() {
        // The index of the `Drop` of each value given up so far.
        let mut given_up: BTreeMap<Val, usize> = BTreeMap::new();
        for (at, inst) in block.insts.iter().enumerate() {
            if let Op::Drop { a } = inst.op {
                given_up.insert(a, at);
            }
            if given_up.is_empty() || !is_empty_list(inst) {
                continue;
            }
            let Some(new) = inst.dst else { continue };
            // The first of the lists given up that a loop passes `new` on to.
            let old = (reached(&next, new).into_iter())
                .filter_map(|v| Some((*given_up.get(&v)?, v)))
                .filter(|&(_, old)| ordinary(old, new))
                .min();
            if let Some((dropped, old)) = old {
                given_up.remove(&old);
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

/// For each value, the values that one jump or one `ListPush` makes of it: later values of
/// the same variable of the program.
fn later_values(f: &Func, facts: &Facts) -> Vec<Vec<Val>> {
    let mut next = vec![Vec::new(); f.kinds.len()];
    for (block, incoming) in f.blocks.iter().zip(facts.incoming.iter()) {
        for (_, target) in incoming {
            for (&arg, &param) in target.args.iter().zip(&block.params) {
                next[arg.0 as usize].push(param);
            }
        }
        for inst in &block.insts {
            if let (&Op::ListPush { list, .. }, Some(pushed)) = (&inst.op, inst.dst) {
                next[list.0 as usize].push(pushed);
            }
        }
    }
    next
}

/// Up to `MOST_FOLLOWED` later values of `new`.
fn reached(next: &[Vec<Val>], new: Val) -> BTreeSet<Val> {
    let mut seen = BTreeSet::from([new]);
    let mut pending = vec![new];
    while let Some(v) = pending.pop() {
        for &later in &next[v.0 as usize] {
            if seen.len() == MOST_FOLLOWED {
                return seen;
            }
            if seen.insert(later) {
                pending.push(later);
            }
        }
    }
    seen
}

/// `f` with a `Builtin::ListEmptied` in place of the `Drop` of each list that [`find`]
/// names, or `None` when it names none. The empty list is then made where the old one was
/// given up, a few instructions earlier than before; making it stops nothing and counts no
/// step.
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) fn lower(f: &Func, ws: &crate::store::Workspace, checks: super::Checks) -> Option<Func> {
    use crate::vm::Builtin;

    // Before the facts are collected, which most functions then do without.
    if !makes_empty_list(f) {
        return None;
    }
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
    let moved: BTreeSet<Val> = found.iter().map(|e| e.new).collect();
    for block in &mut g.blocks {
        block.insts.retain(|i| {
            !matches!(i.op, Op::MakeList { .. }) || !i.dst.is_some_and(|d| moved.contains(&d))
        });
    }
    if !checks.accept(&g) {
        return None;
    }
    Some(g)
}

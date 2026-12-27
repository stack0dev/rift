//! Keep the memory of a list that a loop fills, reads, gives up, and starts again as `[]`.
use super::*;

/// How many values of one variable are followed, which bounds the work in a large function.
const MOST_FOLLOWED: usize = 64;

/// Each list of a block that is given up before a `[]`, with the index of its `Drop` and
/// that empty list.
fn pairs(block: &tir::Block) -> Vec<(usize, Val, Val)> {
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

impl Plan {
    /// Gives the memory of a list that is given up to the empty list that takes its place.
    pub(super) fn buffers(&mut self, f: &Func, facts: &Facts) {
        for (bi, block) in f.blocks.iter().enumerate() {
            let mut taken = BTreeSet::new();
            for (at, old, new) in pairs(block) {
                // Another pass can keep the old list in another form.
                let ordinary = f.kind(old) == Kind::Value
                    && !self.omit_drop.contains(&old)
                    && !self.packed.contains(&old)
                    && !self.splits.contains(&old)
                    && !self.regions.contains(&old)
                    && !self.records.contains_key(&old);
                if ordinary
                    && !taken.contains(&old)
                    && !self.code.contains_key(&new)
                    && becomes(f, facts, new, old)
                {
                    taken.insert(old);
                    self.code.insert(new, String::new());
                    self.emptied
                        .insert((bi, at), format!("{new} = rift_list_emptied({old});"));
                }
            }
        }
    }
}

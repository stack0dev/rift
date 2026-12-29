//! Keep the memory of a list that a loop fills, reads, gives up, and starts again as `[]`.
use super::*;
use std::collections::btree_map::Entry;
use tir::emptied::Emptied;

impl Plan {
    /// Gives the memory of a list that is given up to the empty list that takes its place
    /// (`tir::emptied`).
    pub(super) fn buffers(&mut self, f: &Func, facts: &Facts) {
        for e in self.emptied_lists(f, facts) {
            let (old, new) = (e.old, e.new);
            // `pushes.rs` can have given the memory to another empty list.
            let Entry::Vacant(code) = self.emptied.entry((e.block, e.dropped)) else {
                continue;
            };
            code.insert(format!("{new} = rift_list_emptied({old});"));
            self.code.insert(new, String::new());
        }
    }

    /// The lists that no pass keeps in another form yet, and that give their memory to an
    /// empty one.
    pub(super) fn emptied_lists(&self, f: &Func, facts: &Facts) -> Vec<Emptied> {
        // Another pass can keep the old list in another form.
        let ordinary = |old, new| {
            f.kind(old) == Kind::Value
                && !self.omit_drop.contains(&old)
                && !self.packed.contains(&old)
                && !self.splits.contains(&old)
                && !self.regions.contains(&old)
                && !self.records.contains_key(&old)
                && !self.code.contains_key(&new)
        };
        tir::emptied::find(f, facts, ordinary)
    }
}

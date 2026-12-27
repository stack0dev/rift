//! Keep the memory of a list that a loop fills, reads, gives up, and starts again as `[]`.
use super::*;

impl Plan {
    /// Gives the memory of a list that is given up to the empty list that takes its place
    /// (`tir::emptied`).
    pub(super) fn buffers(&mut self, f: &Func, facts: &Facts) {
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
        for e in tir::emptied::find(f, facts, ordinary) {
            let (old, new) = (e.old, e.new);
            self.code.insert(new, String::new());
            self.emptied.insert(
                (e.block, e.dropped),
                format!("{new} = rift_list_emptied({old});"),
            );
        }
    }
}

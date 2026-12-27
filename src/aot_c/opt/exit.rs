//! Give nothing up when the program is about to end (`tir::ending`).
use super::*;

impl Plan {
    /// Leaves out what a function of `last_functions` gives up at its end.
    pub(in crate::aot_c) fn end_of_program(&mut self, ws: &Workspace, f: &Func) {
        self.tails = tir::ending::tails(ws, f);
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

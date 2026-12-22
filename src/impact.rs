//! What a change to a definition can reach: the definitions that depend on it, directly
//! or through others, and the laws, the examples, and the entry points among them. The
//! tool `rift_impact` and the `impact` of a `rift_edit` result.
//!
//! It walks what the checker keeps for its own incremental work: which definitions the
//! check of a signature or a body read. So it holds for a type that a body never names
//! and a function that is only passed as a value, and it is current after every edit. It
//! says what can be reached and not what will behave in another way.

use std::collections::{HashMap, HashSet};

use crate::ast::DefKind;
use crate::check::SymbolId;
use crate::store::Workspace;
use crate::vm;

/// A definition that depends on a changed one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reached {
    pub id: SymbolId,
    /// How many steps the shortest chain to a changed definition has.
    pub depth: usize,
    /// The next definition in that chain: at depth 1, the changed one.
    pub via: SymbolId,
}

/// What a change to `roots` can reach. Every list is in order of depth and then in
/// program order, and leaves out the prelude and the built-in modules.
#[derive(Debug)]
pub struct Impact {
    /// Without `roots`.
    pub reached: Vec<Reached>,
    /// The laws, `roots` included.
    pub laws: Vec<SymbolId>,
    /// The functions with `example` lines and how many each has, `roots` included.
    pub examples: Vec<(SymbolId, usize)>,
    /// The functions that a run can start at (`vm::is_entry`), `roots` included.
    pub entries: Vec<SymbolId>,
    /// `via` of every definition reached, also of the ones the lists leave out.
    via: HashMap<SymbolId, SymbolId>,
}

/// Finds what a change to `roots` can reach.
pub fn of(ws: &Workspace, roots: &[SymbolId]) -> Impact {
    let place = places(ws, roots);
    let mut level = roots.to_vec();
    level.sort_unstable_by_key(|id| place[id]);
    level.dedup();
    let mut found: Vec<SymbolId> = level.clone();
    let mut seen: HashSet<SymbolId> = level.iter().copied().collect();
    let mut reached = Vec::new();
    let mut via = HashMap::new();
    let mut depth = 0;
    while !level.is_empty() {
        depth += 1;
        let mut next = Vec::new();
        for &from in &level {
            for id in ws.dependents(from) {
                if seen.insert(id) {
                    via.insert(id, from);
                    next.push(id);
                }
            }
        }
        next.sort_unstable_by_key(|id| place[id]);
        reached.extend(next.iter().map(|&id| Reached {
            id,
            depth,
            via: via[&id],
        }));
        found.extend(&next);
        level = next;
    }
    reached.retain(|r| !ws.is_builtin_def(r.id));
    found.retain(|&id| !ws.is_builtin_def(id));

    let mut laws = Vec::new();
    let mut examples = Vec::new();
    for &id in &found {
        let parsed = ws.defs[id as usize]
            .as_ref()
            .and_then(|e| e.parsed.as_ref());
        match parsed.map(|def| &def.kind) {
            Some(DefKind::Law(_)) => laws.push(id),
            Some(DefKind::Function(f)) if !f.examples.is_empty() => {
                examples.push((id, f.examples.len()));
            }
            _ => {}
        }
    }
    let entries = found
        .into_iter()
        .filter(|&id| vm::is_entry(ws, id))
        .collect();
    Impact {
        reached,
        laws,
        examples,
        entries,
        via,
    }
}

/// The rank in program order of `roots` and of everything that depends on them. An id
/// says when a definition was added, so an order by id would differ after a restart.
fn places(ws: &Workspace, roots: &[SymbolId]) -> HashMap<SymbolId, usize> {
    let mut seen: HashSet<SymbolId> = roots.iter().copied().collect();
    let mut all: Vec<SymbolId> = seen.iter().copied().collect();
    let mut at = 0;
    while at < all.len() {
        for id in ws.dependents(all[at]) {
            if seen.insert(id) {
                all.push(id);
            }
        }
        at += 1;
    }
    ws.sort_in_program_order(&mut all, |id| *id);
    all.into_iter().enumerate().map(|(i, id)| (id, i)).collect()
}

impl Impact {
    /// The chain from `id` to the changed definition it depends on, both included.
    pub fn path(&self, id: SymbolId) -> Vec<SymbolId> {
        let mut path = vec![id];
        let mut at = id;
        while let Some(&next) = self.via.get(&at) {
            path.push(next);
            at = next;
        }
        path
    }
}

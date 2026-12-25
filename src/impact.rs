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
    let levels = levels(ws, roots);
    // A chain goes through the first definition in program order that gives its length.
    // In that order a definition is found by the first one of the level before.
    let mut via = HashMap::new();
    let mut seen: HashSet<SymbolId> = levels[0].iter().copied().collect();
    for &from in levels.iter().flatten() {
        for id in ws.dependents(from) {
            if seen.insert(id) {
                via.insert(id, from);
            }
        }
    }
    let mut out = Impact {
        reached: Vec::new(),
        laws: Vec::new(),
        examples: Vec::new(),
        entries: Vec::new(),
        via,
    };
    for (depth, id) in own(ws, &levels) {
        if depth > 0 {
            let via = out.via[&id];
            out.reached.push(Reached { id, depth, via });
        }
        match checked_by(ws, id) {
            Some(Check::Law) => out.laws.push(id),
            Some(Check::Examples(n)) => out.examples.push((id, n)),
            None => {}
        }
        if vm::is_entry(ws, id) {
            out.entries.push(id);
        }
    }
    out
}

/// What a change can reach, in counts, with the first names of two of its lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// How many definitions depend on a changed one and did not change themselves.
    pub affected: usize,
    pub first_affected: Vec<String>,
    pub laws: usize,
    /// How many functions have examples.
    pub functions_with_examples: usize,
    pub entries: usize,
    pub first_entries: Vec<String>,
}

/// The counts of `of` and the first `most` names of what it reaches and of the entries.
/// An edit makes one each time, so it finds no chains and makes no other names.
pub fn summary(ws: &Workspace, roots: &[SymbolId], most: usize) -> Summary {
    let mut out = Summary::default();
    for (depth, id) in own(ws, &levels(ws, roots)) {
        if depth > 0 {
            out.affected += 1;
            if out.first_affected.len() < most {
                out.first_affected.push(ws.qualified_name(id));
            }
        }
        match checked_by(ws, id) {
            Some(Check::Law) => out.laws += 1,
            Some(Check::Examples(_)) => out.functions_with_examples += 1,
            None => {}
        }
        if vm::is_entry(ws, id) {
            out.entries += 1;
            if out.first_entries.len() < most {
                out.first_entries.push(ws.qualified_name(id));
            }
        }
    }
    out
}

/// The definitions of `levels` outside the prelude and the built-in modules, each with
/// its depth.
fn own<'a>(
    ws: &'a Workspace,
    levels: &'a [Vec<SymbolId>],
) -> impl Iterator<Item = (usize, SymbolId)> + 'a {
    (levels.iter().enumerate())
        .flat_map(|(depth, level)| level.iter().map(move |&id| (depth, id)))
        .filter(|&(_, id)| !ws.is_builtin_def(id))
}

/// What a definition is to a check.
enum Check {
    Law,
    /// A function with this many `example` lines, at least one.
    Examples(usize),
}

fn checked_by(ws: &Workspace, id: SymbolId) -> Option<Check> {
    let parsed = ws.defs[id as usize].as_ref()?.parsed.as_ref()?;
    match &parsed.kind {
        DefKind::Law(_) => Some(Check::Law),
        DefKind::Function(f) if !f.examples.is_empty() => Some(Check::Examples(f.examples.len())),
        _ => None,
    }
}

/// `roots`, then the definitions whose shortest chain to one of them has one step, then
/// two, and so on. Each level is in program order: an id says when a definition was
/// added, so an order by id would differ after a restart.
///
/// The most used definition of a large program reaches most of it, and every edit asks,
/// so nothing here hashes or sorts: the walk writes the depth of each definition by its
/// id, and one pass over the files it came to puts the definitions in their levels.
fn levels(ws: &Workspace, roots: &[SymbolId]) -> Vec<Vec<SymbolId>> {
    /// Marks a definition that the walk did not come to. The others have their depth and
    /// one more, so the table starts as zeros, which cost nothing until they are written.
    const UNSEEN: u32 = 0;
    let mut depths = vec![UNSEEN; ws.defs.len()];
    let mut in_file = vec![false; ws.files.len()];
    let mut found: Vec<SymbolId> = Vec::new();
    let mut come_to = |id: SymbolId, depth: u32, found: &mut Vec<SymbolId>| {
        let at = &mut depths[id as usize];
        if *at != UNSEEN {
            return;
        }
        if let Some(def) = &ws.defs[id as usize] {
            *at = depth;
            in_file[def.file as usize] = true;
            found.push(id);
        }
    };
    for &id in roots {
        come_to(id, 1, &mut found);
    }
    let mut sizes = Vec::new();
    let mut from = 0;
    while from < found.len() || sizes.is_empty() {
        let to = found.len();
        sizes.push(to - from);
        let depth = sizes.len() as u32 + 1;
        for at in from..to {
            for id in ws.dependents(found[at]) {
                come_to(id, depth, &mut found);
            }
        }
        from = to;
    }
    let mut levels: Vec<Vec<SymbolId>> = sizes.into_iter().map(Vec::with_capacity).collect();
    for (file, _) in ws.files.iter().zip(&in_file).filter(|(_, came)| **came) {
        for &id in &file.chunks {
            if depths[id as usize] != UNSEEN {
                levels[depths[id as usize] as usize - 1].push(id);
            }
        }
    }
    levels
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

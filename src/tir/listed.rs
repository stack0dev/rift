//! Goes over the entries of a map in place, in the private copies of machine code
//! (`native::store::private`) and in compiled programs (`Plan::listed`).
//!
//! `for k in map_keys(m) { .. }` makes a list of the keys, which copies each key and gives
//! it up again. A loop that only reads the elements of such a list reads them from the
//! entries of the map: `Builtin::MapListed` gives the map to read, which keeps it alive for
//! the loop as the list kept the keys, and `Op::EntryAt` gives the address of an entry. The
//! same is done for `map_values`.
//!
//! The loop reads its own reference to the map, so a write of the map in the loop would
//! copy it. A loop that takes or writes the map it goes over, or what holds it, keeps the
//! list. A loop that writes it in a way that is not found here is right, and copies the map
//! once.
//!
//! A lookup of the key in the map it goes over is not needed when nothing writes the map:
//! the value is in the same entry (`Loop::found`).
//!
//! No step moves. The instructions that take the place of the list cannot stop.

use super::loops::Facts;
use super::positions::Sources;
use super::{Const, End, Func, Kind, Op, Part, Use, Val};
use crate::check::IntKind;
use crate::compile::{Arith, Rel};
use crate::vm::{self, Builtin};
use std::collections::BTreeSet;
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
use {
    super::{Checks, Inst},
    std::collections::BTreeMap,
};

const INT: Kind = Kind::Int(IntKind::I64);

/// `f` with no list for each loop described above, or `None` when it has no such loop.
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) fn lower(f: &Func, checks: Checks) -> Option<Func> {
    // Before the facts are collected, which most functions then do without.
    if !lists_a_map(f) {
        return None;
    }
    let facts = Facts::collect(f);
    let loops = loops(f, &facts);
    if loops.is_empty() {
        return None;
    }
    let mut body = f.clone();
    for l in &loops {
        l.rewrite(&mut body, &l.found(f, &facts));
    }
    super::compact(&mut body);
    checks.accept(&body).then_some(body)
}

/// Whether `f` makes a list of the keys or the values of a map.
fn lists_a_map(f: &Func) -> bool {
    (f.blocks.iter().flat_map(|b| &b.insts)).any(|i| listing(&i.op).is_some())
}

/// The loops of `f` that can read the entries of a map.
pub(crate) fn loops(f: &Func, facts: &Facts) -> Vec<Loop> {
    if !lists_a_map(f) {
        return Vec::new();
    }
    let sources = Sources::new(f, facts);
    (0..f.blocks.len())
        .filter_map(|header| Loop::find(f, facts, header))
        .filter(|l| !l.changes_map(f, facts, &sources))
        .collect()
}

/// The map that `op` makes a list of, and what the list has (`vm::LIST_KEYS` or
/// `vm::LIST_VALUES`).
fn listing(op: &Op) -> Option<(Val, i64)> {
    let Op::CallExtern { builtin, args, .. } = op else {
        return None;
    };
    match builtin {
        Some(Builtin::MapKeys) => Some((args[0], vm::LIST_KEYS)),
        Some(Builtin::MapValues) => Some((args[0], vm::LIST_VALUES)),
        _ => None,
    }
}

/// The element that `op` reads of a list, and its index.
pub(crate) fn element(op: &Op) -> Option<(Val, Val)> {
    match *op {
        Op::Index { list, index }
        | Op::ListGet { list, index }
        | Op::Borrow {
            holder: list,
            part: Part::Element(index),
        } => Some((list, index)),
        _ => None,
    }
}

/// How an instruction reads what an entry has.
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
enum Read {
    Number,
    Copy,
    Borrow,
}

/// Adds a value of `kind`.
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
fn new_value(kinds: &mut Vec<Kind>, kind: Kind) -> Val {
    kinds.push(kind);
    Val(kinds.len() as u32 - 1)
}

/// The instructions that define `dst` as what is at the address `at` gives, an `EntryAt`
/// of `map`.
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
fn read_entry(kinds: &mut Vec<Kind>, dst: Val, map: Val, at: Op, how: Read) -> Vec<(Val, Op)> {
    let entry = new_value(kinds, INT);
    let borrow = Op::Borrow {
        holder: map,
        part: Part::Entry(entry),
    };
    let mut ops = vec![(entry, at)];
    match how {
        Read::Number => ops.push((dst, Op::EntryNumber { map, entry })),
        Read::Borrow => ops.push((dst, borrow)),
        Read::Copy => {
            let read = new_value(kinds, Kind::Value);
            ops.extend([(read, borrow), (dst, Op::Dup { a: read })]);
        }
    }
    ops
}

/// The lookups of a loop that need no search.
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
#[derive(Default)]
struct Found {
    /// The addresses of values.
    entries: BTreeSet<Val>,
    /// The values, each with the number that it is unboxed to when nothing else reads it.
    values: BTreeMap<Val, Option<Val>>,
}

/// A loop over a list that nothing else reads.
pub(crate) struct Loop {
    pub(crate) list: Val,
    pub(crate) map: Val,
    /// What the list has: `vm::LIST_KEYS` or `vm::LIST_VALUES`.
    pub(crate) what: i64,
    /// The length of the list, which the test of the loop reads.
    pub(crate) length: Val,
    /// The blocks of the loop.
    blocks: BTreeSet<usize>,
}

impl Loop {
    /// The loop whose test is at the end of block `header`: it counts from 0 to below the
    /// length of the list, and reads the list only at the count, after the test.
    fn find(f: &Func, facts: &Facts, header: usize) -> Option<Self> {
        let End::Branch { cond, then, .. } = &f.blocks[header].end else {
            return None;
        };
        let &Op::Compare {
            kind: INT,
            rel: Rel::Lt,
            a: count,
            b: length,
        } = facts.def(*cond)?
        else {
            return None;
        };
        let &Op::ListLen { list } = facts.def(length)? else {
            return None;
        };
        let (map, what) = listing(facts.def(list)?)?;
        let body = then.block.0 as usize;
        if facts.incoming[body].len() != 1 || !counts_up(f, facts, header, count) {
            return None;
        }
        // The blocks that lead back to the header.
        let mut blocks = BTreeSet::from([header]);
        let mut pending = vec![body];
        let mut reached = BTreeSet::new();
        while let Some(b) = pending.pop() {
            if b != header && reached.insert(b) {
                pending.extend(f.blocks[b].end.each_target().map(|t| t.block.0 as usize));
            }
        }
        pending.extend(facts.incoming[header].iter().map(|&(from, _)| from));
        while let Some(b) = pending.pop() {
            if reached.contains(&b) && blocks.insert(b) {
                pending.extend(facts.incoming[b].iter().map(|&(from, _)| from));
            }
        }
        // Every use of the list is its length, an element at the count in the loop, or a
        // drop.
        let mut uses = 0;
        for (bi, block) in f.blocks.iter().enumerate() {
            for inst in &block.insts {
                uses += match inst.op {
                    Op::Drop { a } => usize::from(a == list),
                    Op::ListLen { list: l } => usize::from(l == list && inst.dst == Some(length)),
                    ref op => usize::from(
                        element(op) == Some((list, count)) && bi != header && blocks.contains(&bi),
                    ),
                };
            }
        }
        (uses == facts.uses[list.0 as usize]).then_some(Self {
            list,
            map,
            what,
            length,
            blocks,
        })
    }

    /// Whether an instruction of the loop takes or writes the map, or what holds it.
    fn changes_map(&self, f: &Func, facts: &Facts, sources: &Sources) -> bool {
        let mut holders = vec![self.map];
        while let Some(
            &(Op::Dup { a: holder }
            | Op::Field { record: holder, .. }
            | Op::TakeField { record: holder, .. }
            | Op::Payload { a: holder, .. }
            | Op::Index { list: holder, .. }
            | Op::Borrow { holder, .. }),
        ) = facts.def(holders[holders.len() - 1])
        {
            holders.push(holder);
        }
        let insts = self.blocks.iter().flat_map(|&b| &f.blocks[b].insts);
        for inst in insts {
            if matches!(inst.op, Op::Drop { .. }) {
                continue;
            }
            let mut changes = false;
            inst.op.each_operand(|v, how| {
                changes |= how != Use::Borrow
                    && f.kind(v) == Kind::Value
                    && holders.iter().any(|&h| sources.comes_from(v, h));
            });
            if changes {
                return true;
            }
        }
        false
    }

    /// The lookups in the loop that find the entry whose key the loop reads: those of
    /// `positions` in the map that was listed, which no instruction writes in place.
    #[cfg(all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    ))]
    fn found(&self, f: &Func, facts: &Facts) -> Found {
        let mut found = Found::default();
        let sources = Sources::new(f, facts);
        let listed = sources.copied(self.map);
        let mut written = false;
        for inst in f.blocks.iter().flat_map(|b| &b.insts) {
            inst.op.each_operand(|v, how| {
                written |= how == Use::Write && sources.copied(v) == listed;
            });
        }
        if written || self.what != vm::LIST_KEYS {
            return found;
        }
        let is_key = |map: Val, key: Val, index: Val| {
            let read = facts.def(sources.copied(key)).and_then(element);
            sources.copied(map) == listed && read == Some((self.list, index))
        };
        let mut unboxed = BTreeMap::new();
        for inst in f.blocks.iter().flat_map(|b| &b.insts) {
            if let (Some(d), &Op::Unbox { a, .. }) = (inst.dst, &inst.op) {
                unboxed.insert(a, d);
            }
        }
        for inst in self.blocks.iter().flat_map(|&b| &f.blocks[b].insts) {
            let (Some(d), Op::CallExtern { builtin, args, .. }) = (inst.dst, &inst.op) else {
                continue;
            };
            match (builtin, &args[..]) {
                (Some(Builtin::MapFindNear), &[map, key, index]) if is_key(map, key, index) => {
                    found.entries.insert(d);
                }
                (Some(Builtin::MapGetOrNear), &[map, key, _, index]) if is_key(map, key, index) => {
                    let number = unboxed.get(&d).filter(|_| facts.uses[d.0 as usize] == 1);
                    found.values.insert(d, number.copied());
                }
                _ => {}
            }
        }
        found
    }

    #[cfg(all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    ))]
    fn rewrite(&self, f: &mut Func, found: &Found) {
        let [what, first, size, whole, value] = [(); 5].map(|()| new_value(&mut f.kinds, INT));
        for block in &mut f.blocks {
            let insts = &mut block.insts;
            for inst in std::mem::take(insts) {
                let span = inst.span;
                let mut put = |dst: Option<Val>, op: Op| insts.push(Inst { dst, op, span });
                if inst.dst == Some(self.list) {
                    let Op::CallExtern { func, .. } = inst.op else {
                        unreachable!("`listing` found the call");
                    };
                    let call = |builtin: Builtin, args| Op::CallExtern {
                        func,
                        types: Box::new([]),
                        args,
                        builtin: Some(builtin),
                        borrows: builtin.row().reads(),
                    };
                    put(Some(what), Op::Const(Const::Int(self.what)));
                    if found.entries.is_empty() && found.values.is_empty() {
                        put(inst.dst, call(Builtin::MapListed, vec![self.map, what]));
                    } else {
                        put(Some(whole), Op::Const(Const::Int(vm::LIST_VALUES)));
                        put(inst.dst, call(Builtin::MapListed, vec![self.map, whole]));
                        put(Some(value), call(Builtin::MapFirst, vec![self.list, whole]));
                    }
                    put(Some(first), call(Builtin::MapFirst, vec![self.list, what]));
                    put(Some(size), call(Builtin::MapSize, vec![self.list]));
                    continue;
                }
                if inst.dst == Some(self.length) {
                    continue;
                }
                // The number of a value that is read from the entry.
                if matches!(inst.op, Op::Unbox { a, .. } if found.values.contains_key(&a)) {
                    continue;
                }
                let entry_at = |first, index| Op::EntryAt {
                    map: self.list,
                    first,
                    index,
                    size,
                };
                if let Op::CallExtern { args, .. } = &inst.op
                    && let Some(d) = inst.dst
                {
                    if found.entries.contains(&d) {
                        put(Some(d), entry_at(value, args[2]));
                        continue;
                    }
                    if let Some(&number) = found.values.get(&d) {
                        let (dst, how) = match number {
                            Some(number) => (number, Read::Number),
                            None => (d, Read::Copy),
                        };
                        let at = entry_at(value, args[3]);
                        for (v, op) in read_entry(&mut f.kinds, dst, self.list, at, how) {
                            put(Some(v), op);
                        }
                        // The lookup took the default.
                        put(None, Op::Drop { a: args[2] });
                        continue;
                    }
                }
                match (inst.dst, element(&inst.op)) {
                    (Some(dst), Some((list, index))) if list == self.list => {
                        let how = match inst.op {
                            Op::ListGet { .. } => Read::Number,
                            Op::Index { .. } => Read::Copy,
                            _ => Read::Borrow,
                        };
                        let at = entry_at(first, index);
                        for (v, op) in read_entry(&mut f.kinds, dst, list, at, how) {
                            put(Some(v), op);
                        }
                    }
                    _ => insts.push(inst),
                }
            }
            let rename = |v: &mut Val| {
                if *v == self.length {
                    *v = size;
                }
            };
            for inst in &mut block.insts {
                inst.op.each_operand_mut(rename);
                // The entry is one of the map that the loop reads.
                if let Op::EntryNumber { map, entry }
                | Op::Borrow {
                    holder: map,
                    part: Part::Entry(entry),
                } = &mut inst.op
                    && found.entries.contains(entry)
                {
                    *map = self.list;
                }
            }
            block.end.each_operand_mut(rename);
        }
    }
}

/// Whether `count`, a parameter of block `header`, starts at 0 and goes up by 1 on every
/// jump back.
fn counts_up(f: &Func, facts: &Facts, header: usize, count: Val) -> bool {
    let Some(at) = f.blocks[header].params.iter().position(|&p| p == count) else {
        return false;
    };
    let mut starts = 0;
    let mut steps = 0;
    for (_, target) in &facts.incoming[header] {
        let passed = target.args[at];
        match facts.def(passed) {
            Some(Op::Const(Const::Int(0))) => starts += 1,
            Some(&Op::IntArith {
                op: Arith::Add,
                a,
                b,
                ..
            }) if a == count && facts.int(b) == Some(1) => steps += 1,
            _ => return false,
        }
    }
    starts == 1 && steps >= 1
}

#[cfg(all(
    test,
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
mod tests {
    use super::*;
    use crate::store::Workspace;
    use crate::tir::positions;

    /// How many lists and how many searches of a map the function `run` with `body` makes.
    fn left(body: &str) -> (usize, usize) {
        let source = format!(
            "module t
type State = record {{ m: Map<Text, I64>, n: I64 }}
function change(m: Map<Text, I64>, k: Text) -> Map<Text, I64> {{ return map_set(m, k, 1) }}
function run(first: Map<Text, I64>, names: Map<Text, Text>, state: State) -> I64 {{
  var m = first
  var s = state
  var total = 0
  {body}
  return total + map_size(m) + map_size(s.m)
}}"
        );
        let (ws, _) = Workspace::build(vec![("t.rift".into(), source.clone())], 1);
        let f = ws.typed(ws.lookup("t", "run").unwrap()).expect(&source);
        let near = positions::lower(f, false);
        let near = near.as_ref().unwrap_or(f);
        let lowered = lower(near, Checks::each(false));
        let insts = &lowered.as_ref().unwrap_or(near).blocks;
        let count = |wanted: &[Builtin]| {
            (insts.iter().flat_map(|b| &b.insts))
                .filter(|i| match &i.op {
                    Op::CallExtern { builtin, .. } => builtin.is_some_and(|b| wanted.contains(&b)),
                    _ => false,
                })
                .count()
        };
        (
            count(&[Builtin::MapKeys, Builtin::MapValues]),
            count(&[Builtin::MapGetOr, Builtin::MapGetOrNear]),
        )
    }

    #[test]
    fn a_loop_that_only_reads_its_map_makes_no_list_and_searches_for_no_key_of_it() {
        for (body, expected) in [
            ("for k in map_keys(m) { total += text_length(k) }", (0, 0)),
            ("for v in map_values(m) { total += v }", (0, 0)),
            ("for k in map_keys(s.m) { total += text_length(k) }", (0, 0)),
            (
                "for k in map_keys(m) { total += map_get_or(m, k, 0) }",
                (0, 0),
            ),
            (
                "for k in map_keys(names) { total += text_length(map_get_or(names, k, \"\")) }",
                (0, 0),
            ),
            // Another map, and another key.
            (
                "for k in map_keys(m) { total += map_get_or(s.m, k, 0) }",
                (0, 1),
            ),
            (
                "for k in map_keys(m) { total += map_get_or(m, k + \"!\", 0) }",
                (0, 1),
            ),
            (
                "for a in map_keys(m) { for b in map_keys(m) { total += map_get_or(m, a, 0) } }",
                (0, 0),
            ),
        ] {
            assert_eq!(left(body), expected, "{body}");
        }
    }

    #[test]
    fn a_loop_that_writes_its_map_or_uses_the_list_again_keeps_the_list() {
        for body in [
            "for k in map_keys(m) { m = map_set(m, k, 0) }",
            "for k in map_keys(m) { m = map_remove(m, k) }",
            "for k in map_keys(m) { m = change(m, k) }",
            "for k in map_keys(s.m) { s = State { ..s, m: change(s.m, k) } }",
            "const ks = map_keys(m)\n  for k in ks { total += text_length(k) }\n  total += list_length(ks)",
            "const ks = map_keys(m)\n  for k in ks { total += text_length(ks[0]) }",
        ] {
            assert_eq!(left(body).0, 1, "{body}");
        }
    }
}

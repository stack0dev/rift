//! Reads and writes the numbers of a map's entry where they are, in the private copies of
//! machine code (`native::store::private`).
//!
//! A program that keeps totals by key writes `s = map_get_or(m, k, R { .. })` and then
//! `m = map_set(m, k, R { .. })`. Each line then makes and frees two records and finds
//! the key twice. Here one lookup gives the address of the entry (`Builtin::MapFind`):
//!
//! - `read_entry`: a `map_get_or` whose default is a number, or a record of numbers, and
//!   whose result is only read for its numbers, reads them from the entry, or takes those
//!   of the default when the key is new. No record is made.
//! - `write_entry`: a `map_set` of such a value for a key that was looked up writes the
//!   numbers into the entry (`Op::EntrySet`) when the map and the record there have one
//!   reference. Else, and when the key is new, the program's own `map_set` runs, on a side
//!   of a branch that also makes the record and, when nothing else needs it, the key.
//!
//! No step moves, and none of the instructions that move can stop the program. As in
//! `shared`, each change is proposed and `verify` decides: it accepts an entry's address
//! only where nothing can have changed the map since the lookup.

use super::loops::Facts;
use super::{Block, BlockId, Const, End, Func, Inst, Kind, Op, Part, Target, Val};
use crate::check::IntKind;
use crate::compile::Rel;
use crate::vm::Builtin;
use std::collections::BTreeMap;

/// The most changes of one function that are tried. Each costs a copy and a `verify` of
/// the function.
const TRIED: usize = 16;

/// The most fields of a record that is written in place.
const MOST_FIELDS: usize = 16;

const INT: Kind = Kind::Int(IntKind::I64);

/// `f` and its function values with the changes above that `verify` accepts, or `None`
/// when there is none.
pub(crate) fn lower(f: &Func, audited: bool) -> Option<Func> {
    let mut body = lower_one(f, audited);
    for (i, lambda) in f.lambdas.iter().enumerate() {
        if let Some(lambda) = lower_one(lambda, audited) {
            body.get_or_insert_with(|| f.clone()).lambdas[i] = lambda;
        }
    }
    body
}

fn lower_one(f: &Func, audited: bool) -> Option<Func> {
    let results = |f: &Func, wanted: fn(Builtin) -> bool| -> Vec<Val> {
        (f.blocks.iter().flat_map(|b| &b.insts))
            .filter(|i| builtin(&i.op).is_some_and(|(b, _)| wanted(b)))
            .filter_map(|i| i.dst)
            .collect()
    };
    let sets = results(f, is_set);
    if sets.is_empty() && results(f, is_get_or).is_empty() {
        return None;
    }
    // The values keep their numbers until the end, so that the lists above stay right.
    let mut best = Best {
        changed: None,
        left: TRIED,
        audited,
    };
    let mut pending = results(f, is_get_or).into_iter();
    while best.left > 0 && pending.len() > 0 {
        let now = Body::of(best.changed.as_ref().unwrap_or(f));
        let Some(changed) = pending.find_map(|d| read_entry(&now, d)) else {
            break;
        };
        best.take(changed);
    }
    // Each write with the number of the lookup it may follow, the next one last: `verify`
    // rejects a lookup that does not reach the write.
    let mut pending: Vec<(Val, usize)> = sets.iter().rev().map(|&d| (d, 0)).collect();
    while best.left > 0 && !pending.is_empty() {
        let now = Body::of(best.changed.as_ref().unwrap_or(f));
        let next = std::iter::from_fn(|| pending.pop())
            .find_map(|(d, nth)| Some((d, nth, write_entry(&now, d, nth)?)));
        let Some((d, nth, changed)) = next else {
            break;
        };
        if !best.take(changed) {
            pending.push((d, nth + 1));
        }
    }
    let mut best = best.changed?;
    super::own::compact(&mut best);
    Some(best)
}

/// The function with every change that `verify` accepted.
struct Best {
    changed: Option<Func>,
    /// How many more changes are tried.
    left: usize,
    audited: bool,
}

impl Best {
    /// Keeps `changed` when `verify` accepts it, and says whether it does.
    fn take(&mut self, changed: Func) -> bool {
        self.left -= 1;
        let mut compact = changed.clone();
        super::own::compact(&mut compact);
        let accepted = super::verify(&compact, self.audited).is_ok();
        if accepted {
            self.changed = Some(changed);
        }
        accepted
    }
}

#[cfg(test)]
thread_local! {
    /// How many times this thread made a [`Body`].
    static ANALYSED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A function with what the search for a change reads for each map operation.
struct Body<'f> {
    f: &'f Func,
    facts: Facts<'f>,
    /// The results of the `map_set`s and of the lookups for each map and key source.
    sets: BTreeMap<(Val, Key), Vec<Val>>,
    finds: BTreeMap<(Val, Key), Vec<Val>>,
}

impl<'f> Body<'f> {
    fn of(f: &'f Func) -> Self {
        #[cfg(test)]
        ANALYSED.set(ANALYSED.get() + 1);
        let facts = Facts::collect(f);
        let (mut sets, mut finds) = (BTreeMap::new(), BTreeMap::new());
        for inst in f.blocks.iter().flat_map(|b| &b.insts) {
            let (Some((b, args)), Some(dst)) = (builtin(&inst.op), inst.dst) else {
                continue;
            };
            let calls: &mut BTreeMap<_, Vec<Val>> = match b {
                Builtin::MapSet | Builtin::SplitSet => &mut sets,
                Builtin::MapFind | Builtin::SplitFind => &mut finds,
                _ => continue,
            };
            let source = Key::of(b, args).source(&facts);
            calls.entry((args[0], source)).or_default().push(dst);
        }
        Self {
            f,
            facts,
            sets,
            finds,
        }
    }
}

fn is_get_or(b: Builtin) -> bool {
    matches!(b, Builtin::MapGetOr | Builtin::SplitGetOr)
}

fn is_set(b: Builtin) -> bool {
    matches!(b, Builtin::MapSet | Builtin::SplitSet)
}

fn builtin(op: &Op) -> Option<(Builtin, &[Val])> {
    match op {
        Op::CallExtern {
            builtin: Some(b),
            args,
            ..
        } => Some((*b, args)),
        _ => None,
    }
}

/// A value made of numbers: one boxed number, or a record of them.
struct Numbers {
    /// The numbers, one for each field.
    values: Vec<Val>,
    record: bool,
    /// The values whose instructions make it from the numbers.
    made_by: Vec<Val>,
}

/// What `v` is made of, when it is made for its one use.
fn numbers(f: &Func, facts: &Facts, v: Val) -> Option<Numbers> {
    let boxed = |v: Val| match facts.def(v)? {
        &Op::Box { a } if facts.uses[v.0 as usize] == 1 && f.kind(a).is_flat() => Some(a),
        _ => None,
    };
    if let Some(a) = boxed(v) {
        return Some(Numbers {
            values: vec![a],
            record: false,
            made_by: vec![v],
        });
    }
    let Op::MakeRecord { fields } = facts.def(v)? else {
        return None;
    };
    if facts.uses[v.0 as usize] != 1 || !(1..=MOST_FIELDS).contains(&fields.len()) {
        return None;
    }
    let mut made_by = fields.clone();
    made_by.push(v);
    Some(Numbers {
        values: fields.iter().map(|&v| boxed(v)).collect::<Option<_>>()?,
        record: true,
        made_by,
    })
}

/// The key of a map operation: a value, or the part of a text between two positions.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Val(Val),
    Part(Val, Val, Val),
}

impl Key {
    /// The key of a call with the arguments `args`, the map first.
    fn of(b: Builtin, args: &[Val]) -> Key {
        match b {
            Builtin::SplitGetOr | Builtin::SplitSet | Builtin::SplitFind => {
                Key::Part(args[1], args[2], args[3])
            }
            _ => Key::Val(args[1]),
        }
    }

    /// The key without the copies, the box, and the text made of it, so that two keys that
    /// are one value are equal.
    fn source(self, facts: &Facts) -> Key {
        let Key::Val(mut v) = self else { return self };
        loop {
            match facts.def(v) {
                Some(&(Op::Dup { a } | Op::Box { a })) => v = a,
                Some(op) => {
                    return match builtin(op) {
                        Some((Builtin::SplitField, args)) => Key::Part(args[0], args[1], args[2]),
                        _ => Key::Val(v),
                    };
                }
                None => return Key::Val(v),
            }
        }
    }
}

/// The block and the index there of the instruction that defines `d`.
fn place(f: &Func, d: Val) -> Option<(usize, usize)> {
    (f.blocks.iter().enumerate())
        .find_map(|(bi, b)| Some((bi, b.insts.iter().position(|i| i.dst == Some(d))?)))
}

fn new_val(f: &mut Func, kind: Kind) -> Val {
    f.kinds.push(kind);
    Val(f.kinds.len() as u32 - 1)
}

/// Removes the instructions that define `values`, and gives them back in their order.
fn take_out(f: &mut Func, values: &[Val]) -> Vec<Inst> {
    let mut out = Vec::new();
    for b in &mut f.blocks {
        out.extend(
            b.insts
                .extract_if(.., |i| i.dst.is_some_and(|d| values.contains(&d))),
        );
    }
    out
}

/// Ends block `at` before its instruction `from` and puts the instructions from there on
/// in a new block with the parameter `params`, `skip` blocks after it. The blocks between
/// are empty, for the caller to write, as is the end of block `at`.
fn split(f: &mut Func, at: usize, from: usize, skip: usize, params: Vec<Val>) {
    let added = skip as u32 + 1;
    for b in &mut f.blocks {
        b.end.each_target_mut(|t| {
            if t.block.0 as usize > at {
                t.block.0 += added;
            }
        });
    }
    let rest = f.blocks[at].insts.split_off(from);
    let inlined = f.context_at_end(&f.blocks[at]);
    let end = std::mem::replace(&mut f.blocks[at].end, End::Return(Val(0)));
    let between = (0..skip).map(|_| Block {
        params: Vec::new(),
        insts: Vec::new(),
        end: End::Return(Val(0)),
        inlined,
    });
    let after = Block {
        params,
        insts: rest,
        end,
        inlined,
    };
    let new: Vec<Block> = between.chain([after]).collect();
    f.blocks.splice(at + 1..at + 1, new);
}

fn to(block: usize, args: Vec<Val>) -> Target {
    Target {
        block: BlockId(block as u32),
        args,
    }
}

/// The reads of a value for its numbers.
struct Reads {
    /// For each number read, its index in the value and the first value that a read of it
    /// defines, which takes the place of every other.
    reads: Vec<(usize, Val)>,
    /// Every other value that a read defines, with the first of the same number.
    same: Vec<(Val, Val)>,
}

impl Reads {
    /// Those of `d`, a value like `from`, or `None` when something else uses it.
    fn of(f: &Func, facts: &Facts, d: Val, from: &Numbers) -> Option<Reads> {
        let (mut reads, mut same) = (Vec::<(usize, Val)>::new(), Vec::new());
        let mut found = 0;
        for inst in f.blocks.iter().flat_map(|b| &b.insts) {
            let index = match inst.op {
                Op::Drop { a } if a == d => {
                    found += 1;
                    continue;
                }
                Op::FieldNumber { record, index } if record == d && from.record => index as usize,
                Op::Unbox { a, .. } if a == d && !from.record => 0,
                _ => continue,
            };
            found += 1;
            let v = inst.dst?;
            if f.kind(v) != f.kind(*from.values.get(index)?) {
                return None;
            }
            match reads.iter().find(|r| r.0 == index) {
                Some(&(_, first)) => same.push((v, first)),
                None => reads.push((index, v)),
            }
        }
        (found == facts.uses[d.0 as usize]).then_some(Reads { reads, same })
    }
}

/// `f` with the `map_get_or` that defines `d` as a lookup and a read of the entry.
fn read_entry(body: &Body, d: Val) -> Option<Func> {
    let Body { f, facts, .. } = body;
    let (which, args) = builtin(facts.def(d)?)?;
    let (map, default) = (args[0], *args.last()?);
    let from = numbers(f, facts, default)?;
    let key = Key::of(which, args);
    let source = key.source(facts);
    let sets = body.sets.get(&(map, source)).map_or(0, Vec::len);
    // A plain number costs as much to read this way as from `map_get_or`.
    if sets == 0 && !from.record {
        return None;
    }
    let Reads { reads, same } = Reads::of(f, facts, d, &from)?;
    let (at, _) = place(f, d)?;
    // The text of a part is not needed for the lookup. `write_entry` moves it to where it
    // is, when the lookup and the write are all that use it.
    let looked_up = match key {
        Key::Val(k) if facts.uses[k.0 as usize] == 1 + sets => source,
        key => key,
    };

    let mut g = (*f).clone();
    take_out(&mut g, &from.made_by);
    let (entry, none, hit) = (
        new_val(&mut g, INT),
        new_val(&mut g, INT),
        new_val(&mut g, Kind::Bool),
    );
    let (_, pos) = place(&g, d)?;
    // The numbers read of the entry, in the order of `reads`.
    let loaded: Vec<Val> = reads
        .iter()
        .map(|&(i, _)| new_val(&mut g, f.kind(from.values[i])))
        .collect();
    split(
        &mut g,
        at,
        pos,
        1,
        reads.iter().map(|&(_, first)| first).collect(),
    );
    let (found_at, after) = (at + 1, at + 2);
    let Inst { op, span, .. } = g.blocks[after].insts.remove(0);
    let Op::CallExtern { func, types, .. } = op else {
        unreachable!("`builtin` found the call")
    };
    let inst = |dst, op| Inst {
        dst: Some(dst),
        op,
        span,
    };
    let (finds, args) = match looked_up {
        Key::Val(k) => (Builtin::MapFind, vec![map, k]),
        Key::Part(s, start, end) => (Builtin::SplitFind, vec![map, s, start, end]),
    };
    g.blocks[at].insts.extend([
        inst(
            entry,
            Op::CallExtern {
                func,
                args,
                builtin: Some(finds),
                types,
                borrows: finds.row().reads(),
            },
        ),
        inst(none, Op::Const(Const::Int(0))),
        inst(
            hit,
            Op::Compare {
                kind: INT,
                rel: Rel::Ne,
                a: entry,
                b: none,
            },
        ),
    ]);
    g.blocks[at].end = End::Branch {
        cond: hit,
        then: to(found_at, Vec::new()),
        els: to(after, reads.iter().map(|&(i, _)| from.values[i]).collect()),
    };
    if from.record {
        let record = new_val(&mut g, Kind::Value);
        let insts = &mut g.blocks[found_at].insts;
        insts.push(inst(
            record,
            Op::Borrow {
                holder: map,
                part: Part::Entry(entry),
            },
        ));
        for (&(index, _), &v) in reads.iter().zip(&loaded) {
            let index = index as u16;
            insts.push(inst(v, Op::FieldNumber { record, index }));
        }
    } else {
        let number = |&v: &Val| inst(v, Op::EntryNumber { map, entry });
        g.blocks[found_at].insts.extend(loaded.iter().map(number));
    }
    g.blocks[found_at].end = End::Jump(to(after, loaded));
    // The reads are block parameters now.
    let read = |v: Val| reads.iter().any(|r| r.1 == v) || same.iter().any(|s| s.0 == v);
    let first = |v: &mut Val| {
        if let Some(s) = same.iter().find(|s| s.0 == *v) {
            *v = s.1;
        }
    };
    for (bi, b) in g.blocks.iter_mut().enumerate() {
        if bi != found_at {
            b.insts.retain(|i| match i.op {
                Op::Drop { a } => a != d,
                Op::FieldNumber { .. } | Op::Unbox { .. } => !i.dst.is_some_and(read),
                _ => true,
            });
        }
        for i in &mut b.insts {
            i.op.each_operand_mut(first);
        }
        b.end.each_operand_mut(first);
    }
    Some(g)
}

/// `f` with the `map_set` that defines `d` after a write in place, through the lookup that
/// is number `nth` of those of the same key in the same map.
fn write_entry(body: &Body, d: Val, nth: usize) -> Option<Func> {
    let Body { f, facts, .. } = body;
    let (which, args) = builtin(facts.def(d)?)?;
    let (map, key) = (args[0], Key::of(which, args));
    let &entry = body.finds.get(&(map, key.source(facts)))?.get(nth)?;
    let numbers = numbers(f, facts, *args.last()?)?;
    let (at, _) = place(f, d)?;
    // What only makes the value and the key moves to the side that needs them.
    let mut moved = numbers.made_by.clone();
    let mut unused = None;
    if let Key::Val(k) = key {
        let made_here = match facts.def(k) {
            Some(Op::Box { .. } | Op::Dup { .. }) => true,
            Some(op) => builtin(op).is_some_and(|(b, _)| b == Builtin::SplitField),
            None => false,
        };
        if made_here && facts.uses[k.0 as usize] == 1 {
            moved.push(k);
        } else {
            // The write in place takes no key, so that side gives it up.
            unused = Some(k);
        }
    }

    let mut g = (*f).clone();
    let moved = take_out(&mut g, &moved);
    let written = new_val(&mut g, Kind::Bool);
    let set = new_val(&mut g, Kind::Value);
    let (_, pos) = place(&g, d)?;
    let skip = 1 + usize::from(unused.is_some());
    split(&mut g, at, pos, skip, vec![d]);
    let after = at + skip + 1;
    let mut call = g.blocks[after].insts.remove(0);
    let span = call.span;
    call.dst = Some(set);
    let slow = &mut g.blocks[at + 1];
    slow.insts = moved;
    slow.insts.push(call);
    slow.end = End::Jump(to(after, vec![set]));
    let then = match unused {
        Some(a) => {
            let side = &mut g.blocks[at + 2];
            side.insts.push(Inst {
                dst: None,
                op: Op::Drop { a },
                span,
            });
            side.end = End::Jump(to(after, vec![map]));
            to(at + 2, Vec::new())
        }
        None => to(after, vec![map]),
    };
    g.blocks[at].insts.push(Inst {
        dst: Some(written),
        op: Op::EntrySet {
            map,
            entry,
            values: numbers.values,
            record: numbers.record,
        },
        span,
    });
    g.blocks[at].end = End::Branch {
        cond: written,
        then,
        els: to(at + 1, Vec::new()),
    };
    Some(g)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    /// `t.f` with `body`, which gets a map `m`, a key `k`, and a held row, with its entries
    /// read and written in place, printed; `None` when nothing changed.
    fn lowered(body: &str) -> Option<String> {
        let src = format!(
            "module t

type Row = record {{
  n: I64
  x: F64
}}

type Named = record {{
  n: I64
  name: Text
}}

function f(given: Map<Text, Row>, counts: Map<Text, I64>, names: Map<Text, Named>, k: Text) -> Map<Text, Row> {{
  var m = given
{body}
  return m
}}
"
        );
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src)], 1);
        let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
        lower(f, false).map(|f| f.to_string())
    }

    fn count(form: &str, what: &str) -> usize {
        form.matches(what).count()
    }

    const READ: &str = "  const r = map_get_or(m, k, Row { n: 0, x: 0.5 })\n";
    const WRITE: &str = "  m = map_set(m, k, Row { n: r.n + 1, x: r.x + r.x })\n";

    #[test]
    fn a_total_by_key_is_found_once_and_written_in_place() {
        let form = lowered(&format!("{READ}{WRITE}")).unwrap();
        // The lookup is printed with the name of the function that was called.
        assert_eq!(count(&form, "map_get_or"), 1, "{form}");
        assert_eq!(count(&form, "borrow entry"), 1, "{form}");
        // The one record made is that of the side for a new key and for shared values.
        assert_eq!(count(&form, "entry_set"), 1, "{form}");
        assert_eq!(count(&form, "= record"), 1, "{form}");
    }

    #[test]
    fn a_write_is_not_made_through_a_lookup_that_does_not_hold() {
        for between in [
            // The map changes, with this key or another.
            "  m = map_set(m, \"other\", Row { n: 1, x: 1.0 })\n",
            "  m = map_remove(m, k)\n",
        ] {
            let form = lowered(&format!("{READ}{between}{WRITE}")).unwrap();
            assert_eq!(count(&form, "entry_set"), 0, "{form}");
        }
        // The lookup is made on one of the ways to the write only.
        let form = lowered(
            "  var n = 1
  if k == \"a\" { n = map_get_or(m, k, Row { n: 0, x: 0.5 }).n }
  m = map_set(m, k, Row { n: n, x: 0.5 })",
        )
        .unwrap();
        assert_eq!(count(&form, "entry_set"), 0, "{form}");
        // Another key.
        let form = lowered(&format!("{READ}{}", WRITE.replace("m, k", "m, k + \"b\""))).unwrap();
        assert_eq!(count(&form, "entry_set"), 0, "{form}");
    }

    #[test]
    fn a_value_that_is_not_only_numbers_or_that_is_kept_stays() {
        for body in [
            // A field that is a text.
            "  if map_get_or(names, k, Named { n: 0, name: k }).n > 1 { m = map_empty() }",
            // The record goes to another entry.
            "  m = map_set(m, \"copy\", map_get_or(m, k, Row { n: 0, x: 0.5 }))",
            // A plain number that is read and not written back.
            "  if map_get_or(counts, k, 0) > 1 { m = map_empty() }",
        ] {
            assert_eq!(lowered(body), None, "{body}");
        }
    }

    /// The analysis reads the whole function, so one for each lookup is quadratic work.
    #[test]
    fn a_function_is_analysed_once_for_each_change_that_is_tried() {
        let lookups = "  m = map_remove(m, text_of_int(map_get_or(counts, k, 0)))\n".repeat(200);
        let before = ANALYSED.get();
        assert!(lowered(&lookups).is_none());
        assert_eq!(ANALYSED.get() - before, 1);

        let before = ANALYSED.get();
        assert!(lowered(&format!("{READ}{WRITE}{lookups}")).is_some());
        assert!(ANALYSED.get() - before <= 2 * TRIED);
    }
}

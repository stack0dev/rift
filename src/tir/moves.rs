//! Moves a part out of the list, map, or record that holds it before it is changed and put
//! back, in the private copies of machine code (`native::store::private`) and in the C
//! backend.
//!
//! `g = list_set(g, i, list_set(g[i], j, x))` reads the row `g[i]` as a copy: the list
//! holds the row too, so it has two references, and the inner `list_set` copies all of
//! it. `m = map_set(m, k, list_push(map_get_or(m, k, []), x))` copies the list in the map
//! for each push in the same way, and so does an update of a record in a list with a field
//! that is a list. Here the part is moved out with `ListTakeAt`, `MapTakeAt`, or
//! `TakeField`, which leaves `Unit` in its place, so the instruction that changes it has
//! the one reference and changes it in place.
//!
//! A text is a part too: `xs = list_set(xs, i, xs[i] + t)` moves the text out, so the `+`
//! has its one reference and adds to its end (`Func::drops_next`). A `+` borrows its texts,
//! so the first one is given up right after it.
//!
//! The words below: the *holder* is the list, map, or record; the *put* is the `list_set`,
//! `map_set`, or record update that puts a part in it; the *change* is the instruction
//! before the put that takes the copy of the part that was there. What makes a move right:
//!
//! - The put is for the same index, key, or field, so it fills the place that the take
//!   emptied. It is in the block of the change, so no way leads out between them.
//! - No instruction from the take to the put reads that place (`touches`), and `verify`
//!   refuses a form in which a value borrowed from the holder before the take is read
//!   after it.
//! - Nothing moved the part out before (`emptied`).
//! - Each stop stays where it was. The read of an element stops for an index outside the
//!   list, and it is either the take itself or stays as it is with the take after it. A
//!   stop between the take and the put drops the holder with its `Unit`.
//!
//! The take is the read of the part itself where nothing reads the place after it, and
//! else a second instruction right before the change (`Move::late`), which gives up the
//! copy that the reads used. A place that is read twice in a block, as in
//! `list_set(g[i], j, g[i][j] + 1)`, is read once first (`merge`).
//!
//! A holder that something else holds is copied by the take, as the put would have done,
//! and the part then has two references and is copied too. No step moves.

use super::elements::{DEEPEST_INDEX, same_number};
use super::loops::Facts;
use super::{Func, Inst, Kind, Op, Part, Use, Val};
use crate::vm::Builtin;

/// The most changes of one function that are tried. Each costs a copy and a `verify` of
/// the function.
const TRIED: usize = 32;

/// The most instructions that the tries of one function go over, so that a function of
/// tens of thousands of instructions gets a few.
const WORK: usize = 1 << 17;

/// `f` and its function values with the moves above that `verify` accepts, or `None` when
/// there is none.
pub(crate) fn lower(f: &Func, audited: bool) -> Option<Func> {
    let mut out = lower_one(f, audited);
    for (i, lambda) in f.lambdas.iter().enumerate() {
        if let Some(lambda) = lower_one(lambda, audited) {
            out.get_or_insert_with(|| f.clone()).lambdas[i] = lambda;
        }
    }
    out
}

fn lower_one(f: &Func, audited: bool) -> Option<Func> {
    let size: usize = f.blocks.iter().map(|b| b.insts.len()).sum();
    let tries = (WORK / size.max(1)).clamp(1, TRIED);
    let puts: Vec<(usize, Val)> = (f.blocks.iter().enumerate())
        .flat_map(|(bi, b)| b.insts.iter().map(move |i| (bi, i)))
        .filter(|(_, i)| !places(&i.op).is_empty())
        .filter_map(|(bi, i)| Some((bi, i.dst?)))
        .take(tries * 2)
        .collect();
    if puts.is_empty() {
        return None;
    }
    let mut left = tries;
    let mut accept = |changed: Func| {
        left = left.checked_sub(1)?;
        // The values keep their numbers until the end, so that `puts` stays right.
        let mut compact = changed.clone();
        super::own::compact(&mut compact);
        super::verify(&compact, audited).is_ok().then_some(changed)
    };
    let mut merged = f.clone();
    let mut blocks: Vec<usize> = puts.iter().map(|&(block, _)| block).collect();
    blocks.dedup();
    for bi in blocks {
        while let Some(changed) = merge(&merged, bi).and_then(&mut accept) {
            merged = changed;
        }
    }
    let mut moved = false;
    for (block, put) in puts {
        while let Some(changed) =
            (Move::find(&merged, block, put).map(|m| m.apply(&merged))).and_then(&mut accept)
        {
            merged = changed;
            moved = true;
        }
    }
    moved.then(|| {
        super::own::compact(&mut merged);
        merged
    })
}

/// A place in a list, a map, or a record.
#[derive(Clone, Copy)]
enum Place {
    /// By an index, an `I64`.
    Element(Val),
    /// By a key, an owned value.
    Key(Val),
    Field(u16),
}

impl Place {
    fn is(self, facts: &Facts, other: Place) -> bool {
        match (self, other) {
            (Place::Element(a), Place::Element(b)) => same_number(facts, a, b, DEEPEST_INDEX),
            (Place::Key(a), Place::Key(b)) => same_key(facts, a, b),
            (Place::Field(a), Place::Field(b)) => a == b,
            _ => false,
        }
    }

    /// The instruction that moves the part at the place out of `holder`. `copy` is a copy
    /// of the part, which the take gives back for a key that is not in the map.
    fn take(self, holder: Val, copy: Val) -> Op {
        match self {
            Place::Element(index) => Op::ListTakeAt {
                list: holder,
                index,
            },
            Place::Key(key) => Op::MapTakeAt {
                map: holder,
                key,
                default: copy,
            },
            Place::Field(index) => Op::TakeField {
                record: holder,
                index,
            },
        }
    }
}

/// The holder that `op` puts owned values in, with their places, when it is a put.
fn places(op: &Op) -> Vec<(Val, Place)> {
    match op {
        &Op::ListSet { list, index, .. } => vec![(list, Place::Element(index))],
        Op::CallExtern {
            builtin: Some(Builtin::MapSet),
            args,
            ..
        } => vec![(args[0], Place::Key(args[1]))],
        Op::UpdateRecord {
            base, positions, ..
        } => (positions.iter())
            .map(|&p| (*base, Place::Field(p)))
            .collect(),
        _ => Vec::new(),
    }
}

/// The holder and the place that `v` is a copy of, or is borrowed from.
fn copied(facts: &Facts, v: Val) -> Option<(Val, Place)> {
    match facts.def(v)? {
        &Op::Index { list, index } => Some((list, Place::Element(index))),
        &Op::Field { record, index } => Some((record, Place::Field(index))),
        // Only a `+` that is a change reads one of these (`grown`).
        &Op::Borrow {
            holder,
            part: Part::Element(index),
        } => Some((holder, Place::Element(index))),
        &Op::Borrow {
            holder,
            part: Part::Field(index),
        } => Some((holder, Place::Field(index))),
        Op::CallExtern {
            builtin: Some(Builtin::MapGetOr),
            args,
            ..
        } => Some((args[0], Place::Key(args[1]))),
        // The value of the `Some` that a `map_get` gave.
        &Op::Payload { a, .. } => match facts.def(a)? {
            Op::CallExtern {
                builtin: Some(Builtin::MapGet),
                args,
                ..
            } => Some((args[0], Place::Key(args[1]))),
            _ => None,
        },
        _ => None,
    }
}

/// Whether `op` is a change: it may write what it takes. The passes `elements` and
/// `entries` write the numbers of a record in place, from the forms that lowering makes.
fn changes(f: &Func, op: &Op) -> bool {
    match op {
        Op::Drop { .. } | Op::Unbox { .. } => false,
        Op::UpdateRecord { values, .. } => values.iter().any(|&v| f.kind(v) == Kind::Value),
        _ => true,
    }
}

/// The values that `op` takes.
fn taken(op: &Op) -> Vec<Val> {
    (op.operands().into_iter())
        .filter(|&(_, how)| how == Use::Take)
        .map(|(v, _)| v)
        .collect()
}

/// The first text of the `+` that is instruction `at` of block `block`, when nothing reads
/// the text after it but the `Drop` that gives it up, or it is borrowed.
fn grown(f: &Func, facts: &Facts, block: usize, at: usize) -> Option<Val> {
    let Op::Concat { a, .. } = f.blocks[block].insts[at].op else {
        return None;
    };
    (is_borrow(facts, a) || f.drops_next(block, at, a)).then_some(a)
}

fn is_borrow(facts: &Facts, v: Val) -> bool {
    matches!(facts.def(v), Some(Op::Borrow { .. }))
}

/// Whether `op` may read or write `place` of `holder`.
fn touches(op: &Op, holder: Val, place: Place) -> bool {
    let index = match op {
        Op::Field { index, .. }
        | Op::FieldNumber { index, .. }
        | Op::TakeField { index, .. }
        | Op::Borrow {
            part: Part::Field(index),
            ..
        } => Some(*index),
        _ => None,
    };
    if let (Some(index), Place::Field(p)) = (index, place)
        && index != p
    {
        return false;
    }
    op.operands().iter().any(|&(v, _)| v == holder)
}

/// Whether an instruction of `f` may move the part at `place` out of `holder` already, as
/// lowering does with a `TakeField` at the last read of a field that an update writes. The
/// place then holds `Unit`, which `verify` does not see.
fn emptied(f: &Func, holder: Val, place: Place) -> bool {
    (f.blocks.iter().flat_map(|b| &b.insts))
        .any(|i| touches(&i.op, holder, place) && i.op.operands().contains(&(holder, Use::Write)))
}

/// A copy of a part that is changed and put back.
struct Move {
    block: usize,
    /// The copy.
    copy: Val,
    holder: Val,
    /// The place, by the operands of the put.
    place: Place,
    /// The number of the change in `block`.
    change: usize,
    /// Whether the take is written before the change. Else the read of the part is the
    /// take.
    late: bool,
    /// Whether the change only borrows the part, which is given up after it.
    lent: Lent,
}

/// How a change has the part.
#[derive(Clone, Copy, PartialEq)]
enum Lent {
    /// It takes the copy.
    No,
    /// It is a `+`, and a `Drop` after it gives the copy up.
    Dropped,
    /// It is a `+`, and the copy is borrowed from the holder.
    Borrowed,
}

impl Move {
    /// A move that ends at `put`, the result of an instruction of block `block`.
    fn find(f: &Func, block: usize, put: Val) -> Option<Move> {
        let facts = Facts::collect(f);
        let insts = &f.blocks[block].insts;
        let end = insts.iter().position(|i| i.dst == Some(put))?;
        let at = |v: Val| insts.iter().position(|i| i.dst == Some(v));
        for (holder, place) in places(&insts[end].op) {
            if emptied(f, holder, place) {
                continue;
            }
            // After the last instruction before the put that needs the part.
            let free = (insts[..end].iter())
                .rposition(|i| touches(&i.op, holder, place))
                .map_or(0, |k| k + 1);
            for (change, inst) in insts[..end].iter().enumerate() {
                if !changes(f, &inst.op) {
                    continue;
                }
                let grown = grown(f, &facts, block, change);
                let copy = taken(&inst.op).into_iter().chain(grown).find(|&v| {
                    copied(&facts, v).is_some_and(|(h, p)| h == holder && p.is(&facts, place))
                });
                let Some(copy) = copy else {
                    continue;
                };
                let lent = match grown {
                    None => Lent::No,
                    Some(_) if is_borrow(&facts, copy) => Lent::Borrowed,
                    Some(_) => Lent::Dropped,
                };
                // What else reads a borrowed part needs it where it is.
                let is_read = !matches!(facts.def(copy), Some(Op::Payload { .. }))
                    && (lent != Lent::Borrowed || facts.uses[copy.0 as usize] == 1);
                let late = !(is_read && at(copy).is_some_and(|read| read + 1 >= free));
                if late && free > change {
                    continue;
                }
                return Some(Move {
                    block,
                    copy,
                    holder,
                    place,
                    change,
                    late,
                    lent,
                });
            }
        }
        None
    }

    fn apply(&self, f: &Func) -> Func {
        let mut out = f.clone();
        let part = if self.late {
            out.kinds.push(Kind::Value);
            Val(out.kinds.len() as u32 - 1)
        } else {
            self.copy
        };
        let insts = &mut out.blocks[self.block].insts;
        let span = insts[self.change].span;
        let give_up = |a| Inst {
            dst: None,
            op: Op::Drop { a },
            span,
        };
        if self.lent == Lent::Borrowed {
            insts.insert(self.change + 1, give_up(part));
        }
        if !self.late {
            let read = (insts.iter_mut())
                .find(|i| i.dst == Some(self.copy))
                .expect("`find` found the read");
            // By the operands of the read, which are known there.
            let facts = Facts::collect(f);
            let (holder, place) = copied(&facts, self.copy).expect("`find` found the place");
            let default = match &read.op {
                Op::CallExtern { args, .. } => args[2],
                _ => self.copy,
            };
            read.op = place.take(holder, default);
            return out;
        }
        // The change reads the part, and so does the `Drop` after a `+`.
        for i in &mut insts[self.change..] {
            i.op.each_operand_mut(|v| {
                if *v == self.copy {
                    *v = part;
                }
            });
            if self.lent != Lent::Dropped || matches!(i.op, Op::Drop { a } if a == part) {
                break;
            }
        }
        let take = Inst {
            dst: Some(part),
            op: self.place.take(self.holder, self.copy),
            span,
        };
        // `MapTakeAt` takes the copy as its default, so it gives it up itself.
        let owned = self.lent != Lent::Borrowed && !matches!(self.place, Place::Key(_));
        let before = owned.then(|| give_up(self.copy)).into_iter().chain([take]);
        insts.splice(self.change..self.change, before);
        out
    }
}

/// `f` with one read less of a place that block `bi` reads twice, first as a copy that a
/// change takes, and then to read it: the second read uses the copy. Lowering writes the
/// last read of a field as a `TakeField`, which goes too, so that the field is not empty.
fn merge(f: &Func, bi: usize) -> Option<Func> {
    let insts = &f.blocks[bi].insts;
    let facts = Facts::collect(f);
    for (first, inst) in insts.iter().enumerate() {
        let (copy, holder, place) = match (inst.dst, &inst.op) {
            (Some(copy), &Op::Index { list, index }) => (copy, list, Place::Element(index)),
            (Some(copy), &Op::Field { record, index }) => (copy, record, Place::Field(index)),
            _ => continue,
        };
        let changed = |i: &Inst| changes(f, &i.op) && taken(&i.op).contains(&copy);
        if !insts[first + 1..].iter().any(changed) {
            continue;
        }
        for (k, later) in insts.iter().enumerate().skip(first + 1) {
            if !touches(&later.op, holder, place) {
                continue;
            }
            let read = match later.op {
                Op::Borrow {
                    part: Part::Element(index),
                    ..
                } => Place::Element(index),
                Op::Borrow {
                    part: Part::Field(index),
                    ..
                }
                | Op::TakeField { index, .. } => Place::Field(index),
                _ => continue,
            };
            if !read.is(&facts, place) {
                continue;
            }
            let again = later.dst?;
            // Two instructions that keep the part need two references.
            let keeps =
                |i: &Inst| !matches!(i.op, Op::Drop { .. }) && taken(&i.op).contains(&again);
            if f.blocks.iter().flat_map(|b| &b.insts).any(keeps) {
                continue;
            }
            let mut out = f.clone();
            out.blocks[bi].insts.remove(k);
            for b in &mut out.blocks {
                b.insts
                    .retain(|i| !matches!(i.op, Op::Drop { a } if a == again));
                for i in &mut b.insts {
                    i.op.each_operand_mut(|v| {
                        if *v == again {
                            *v = copy;
                        }
                    });
                }
                b.end.each_operand_mut(|v| {
                    if *v == again {
                        *v = copy;
                    }
                });
            }
            return Some(out);
        }
    }
    None
}

/// Whether `a` and `b`, the keys of a read of a map and of a `map_set`, are one key.
fn same_key(facts: &Facts, a: Val, b: Val) -> bool {
    let origin = |mut v: Val| {
        while let Some(&Op::Dup { a }) = facts.def(v) {
            v = a;
        }
        v
    };
    let (a, b) = (origin(a), origin(b));
    if a == b {
        return true;
    }
    match (facts.def(a), facts.def(b)) {
        (Some(&Op::Box { a }), Some(&Op::Box { a: b })) => same_number(facts, a, b, DEEPEST_INDEX),
        (Some(Op::ConstValue(a)), Some(Op::ConstValue(b))) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::lower;
    use crate::store::Workspace;

    /// `body` in a function over a list `g`, a map `m`, and a record `s`, as the private
    /// copy that this pass makes, or `None` when it changes nothing.
    fn lowered(body: &str) -> Option<String> {
        let src = format!(
            "module t

type S = record {{
  xs: List<I64>
  g: List<List<I64>>
  n: I64
  name: Text
}}

function print_all(ts: List<Text>) -> Unit {{ }}

function f(g: List<List<I64>>, m: Map<Text, List<I64>>, s: S, ts: List<Text>, names: Map<Text, Text>, i: I64, k: Text) -> List<List<I64>> {{
{body}
}}
"
        );
        let (mut ws, _) = Workspace::build(vec![("t.rift".into(), src)], 1);
        ws.no_audit_of_proofs();
        let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
        lower(f, false).map(|f| f.to_string())
    }

    /// Checks that `body` has the takes `takes`, in order, and copies no part.
    fn moves(body: &str, takes: &[&str]) {
        let form = lowered(body).unwrap_or_else(|| panic!("no move in {body}"));
        let names = ["list_take_at ", "map_take_at ", "take_field "];
        let found: Vec<&str> = (form.lines())
            .filter_map(|l| names.into_iter().find(|n| l.contains(n)))
            .map(str::trim)
            .collect();
        assert_eq!(found, takes, "{form}");
        assert!(!form.contains("= index "), "{form}");
    }

    #[test]
    fn a_part_that_is_changed_and_put_back_is_moved_out() {
        let list = &["list_take_at"];
        moves(
            "return list_set<List<I64>>(g, i, list_push<I64>(g[i], 1))",
            list,
        );
        moves(
            "return list_set<List<I64>>(g, i + 1, list_push<I64>(g[i + 1], 1))",
            list,
        );
        // The place is read again for the new value.
        moves(
            "return list_set<List<I64>>(g, i, list_set<I64>(g[i], 0, g[i][1] + 1))",
            list,
        );
        moves(
            "const h = map_set<Text, List<I64>>(m, k, list_push<I64>(map_get_or<Text, List<I64>>(m, k, []), i))
  return map_values<Text, List<I64>>(h)",
            &["map_take_at"],
        );
        moves(
            "match map_get<Text, List<I64>>(m, k) {
    Some(xs) => { return map_values<Text, List<I64>>(map_set<Text, List<I64>>(m, k, list_push<I64>(xs, i))) }
    None => { return g }
  }",
            &["map_take_at"],
        );
        // A text that a `+` adds to.
        let text = "map_values<Text, List<I64>>(m)";
        moves(
            &format!(
                "const t = list_set<Text>(ts, i, ts[i] + k + k)\n  print_all(t)\n  return {text}"
            ),
            list,
        );
        moves(
            &format!(
                "const t = map_set<Text, Text>(names, k, map_get_or<Text, Text>(names, k, k) + k)\n  print_all(map_values<Text, Text>(t))\n  return {text}"
            ),
            &["map_take_at"],
        );
        moves(
            &format!(
                "const t = S {{ ..s, name: s.name + k }}\n  print_all([t.name])\n  return {text}"
            ),
            &["take_field"],
        );
        // The map is read after the text, so the take comes right before the `+`.
        moves(
            &format!(
                "const old = map_get_or<Text, Text>(names, k, k)\n  const n = list_length<Text>(map_values<Text, Text>(names))\n  const t = map_set<Text, Text>(names, k, old + text_of_int(n))\n  print_all(map_values<Text, Text>(t))\n  return {text}"
            ),
            &["map_take_at"],
        );
        // The text is read again for what is added.
        moves(
            &format!(
                "const t = list_set<Text>(ts, i, ts[i] + text_of_int(text_length(ts[i])))\n  print_all(t)\n  return {text}"
            ),
            list,
        );
        // A row of a list in a field: both are moved out.
        moves(
            "const t = S { ..s, g: list_set<List<I64>>(s.g, i, list_push<I64>(s.g[i], s.n)) }
  return t.g",
            &["take_field", "list_take_at"],
        );
    }

    #[test]
    fn a_part_that_the_put_does_not_replace_or_that_is_read_later_stays() {
        for body in [
            // Another element, and one that may be another.
            "return list_set<List<I64>>(g, 0, list_push<I64>(g[1], 1))",
            "return list_set<List<I64>>(g, i, list_push<I64>(g[i + 1], 1))",
            // Another list.
            "return list_set<List<I64>>(s.g, i, list_push<I64>(g[i], 1))",
            // The change and the put have a read of the list between them.
            "const row = list_push<I64>(g[i], 1)
  const n = list_length<I64>(g[i])
  return list_set<List<I64>>(g, i, list_push<I64>(row, n))",
            // The text is the second one of the `+`, or is another element's.
            "const t = list_set<Text>(ts, i, k + ts[i])\n  print_all(t)\n  return g",
            "const t = list_set<Text>(ts, i, ts[i + 1] + k)\n  print_all(t)\n  return g",
            // The element is only read.
            "return list_set<List<I64>>(g, i, [g[i][0]])",
        ] {
            let form = lowered(body);
            assert_eq!(form, None, "{body}\n{}", form.as_deref().unwrap_or(""));
        }
    }
}

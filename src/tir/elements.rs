//! Updates the numbers of a record inside a list where they are, in the private copies of
//! machine code (`native::store::private`) and in the C backend.
//!
//! `list_update(xs, i, fn(p) -> P { return P { ..p, n: p.n + 1 } })` moves the record out
//! of the list to the frame, changes it there, and moves it back, and
//! `list_set(xs, i, P { ..xs[i], n: 1 })` copies the record, since the list holds it too.
//! The next pass of a loop then reads the record's address through four stores. Here the
//! reads of the record borrow it from the list, and one `Op::ElementUpdate` writes the
//! numbers into its fields.
//!
//! The change is made where the record is only read and then updated with numbers, and
//! every path to the instruction that puts it back comes through that update. The body of
//! the callback is in blocks of its own (`Lowerer::inline`), so the record may be passed
//! to a block that one jump enters. No step moves, and only the read of the element can
//! stop the program, at its place. The change is proposed and `verify` decides: it
//! accepts a borrowed element only where nothing can have written the list since.

use super::loops::Facts;
use super::{Func, Kind, Op, Part, Val};

/// The most updates of one function that are tried. Each costs a copy and a `verify` of
/// the function.
const TRIED: usize = 16;

/// `f` and its function values with the updates above that `verify` accepts, or `None`
/// when there is none.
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
    let mut best: Option<Func> = None;
    let puts = (f.blocks.iter().flat_map(|b| &b.insts))
        .filter(|i| matches!(i.op, Op::ListPutAt { .. } | Op::ListSet { .. }))
        .filter_map(|i| i.dst);
    let mut left = TRIED;
    for put in puts {
        let now = best.as_ref().unwrap_or(f);
        let Some(changed) = Update::find(now, put).map(|u| u.apply(now)) else {
            continue;
        };
        // The values keep their numbers until the end, so that `puts` stays right.
        let mut compact = changed.clone();
        super::own::compact(&mut compact);
        if super::verify(&compact, audited).is_ok() {
            best = Some(changed);
        }
        left -= 1;
        if left == 0 {
            break;
        }
    }
    let mut best = best?;
    super::own::compact(&mut best);
    Some(best)
}

/// The most operations one inside another in an index that is written twice.
pub(super) const DEEPEST_INDEX: usize = 4;

/// Whether `a` and `b`, the index of a read and that of the write it reaches, are one
/// number: one value, equal constants, or the same arithmetic on such numbers, as in
/// `list_set(xs, i + 1, P { ..xs[i + 1], n: 0 })`.
///
/// The same arithmetic on one value `x` is one number though a loop defines `x` again:
/// `x` comes before the read on every path, and the read before the write, so a path
/// that defined `x` again after the read would reach the write without a read.
pub(super) fn same_number(facts: &Facts, a: Val, b: Val, deepest: usize) -> bool {
    if a == b {
        return true;
    }
    match (facts.def(a), facts.def(b)) {
        (Some(Op::Const(a)), Some(Op::Const(b))) => a == b,
        (
            Some(&Op::IntArith { kind, op, a, b, .. }),
            Some(&Op::IntArith {
                kind: other_kind,
                op: other_op,
                a: c,
                b: d,
                ..
            }),
        ) => {
            deepest > 0
                && (kind, op) == (other_kind, other_op)
                && same_number(facts, a, c, deepest - 1)
                && same_number(facts, b, d, deepest - 1)
        }
        _ => false,
    }
}

/// An update of an element, by the values that its instructions define.
struct Update {
    /// The element: the result of a `ListTakeAt`, an `Index`, or a `Borrow`.
    element: Val,
    /// The `Dup` of the element that the update takes, when something else reads the
    /// element after it.
    copy: Option<Val>,
    /// The result of the `UpdateRecord`.
    record: Val,
    /// The block parameters that the record is passed on as, by block and place.
    passed: Vec<(usize, usize)>,
    /// The result of the `ListPutAt` or the `ListSet`.
    put: Val,
}

impl Update {
    /// The update that `put`, the result of a `ListPutAt` or a `ListSet`, ends.
    fn find(f: &Func, put: Val) -> Option<Update> {
        let facts = Facts::collect(f);
        let (list, index, mut record) = match *facts.def(put)? {
            Op::ListPutAt { list, index, value } | Op::ListSet { list, index, value } => {
                (list, index, value)
            }
            _ => return None,
        };
        if f.kind(record) != Kind::Value {
            return None;
        }
        let once = |v: Val| facts.uses[v.0 as usize] == 1;
        let mut passed = Vec::new();
        while once(record) && facts.def(record).is_none() {
            let place = (f.blocks.iter().enumerate())
                .find_map(|(bi, b)| Some((bi, b.params.iter().position(|&p| p == record)?)))?;
            let &[(_, target)] = facts.incoming[place.0].as_slice() else {
                return None;
            };
            passed.push(place);
            record = target.args[place.1];
        }
        let Op::UpdateRecord { base, values, .. } = facts.def(record)? else {
            return None;
        };
        if !once(record) || values.iter().any(|&v| f.kind(v) == Kind::Value) {
            return None;
        }
        let (element, copy) = match *facts.def(*base)? {
            Op::Dup { a } if once(*base) => (a, Some(*base)),
            _ => (*base, None),
        };
        let (from, at) = match *facts.def(element)? {
            Op::ListTakeAt { list, index }
            | Op::Index { list, index }
            | Op::Borrow {
                holder: list,
                part: Part::Element(index),
            } => (list, index),
            _ => return None,
        };
        (from == list && same_number(&facts, at, index, DEEPEST_INDEX)).then_some(Update {
            element,
            copy,
            record,
            passed,
            put,
        })
    }

    fn apply(&self, f: &Func) -> Func {
        let mut out = f.clone();
        for &(block, place) in &self.passed {
            out.blocks[block].params.remove(place);
            for b in &mut out.blocks {
                b.end.each_target_mut(|t| {
                    if t.block.0 as usize == block {
                        t.args.remove(place);
                    }
                });
            }
        }
        let mut update = None;
        for b in &mut out.blocks {
            // The list holds the element now, so nothing copies it or gives it up.
            b.insts.retain_mut(|inst| {
                if inst.dst == Some(self.record) {
                    let op = std::mem::replace(&mut inst.op, Op::Step);
                    if let Op::UpdateRecord {
                        values, positions, ..
                    } = op
                    {
                        update = Some((values, positions));
                    }
                    return false;
                }
                let copies = self.copy.is_some() && inst.dst == self.copy;
                !copies && !matches!(inst.op, Op::Drop { a } if a == self.element)
            });
        }
        let (values, positions) = update.expect("`find` found the update");
        let insts = out.blocks.iter_mut().flat_map(|b| &mut b.insts);
        for inst in insts {
            if inst.dst == Some(self.element) {
                if let Op::ListTakeAt { list, index } | Op::Index { list, index } = inst.op {
                    let part = Part::Element(index);
                    inst.op = Op::Borrow { holder: list, part };
                }
            } else if inst.dst == Some(self.put)
                && let Op::ListPutAt { list, index, .. } | Op::ListSet { list, index, .. } = inst.op
            {
                inst.op = Op::ElementUpdate {
                    list,
                    index,
                    values: values.clone(),
                    positions: positions.clone(),
                };
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    /// `body` in a function over a list `ps` and an index `i`, as the private copy that
    /// this pass makes, or `None` when it changes nothing.
    fn lowered(body: &str) -> Option<String> {
        let src = format!(
            "module t

type P = record {{
  x: F64
  n: I64
  name: Text
}}

function keep(p: P) -> List<P> {{ return [p] }}

function f(ps: List<P>, i: I64, c: Bool) -> List<P> {{
{body}
}}
"
        );
        let (mut ws, _) = Workspace::build(vec![("t.rift".into(), src)], 1);
        // An audited workspace puts no body in place.
        ws.no_audit_of_proofs();
        let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
        lower(f, false).map(|f| f.to_string())
    }

    /// Whether `body` is found to be `n` updates in place, which leave no copy.
    fn updates(body: &str, n: usize) {
        let form = lowered(body).unwrap_or_else(|| panic!("no update in {body}"));
        assert_eq!(form.matches("= list_update ").count(), n, "{form}");
        assert_eq!(form.matches("borrow").count(), n, "{form}");
        for gone in ["take", "= update", "dup", "drop"] {
            assert!(!form.contains(gone), "{gone} in {form}");
        }
    }

    #[test]
    fn an_update_of_the_numbers_of_an_element_writes_them_in_the_list() {
        updates(
            "return list_update<P>(ps, i, fn(p: P) -> P { return P { ..p, x: p.x + 1.0, n: p.n * 2 } })",
            1,
        );
        updates("return list_set<P>(ps, i, P { ..ps[i], n: 4 })", 1);
        updates("return list_set<P>(ps, 1, P { ..ps[1], n: 4 })", 1);
        updates(
            "return list_set<P>(ps, i * 2 + 1, P { ..ps[i * 2 + 1], n: 4 })",
            1,
        );
        updates(
            "const p = ps[i]
  const qs = list_set<P>(ps, i, P { ..p, n: p.n + 1 })
  return list_update<P>(qs, 0, fn(q: P) -> P { return P { ..q, x: q.x * 2.0 } })",
            2,
        );
    }

    #[test]
    fn an_element_that_goes_elsewhere_or_gets_an_owned_value_is_not_changed_in_the_list() {
        for body in [
            // A field that is not a number.
            "return list_update<P>(ps, i, fn(p: P) -> P { return P { ..p, name: p.name + \"!\" } })",
            // Another element, and an index that may be another.
            "return list_set<P>(ps, i, P { ..ps[i + 1], n: 4 })",
            "return list_set<P>(ps, 1, P { ..ps[2], n: 4 })",
            "return list_set<P>(ps, i * 2 + 1, P { ..ps[i * 2 + 2], n: 4 })",
            "return list_set<P>(ps, i - 1, P { ..ps[1 - i], n: 4 })",
            "return list_set<P>(ps, i - 1, P { ..ps[i + 1], n: 4 })",
            // Another list.
            "const other = keep(ps[0])\n  return list_set<P>(other, i, P { ..ps[i], n: 4 })",
            // The old element, or the new one, is kept too.
            "const p = ps[i]\n  const qs = list_set<P>(ps, i, P { ..p, n: 4 })\n  return list_push<P>(qs, p)",
            "const p = P { ..ps[i], n: 4 }\n  const qs = list_set<P>(ps, i, p)\n  return list_push<P>(qs, p)",
            // One way returns the element as it was.
            "return list_update<P>(ps, i, fn(p: P) -> P { if p.n > 3 { return p }\n return P { ..p, n: 0 } })",
        ] {
            let form = lowered(body);
            assert_eq!(form, None, "{body}\n{}", form.as_deref().unwrap_or(""));
        }
    }
}

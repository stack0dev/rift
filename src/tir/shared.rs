//! Reads of shared values without a reference, in the private copies of machine code
//! (`native::store::private`). A reference count is one word that every task that uses the
//! value writes, so tasks that read one value slow each other down.
//!
//! Every pass here proposes a borrow and `verify` decides: it accepts a borrowed value only
//! where its root is held and not written until the last use. The typed form that the
//! typed interpreter runs is not changed.

use super::loops::Facts;
use super::{Const, Func, Inst, Kind, Op, Part, Val};
use crate::check::IntKind;
use crate::compile::Rel;
use crate::vm::Builtin;
use std::collections::HashMap;

/// The most proposals of one function that are tried one at a time. Past it, a function
/// where some proposal fails keeps its copies.
const TRIED: usize = 16;

/// An instruction: its block and its index there.
type At = (usize, usize);

/// A borrow to try: the instructions to write in place of some of the function's.
type Proposal = Vec<(At, Vec<Inst>)>;

/// `f` and its function values with the borrows below that `verify` accepts, or `None`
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
    // A function value read from an `Option` is a borrow of its payload after the first
    // pass, which the second needs.
    let called = lend_calls(f, audited);
    let read = read_entries(called.as_ref().unwrap_or(f), audited);
    read.or(called)
}

fn insts(f: &Func) -> impl Iterator<Item = (At, &Inst)> {
    f.blocks
        .iter()
        .enumerate()
        .flat_map(|(bi, b)| b.insts.iter().enumerate().map(move |(ii, i)| ((bi, ii), i)))
}

/// Lets calls of function values read them where they are held. Lowering copies a function
/// value for each call that is not its last use, and for a call of one in a field.
fn lend_calls(f: &Func, audited: bool) -> Option<Func> {
    if !insts(f).any(|(_, i)| matches!(i.op, Op::CallValue { .. })) {
        return None;
    }
    let facts = Facts::collect(f);
    let mut made: HashMap<Val, (At, &Inst)> = HashMap::new();
    for (at, inst) in insts(f) {
        if let Some(d) = inst.dst {
            made.insert(d, (at, inst));
        }
    }
    let mut proposals = Vec::new();
    for (at, inst) in insts(f) {
        let Op::CallValue {
            f: v,
            args,
            lent: false,
        } = &inst.op
        else {
            continue;
        };
        let Some(&(from, source)) = made.get(v).filter(|_| facts.uses[v.0 as usize] == 1) else {
            continue;
        };
        let borrow = |holder, part| {
            vec![Inst {
                op: Op::Borrow { holder, part },
                ..source.clone()
            }]
        };
        let (callee, source) = match source.op {
            Op::Dup { a } => (a, Vec::new()),
            Op::Field { record, index } => (*v, borrow(record, Part::Field(index))),
            Op::Payload { a, index } => (*v, borrow(a, Part::Payload(index))),
            Op::Index { list, index } => (*v, borrow(list, Part::Element(index))),
            _ => continue,
        };
        let call = Inst {
            op: Op::CallValue {
                f: callee,
                args: args.clone(),
                lent: true,
            },
            ..inst.clone()
        };
        proposals.push(vec![(from, source), (at, vec![call])]);
    }
    accepted(f, &proposals, audited)
}

/// Reads the value that a `map_get` found in the map's entry. `map_get` makes an `Option`
/// that holds a copy of the value. Where the function only tests which case it is and
/// borrows its value, `Builtin::MapFind` gives the entry's address, or 0, and
/// `Part::Entry` borrows the value from there.
fn read_entries(f: &Func, audited: bool) -> Option<Func> {
    let get = |i: &Inst| match &i.op {
        Op::CallExtern {
            builtin: Some(Builtin::MapGet),
            ..
        } => i.dst,
        _ => None,
    };
    let mut uses: HashMap<Val, Vec<(At, &Inst)>> =
        (insts(f).filter_map(|(_, i)| Some((get(i)?, Vec::new())))).collect();
    if uses.is_empty() {
        return None;
    }
    for (at, inst) in insts(f) {
        inst.op.each_operand(|v, _| {
            if let Some(uses) = uses.get_mut(&v) {
                uses.push((at, inst));
            }
        });
    }
    for b in &f.blocks {
        b.end.each_operand(|v, _| {
            uses.remove(&v);
        });
    }
    let mut wide = f.clone();
    let mut new = |kind| {
        wide.kinds.push(kind);
        Val(wide.kinds.len() as u32 - 1)
    };
    let int = Kind::Int(IntKind::I64);
    let mut proposals = Vec::new();
    for (at, inst) in insts(f) {
        let Some(uses) = get(inst).and_then(|v| uses.get(&v)) else {
            continue;
        };
        let Op::CallExtern {
            func, args, types, ..
        } = &inst.op
        else {
            unreachable!("`map_get` is a built-in")
        };
        let (entry, none) = (new(int), new(int));
        let find = Inst {
            dst: Some(entry),
            op: Op::CallExtern {
                func: *func,
                args: args.clone(),
                builtin: Some(Builtin::MapFind),
                types: types.clone(),
                borrows: Builtin::MapFind.row().reads(),
            },
            span: inst.span,
        };
        let zero = Inst {
            dst: Some(none),
            op: Op::Const(Const::Int(0)),
            span: inst.span,
        };
        let mut proposal = vec![(at, vec![find, zero])];
        let read = uses.iter().all(|&(at, inst)| {
            let op = match inst.op {
                Op::TagIs { tag, .. } => Op::Compare {
                    kind: int,
                    rel: if tag == 0 { Rel::Ne } else { Rel::Eq },
                    a: entry,
                    b: none,
                },
                Op::Borrow {
                    part: Part::Payload(_),
                    ..
                } => Op::Borrow {
                    holder: args[0],
                    part: Part::Entry(entry),
                },
                Op::Drop { .. } => {
                    proposal.push((at, Vec::new()));
                    return true;
                }
                _ => return false,
            };
            proposal.push((at, vec![Inst { op, ..inst.clone() }]));
            true
        });
        if read {
            proposals.push(proposal);
        }
    }
    accepted(&wide, &proposals, audited)
}

/// `f` with each of `proposals` made that `verify` accepts: all of them, or else each that
/// it accepts beside the ones before it. No two of them write the same instruction.
fn accepted(f: &Func, proposals: &[Proposal], audited: bool) -> Option<Func> {
    if proposals.is_empty() {
        return None;
    }
    let made = |chosen: &[&Proposal]| {
        let edits: HashMap<At, &[Inst]> = (chosen.iter().flat_map(|p| p.iter()))
            .map(|(at, insts)| (*at, &insts[..]))
            .collect();
        let mut out = f.clone();
        for (bi, b) in out.blocks.iter_mut().enumerate() {
            let old = std::mem::take(&mut b.insts);
            for (ii, inst) in old.into_iter().enumerate() {
                match edits.get(&(bi, ii)) {
                    Some(insts) => b.insts.extend_from_slice(insts),
                    None => b.insts.push(inst),
                }
            }
        }
        super::own::compact(&mut out);
        super::verify(&out, audited).is_ok().then_some(out)
    };
    let all: Vec<&Proposal> = proposals.iter().collect();
    if let Some(out) = made(&all) {
        return Some(out);
    }
    if proposals.len() > TRIED {
        return None;
    }
    let (mut kept, mut best) = (Vec::new(), None);
    for p in proposals {
        kept.push(p);
        match made(&kept) {
            Some(out) => best = Some(out),
            None => {
                kept.pop();
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    /// The private copy of `t.f` in `src`, printed, or `None` where it keeps every copy.
    fn lowered(src: &str) -> Option<String> {
        let src = format!(
            "module t\n\ntype Row = record {{\n  n: I64\n  name: Text\n}}\n\ntype D = record {{\n  f: fn(I64) -> I64\n}}\n\n{src}\n"
        );
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src)], 1);
        let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
        lower(f, false).map(|f| f.to_string())
    }

    fn count(form: &str, what: &str) -> usize {
        form.matches(what).count()
    }

    #[test]
    fn a_match_on_map_get_borrows_the_entry_and_makes_no_option() {
        let form = lowered(
            "function f(m: Map<Text, Row>) -> I64 {
  match map_get<Text, Row>(m, \"k\") {
    Some(r) => { return r.n }
    None => { return 0 }
  }
}",
        )
        .unwrap();
        assert_eq!(count(&form, "map_get"), 1, "{form}");
        assert_eq!(count(&form, "borrow entry v0"), 1, "{form}");
        assert_eq!(
            count(&form, "tag_is") + count(&form, "payload"),
            0,
            "{form}"
        );
    }

    #[test]
    fn a_value_that_is_kept_or_whose_map_changes_first_keeps_its_option() {
        for src in [
            // Kept: the value is returned.
            "function f(m: Map<Text, Text>) -> Text {
  return match map_get<Text, Text>(m, \"k\") { Some(t) => t  None => \"\" }
}",
            // The map changes before the value is read.
            "function f(k: Text) -> I64 {
  var m = map_set<Text, Row>(map_empty<Text, Row>(), \"a\", Row { n: 1, name: k })
  const x = map_get<Text, Row>(m, k)
  m = map_set<Text, Row>(m, \"b\", Row { n: 2, name: k })
  const n = match x { Some(r) => r.n  None => 0 }
  return n + map_size<Text, Row>(m)
}",
            // The update moves the value out of its entry before the function reads it. The
            // map stays in its place, so only the address says that the entry changed.
            "function f(k: Text, r: Row) -> I64 {
  var m = map_set<Text, Row>(map_empty<Text, Row>(), k, r)
  const x = map_get<Text, Row>(m, k)
  m = map_update<Text, Row>(m, k, r, fn(old: Row) -> Row {
    const n = match x { Some(q) => q.n  None => 0 }
    return Row { ..old, n: n + 1 }
  })
  return map_size<Text, Row>(m)
}",
        ] {
            assert_eq!(lowered(src), None, "{src}");
        }
    }

    #[test]
    fn one_borrow_that_does_not_hold_leaves_the_others() {
        let form = lowered(
            "function f(k: Text, held: Map<Text, Row>) -> I64 {
  var m = map_set<Text, Row>(held, \"a\", Row { n: 1, name: k })
  const x = map_get<Text, Row>(m, k)
  m = map_set<Text, Row>(m, \"b\", Row { n: 2, name: k })
  const n = match x { Some(r) => r.n  None => 0 }
  const o = match map_get<Text, Row>(m, k) { Some(r) => r.n  None => 0 }
  return n + o + map_size<Text, Row>(m)
}",
        )
        .unwrap();
        assert_eq!(count(&form, "map_get"), 2, "{form}");
        assert_eq!(count(&form, "borrow entry"), 1, "{form}");
        assert_eq!(count(&form, "borrow payload"), 1, "{form}");
    }

    #[test]
    fn a_function_value_that_something_holds_is_lent_and_a_last_use_is_taken() {
        let field = lowered("function f(d: D) -> I64 { return d.f(1) }").unwrap();
        assert_eq!(count(&field, "borrow field v0, 0"), 1, "{field}");
        assert_eq!(count(&field, "call_value &"), 1, "{field}");
        let twice = lowered("function f(g: fn(I64) -> I64) -> I64 { return g(g(1)) }").unwrap();
        assert_eq!(count(&twice, "call_value &"), 1, "{twice}");
        assert_eq!(count(&twice, "call_value v"), 1, "{twice}");
        assert_eq!(count(&twice, "dup"), 0, "{twice}");
        let once = lowered("function f(g: fn(I64) -> I64) -> I64 { return g(1) }");
        assert_eq!(once, None);
    }

    #[test]
    fn verify_refuses_an_entry_of_a_map_that_changed_or_of_another_map() {
        let src = "module t

function f(m: Map<Text, Text>, o: Map<Text, Text>) -> I64 {
  match map_get<Text, Text>(m, \"k\") {
    Some(t) => { return text_length(t) + map_size<Text, Text>(o) }
    None => { return 0 }
  }
}
";
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
        let good = lower(ws.typed(ws.lookup("t", "f").unwrap()).unwrap(), false).unwrap();
        super::super::verify(&good, false).unwrap();
        let mut other = good.clone();
        let second = other.params[1];
        for inst in other.blocks.iter_mut().flat_map(|b| &mut b.insts) {
            if let Op::Borrow { holder, .. } = &mut inst.op {
                *holder = second;
            }
        }
        let error = super::super::verify(&other, false).unwrap_err();
        assert!(error.contains("is not the address of an entry"), "{error}");
        // The address used where a number was found instead.
        let mut number = good.clone();
        let zero = (number.blocks.iter().flat_map(|b| &b.insts))
            .find(|i| matches!(i.op, Op::Const(Const::Int(0))))
            .and_then(|i| i.dst)
            .unwrap();
        for inst in number.blocks.iter_mut().flat_map(|b| &mut b.insts) {
            if let Op::Borrow {
                part: Part::Entry(at),
                ..
            } = &mut inst.op
            {
                *at = zero;
            }
        }
        let error = super::super::verify(&number, false).unwrap_err();
        assert!(error.contains("is not the address of an entry"), "{error}");
    }
}

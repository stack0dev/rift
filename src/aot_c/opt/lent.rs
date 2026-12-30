//! Lend a record or a case that is in locals, with no allocation.
//!
//! `show(r)` with `function show(r: Result<I64, Text>) -> Text` only reads `r`. When `r` is
//! in locals (`records.rs`), the caller writes its parts to a block on its own C stack and
//! passes a pointer to that block. The callee reads it as it reads any other value, so it
//! has one body for both.
//!
//! The block ends with the call, so nothing that runs in the call may keep a reference to
//! the value itself. A parameter that the function borrows is never stored or returned.
//! `find` also asks that each use of it reads a part, compares, or lends it to another such
//! parameter. A built-in that borrows a value may add a reference to it, so a parameter that
//! is given to one is refused, whatever that built-in does. A part that is itself on the
//! heap can be kept: it has a count of its own.
use super::*;

/// The most parts of a value that is lent. Each call writes all of them, where a value on
/// the heap is one pointer.
pub(super) const MAX_PARTS: usize = 8;

/// A parameter: its function and its position.
type Param = (SymbolId, usize);

/// The parameters to which such a value can be lent.
pub(super) type Lent = BTreeSet<Param>;

/// Whether the instruction, which borrows a value, only reads a part of it or compares it.
fn reads_part(op: &Op) -> bool {
    matches!(
        op,
        Op::Field { .. }
            | Op::FieldNumber { .. }
            | Op::Payload { .. }
            | Op::PayloadNumber { .. }
            | Op::TagIs { .. }
            | Op::CompareValue { .. }
            | Op::Borrow {
                part: Part::Field(_) | Part::Payload(_),
                ..
            }
    )
}

pub(super) fn find(funcs: &BTreeMap<SymbolId, &Func>) -> Lent {
    let mut lent = Lent::new();
    // The parameters that are lent to each parameter.
    let mut lenders: BTreeMap<Param, Vec<Param>> = BTreeMap::new();
    let mut refused = Vec::new();
    for (&id, f) in funcs {
        let own: BTreeMap<Val, usize> = (f.params.iter().enumerate())
            .filter(|&(i, &p)| f.kind(p) == Kind::Value && f.borrows.has(i))
            .map(|(i, &p)| (p, i))
            .collect();
        lent.extend(own.values().map(|&i| (id, i)));
        if own.is_empty() {
            continue;
        }
        for inst in f.blocks.iter().flat_map(|b| &b.insts) {
            if let Op::Call { func, args, .. } = &inst.op {
                for (at, arg) in args.iter().enumerate() {
                    if let Some(&i) = own.get(arg) {
                        lenders.entry((*func, at)).or_default().push((id, i));
                    }
                }
            } else if !reads_part(&inst.op) {
                inst.op.each_operand(|v, _| {
                    refused.extend(own.get(&v).map(|&i| (id, i)));
                });
            }
        }
        for end in f.blocks.iter().map(|b| &b.end) {
            end.each_operand(|v, _| refused.extend(own.get(&v).map(|&i| (id, i))));
        }
    }
    refused.extend(lenders.keys().filter(|to| !lent.contains(to)));
    while let Some(param) = refused.pop() {
        lent.remove(&param);
        refused.extend(lenders.remove(&param).into_iter().flatten());
    }
    lent
}

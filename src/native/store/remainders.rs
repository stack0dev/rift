//! Lower bounded remainder operations in a private copy for native code.
//! Keep the original checked sum, step instructions and block edges.
use crate::check::IntKind;
use crate::compile::{Arith, BitOp};
use crate::tir::loops::{Facts, Loop, upper};
use crate::tir::{Const, Func, Inst, Kind, Op, Proved, Val};
use std::collections::{HashMap, HashSet};

pub(super) fn reduce(f: &Func) -> Option<Func> {
    if !f.blocks.iter().flat_map(|b| &b.insts).any(|inst| {
        matches!(
            inst.op,
            Op::IntArith {
                op: Arith::Rem,
                kind: IntKind::I64,
                ..
            }
        )
    }) {
        return None;
    }
    let facts = Facts::collect(f);
    let mut reduced = HashSet::new();
    let mut redundant = HashMap::new();
    for bi in 0..f.blocks.len() {
        let Some(info) = Loop::with_increment(f, &facts, bi) else {
            continue;
        };
        let Some((n, _)) = facts
            .int(info.bound)
            .and_then(|bound| info.count(&facts, bound))
        else {
            continue;
        };
        for (j, &result) in info.back.args.iter().enumerate() {
            if let Some(&Op::IntArith {
                op: Arith::Rem,
                kind: IntKind::I64,
                a,
                b,
                ..
            }) = facts.def(result)
                && info.can_subtract(&facts, n, j, a, b)
            {
                reduced.insert(result);
            }
            if let Some(Op::UpdateRecord {
                base,
                values,
                positions,
            }) = facts.def(result)
                && *base == info.header.params[j]
                && let Some(Op::MakeRecord { fields }) = facts.def(info.init.args[j])
            {
                for (&index, &value) in positions.iter().zip(values) {
                    let initial = fields[index as usize];
                    if let Some(sum) = record_sum(&facts, &info, n, *base, index, initial, value) {
                        redundant.insert(value, sum);
                    }
                }
            }
        }
    }
    if reduced.is_empty() && redundant.is_empty() {
        return None;
    }

    let mut body = f.clone();
    for block in &mut body.blocks {
        let mut out = Vec::with_capacity(block.insts.len());
        for mut inst in std::mem::take(&mut block.insts) {
            if inst.dst.is_some_and(|v| redundant.contains_key(&v)) {
                continue;
            }
            if let Op::UpdateRecord { values, .. } = &mut inst.op {
                for value in values {
                    if let Some(&sum) = redundant.get(value) {
                        *value = sum;
                    }
                }
            }
            if let Some(result) = inst.dst
                && reduced.contains(&result)
                && let Op::IntArith { a, b, .. } = inst.op
            {
                // 0 <= a < 2*b, 0 < b <= I64::MAX. The difference
                // fits. Its sign mask restores b exactly when a < b.
                let kind = IntKind::I64;
                let mut emit = |op| {
                    let dst = Val(body.kinds.len() as u32);
                    body.kinds.push(Kind::Int(kind));
                    out.push(Inst {
                        dst: Some(dst),
                        op,
                        span: inst.span,
                    });
                    dst
                };
                let proved = Proved {
                    overflow: true,
                    zero: false,
                    bounded_remainder: false,
                };
                let diff = emit(Op::IntArith {
                    kind,
                    op: Arith::Sub,
                    a,
                    b,
                    proved,
                });
                let shift = emit(Op::Const(Const::Int(63)));
                let mask = emit(Op::IntBit {
                    kind,
                    op: BitOp::Shr,
                    a: diff,
                    b: shift,
                    proved: true,
                });
                let add = emit(Op::IntBit {
                    kind,
                    op: BitOp::And,
                    a: mask,
                    b,
                    proved: false,
                });
                out.push(Inst {
                    op: Op::IntArith {
                        kind,
                        op: Arith::Add,
                        a: diff,
                        b: add,
                        proved,
                    },
                    ..inst
                });
            } else {
                out.push(inst);
            }
        }
        block.insts = out;
    }
    if !redundant.is_empty() {
        crate::tir::compact(&mut body);
    }
    crate::tir::verify(&body, false).ok()?;
    Some(body)
}

// The same field starts at a nonnegative constant and receives the sum
// on each back edge. If every partial sum is below the positive divisor,
// the remainder is the sum itself. Keep the original checked addition.
fn record_sum(
    facts: &Facts,
    info: &Loop,
    n: i64,
    record: Val,
    index: u16,
    initial: Val,
    result: Val,
) -> Option<Val> {
    let &Op::IntArith {
        kind: IntKind::I64,
        op: Arith::Rem,
        a: sum,
        b: divisor,
        ..
    } = facts.def(result)?
    else {
        return None;
    };
    let &Op::IntArith {
        kind: IntKind::I64,
        op: Arith::Add,
        a,
        b,
        ..
    } = facts.def(sum)?
    else {
        return None;
    };
    let field = Op::FieldNumber { record, index };
    let term = if facts.def(a) == Some(&field) {
        b
    } else if facts.def(b) == Some(&field) {
        a
    } else {
        return None;
    };
    let &Op::Box { a } = facts.def(initial)? else {
        return None;
    };
    let start = facts.int(a)?;
    let d = facts.int(divisor)?;
    if start < 0
        || start >= d
        || facts.uses[result.0 as usize] != 1
        || !info.body.insts.iter().any(|inst| inst.dst == Some(result))
    {
        return None;
    }
    let max = upper(facts, Some((info.counter, n - 1)), term, 8)?;
    (start.checked_add(n.checked_mul(max)?)? < d).then_some(sum)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    #[test]
    fn removing_a_record_remainder_requires_a_bound_on_the_same_field() {
        for (start, term, field, modulus, removed) in [
            ("1", "i", "balance", "14", true),
            ("1", "3", "balance", "13", false),
            ("1", "3", "balance", "14", true),
            ("1", "3", "other", "14", false),
            ("-1", "3", "balance", "14", false),
            ("0", "i - 1", "balance", "14", false),
            ("0", "3", "balance", "0", false),
            ("0", "9223372036854775807", "balance", "99", false),
        ] {
            let src = format!(
                "module t
type Account = record {{ balance: I64, other: I64 }}
function go() -> I64 {{
  var a = Account {{ balance: {start}, other: 100 }}
  for i in list_range(0, 4) {{
    a = Account {{ ..a, balance: (({term}) + a.{field}) % {modulus} }}
  }}
  return a.balance
}}"
            );
            let (ws, _) = Workspace::build(vec![("t.rift".into(), src.clone())], 1);
            let f = ws.typed(ws.lookup("t", "go").unwrap()).unwrap();
            // Lowering already made the loop a counter, so there is no list to remove.
            assert!(super::super::ranges::lower(f).is_none());
            let reduced = reduce(f);
            let has_rem = reduced
                .as_ref()
                .unwrap_or(f)
                .blocks
                .iter()
                .flat_map(|b| &b.insts)
                .any(|i| matches!(i.op, Op::IntArith { op: Arith::Rem, .. }));
            assert_eq!(!has_rem, removed, "{src}");
        }
    }

    #[test]
    fn require_a_bound_for_the_whole_iteration_and_an_initial_value_in_range() {
        for (start, bound, term, expected) in [
            (0, 6, "i * 2", true),
            (9, 6, "i * 2", true),
            (10, 6, "i * 2", false),
            (1, 7, "i * 2", false),
            (1, 6, "i - 1", false),
            (0, 6, "i * 9223372036854775807", false),
        ] {
            let src = format!(
                "module t
function go() -> I64 {{
  var i = 0
  var acc = {start}
  while i < {bound} {{
    acc = (({term}) + acc) % 10
    i = i + 1
  }}
  return acc
}}"
            );
            let (ws, _) = Workspace::build(vec![("t.rift".into(), src.clone())], 1);
            let f = ws.typed(ws.lookup("t", "go").unwrap()).unwrap();
            assert_eq!(reduce(f).is_some(), expected, "{src}");
        }
    }
}

//! Lower bounded remainder operations in a private copy for native code.
//! Keep the original checked sum, step instructions and block edges.
use crate::check::IntKind;
use crate::compile::{Arith, BitOp};
use crate::tir::loops::{Facts, Loop};
use crate::tir::{Const, Func, Inst, Kind, Op, Proved, Val};
use std::collections::HashSet;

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
    for bi in 0..f.blocks.len() {
        let Some(info) = Loop::find(f, &facts, bi) else {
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
        }
    }
    if reduced.is_empty() {
        return None;
    }

    let mut body = f.clone();
    for block in &mut body.blocks {
        let mut out = Vec::with_capacity(block.insts.len());
        for inst in std::mem::take(&mut block.insts) {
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
    crate::tir::verify(&body, false).ok()?;
    Some(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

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

//! Defer a positive modulus until a counted loop exits. Only a private
//! accumulator with a proved bound on its full sum qualifies.
use super::{
    Const, End, Func, Inst, Kind, Op, Proved, Val,
    loops::{Facts, Loop, upper},
};
use crate::check::IntKind;
use crate::compile::Arith;

pub(crate) fn defer(f: &Func) -> Option<Func> {
    if !f.blocks.iter().flat_map(|b| &b.insts).any(|i| {
        matches!(
            i.op,
            Op::IntArith {
                kind: IntKind::I64,
                op: Arith::Rem,
                ..
            }
        )
    }) {
        return None;
    }
    let facts = Facts::collect(f);
    let mut copy = None;
    for (bi, header) in f.blocks.iter().enumerate() {
        let Some(info) = Loop::find(f, &facts, bi) else {
            continue;
        };
        let Some((n, _)) = facts
            .int(info.bound)
            .and_then(|bound| info.count(&facts, bound))
        else {
            continue;
        };
        let End::Branch { then, els, .. } = &header.end else {
            continue;
        };
        let body = then.block.0 as usize;
        let exit = els.block.0 as usize;
        if facts.incoming[exit].len() != 1 {
            continue;
        }
        for (j, &acc) in header.params.iter().enumerate() {
            let result = info.back.args[j];
            let Some((sum, modulus)) = candidate(&facts, &info, j, n) else {
                continue;
            };
            let g = copy.get_or_insert_with(|| f.clone());
            // Reuse the former remainder's name for the running sum.
            // The old parameter now names the remainder in the exit.
            // Verification rejects any read that the exit does not dominate.
            g.blocks[bi].params[j] = result;
            let block = &mut g.blocks[body];
            let add = block.insts.iter_mut().find(|i| i.dst == Some(sum))?;
            let Op::IntArith { a, b, proved, .. } = &mut add.op else {
                return None;
            };
            if *a == acc {
                *a = result;
            } else {
                *b = result;
            }
            proved.overflow = true;
            let pos = block.insts.iter().position(|i| i.dst == Some(result))?;
            let rem = block.insts.remove(pos);
            let End::Jump(back) = &mut block.end else {
                return None;
            };
            back.args[j] = sum;

            // The original divisor may be local to the body. Materialize
            // its constant in the exit so it dominates the final remainder.
            let divisor = Val(g.kinds.len() as u32);
            g.kinds.push(Kind::Int(IntKind::I64));
            let tail = &mut g.blocks[exit];
            tail.insts.splice(
                0..0,
                [
                    Inst {
                        dst: Some(divisor),
                        op: Op::Const(Const::Int(modulus)),
                        span: rem.span,
                    },
                    Inst {
                        dst: Some(acc),
                        op: Op::IntArith {
                            kind: IntKind::I64,
                            op: Arith::Rem,
                            a: result,
                            b: divisor,
                            proved: Proved {
                                overflow: true,
                                zero: true,
                                bounded_remainder: false,
                            },
                        },
                        span: rem.span,
                    },
                ],
            );
        }
    }
    let g = copy?;
    super::verify(&g, false).ok()?;
    Some(g)
}

fn candidate(facts: &Facts, info: &Loop, j: usize, n: i64) -> Option<(Val, i64)> {
    let result = info.back.args[j];
    let acc = info.header.params[j];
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
    let term = if a == acc {
        b
    } else if b == acc {
        a
    } else {
        return None;
    };
    let modulus = facts.int(divisor)?;
    let start = facts.int(info.init.args[j])?;
    if modulus <= 0
        || start < 0
        || facts.uses[result.0 as usize] != 1
        || facts.uses[sum.0 as usize] != 1
    {
        return None;
    }
    // Every partial sum is nonnegative and at most start + n * max.
    // Each original sum is at most the corresponding full sum. Both
    // additions fit and both remainders have the same sign.
    let max = upper(facts, Some((info.counter, n - 1)), term, 8)?;
    start.checked_add(n.checked_mul(max)?)?;

    // Only the addition can read the running sum inside the loop.
    let mut reads = 0;
    let mut count = |v, _| reads += usize::from(v == acc);
    for block in [info.header, info.body] {
        for i in &block.insts {
            i.op.each_operand(&mut count);
        }
        block.end.each_operand(&mut count);
    }
    (reads == 1).then_some((sum, modulus))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    #[test]
    fn require_a_private_sum_with_a_nonnegative_bound_that_fits() {
        for (start, test, term, divisor, expected) in [
            ("0", "< 5", "i * 7", "3", true),
            ("99", "<= 4", "i + 2", "7", true),
            ("0", "< 0", "i", "3", false),
            ("0", "< n", "i", "3", false),
            ("0", "< 5", "i", "0", false),
            ("0", "< 5", "i", "-3", false),
            ("0", "< 5", "i - 2", "3", false),
            ("0", "< 5", "n", "3", false),
            ("-1", "< 5", "i", "3", false),
            ("9223372036854775803", "< 2", "2", "5", true),
            ("9223372036854775804", "< 2", "2", "5", false),
            ("0", "< 2", "4611686018427387904", "5", false),
        ] {
            let src = format!(
                "module t
function go(n: I64) -> I64 {{
  var sum = {start}
  var i = 0
  while i {test} {{
    sum = (({term}) + sum) % ({divisor})
    i = i + 1
  }}
  return sum
}}"
            );
            let (ws, _) = Workspace::build(vec![("t.rift".into(), src.clone())], 1);
            let f = ws.typed(ws.lookup("t", "go").unwrap()).unwrap();
            assert_eq!(defer(f).is_some(), expected, "{src}");
        }
    }

    #[test]
    fn weighted_sum_keeps_the_byte_read_and_moves_the_remainder_to_the_exit() {
        let src = include_str!("../../bench/lang/workloads/weighted.rift");
        let (ws, _) = Workspace::build(vec![("weighted.rift".into(), src.into())], 1);
        let f = ws.typed(ws.lookup("weighted", "main").unwrap()).unwrap();
        let g = defer(f).unwrap();
        let is_rem = |i: &Inst| matches!(i.op, Op::IntArith { op: Arith::Rem, .. });
        let (then, els) = g
            .blocks
            .iter()
            .find_map(|block| {
                let End::Branch { then, els, .. } = &block.end else {
                    return None;
                };
                let body = &g.blocks[then.block.0 as usize];
                body.insts
                    .iter()
                    .any(|i| matches!(i.op, Op::BytesGet { .. }))
                    .then_some((then, els))
            })
            .expect("a loop over input bytes");
        assert!(!g.blocks[then.block.0 as usize].insts.iter().any(is_rem));
        assert!(g.blocks[els.block.0 as usize].insts.iter().any(is_rem));
    }
}

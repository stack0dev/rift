//! Fold a fixed sum of a linear expression in the loop counter. Only
//! private native copies use this pass. Keep the original step sites.
use super::loops::{Facts, Loop};
use super::{Const, End, Func, Inst, Kind, Op, Proved, Val};
use crate::check::IntKind;
use crate::compile::Arith;
use std::collections::HashMap;

// Only arm64 shares the budget check for consecutive steps. Keep
// a single step on x86_64 so the loop body stays small.
const GROUP: i64 = if cfg!(target_arch = "aarch64") { 64 } else { 1 };

pub(crate) fn fold(f: &Func) -> Option<Func> {
    if !f
        .blocks
        .iter()
        .any(|b| b.params.len() == 2 && matches!(b.end, End::Branch { .. }))
    {
        return None;
    }
    let facts = Facts::collect(f);
    let mut copy = None;
    for bi in 0..f.blocks.len() {
        let Some(info) = Loop::find(f, &facts, bi) else {
            continue;
        };
        let Some((n, final_sum, step)) = series(f, &facts, &info) else {
            continue;
        };
        let g = copy.get_or_insert_with(|| f.clone());
        let index = usize::from(info.header.params[1] == info.counter);
        let sum = 1 - index;
        let body = count_steps(g, &info, n, &[step])?;
        let total = int_constant(g, info.entry, final_sum, step);
        let End::Jump(init) = &mut g.blocks[info.entry].end else {
            return None;
        };
        init.args[sum] = total;
        let End::Jump(back) = &mut g.blocks[body].end else {
            return None;
        };
        back.args[sum] = info.header.params[sum];
    }
    let mut g = copy?;
    super::own::compact(&mut g);
    super::verify(&g, false).ok()?;
    Some(g)
}

fn int_constant(g: &mut Func, block: usize, value: i64, at: &Inst) -> Val {
    let v = Val(g.kinds.len() as u32);
    g.kinds.push(Kind::Int(IntKind::I64));
    g.blocks[block].insts.push(Inst {
        dst: Some(v),
        op: Op::Const(Const::Int(value)),
        span: at.span,
    });
    v
}

/// Keep the steps of a loop whose other work the caller has proved
/// safe to replace. Count a short prefix first. Then each pass takes
/// a whole group of steps in the original order and advances by that
/// many iterations. The counter ends at n.
pub(super) fn count_steps(g: &mut Func, info: &Loop, n: i64, steps: &[&Inst]) -> Option<usize> {
    let End::Branch { then, .. } = &info.header.end else {
        return None;
    };
    let index = info.header.params.iter().position(|&v| v == info.counter)?;
    let at = *steps.first()?;
    let group = (GROUP / steps.len() as i64).max(1);
    let prefix = n % group;
    let start = int_constant(g, info.entry, prefix, at);
    let stride = int_constant(g, info.entry, group, at);
    let entry = &mut g.blocks[info.entry];
    let End::Jump(init) = &mut entry.end else {
        return None;
    };
    init.args[index] = start;
    let repeat = |n: i64| (0..n).flat_map(|_| steps.iter().copied().cloned());
    entry.insts.extend(repeat(prefix));
    let id = then.block.0 as usize;
    let body = &mut g.blocks[id];
    body.insts = repeat(group).collect();
    let End::Jump(back) = &body.end else {
        return None;
    };
    body.insts.push(Inst {
        dst: Some(back.args[index]),
        op: Op::IntArith {
            kind: IntKind::I64,
            op: Arith::Add,
            a: info.counter,
            b: stride,
            proved: Proved {
                overflow: true,
                zero: false,
                bounded_remainder: false,
            },
        },
        span: at.span,
    });
    Some(id)
}

// Evaluate each linear intermediate at both ends of the iteration
// range. Its extrema occur there, so checked endpoints prove that no
// removed arithmetic can stop. Check even unused instructions.
fn series<'a>(f: &Func, facts: &Facts, info: &Loop<'a>) -> Option<(i64, i64, &'a Inst)> {
    let [x, y] = *info.header.params.as_slice() else {
        return None;
    };
    let (n, _) = info.count(facts, facts.int(info.bound)?)?;
    let entry = &f.blocks[info.entry];
    if n < 64
        || !matches!(entry.end, End::Jump(_))
        || f.context_at_end(entry) != info.body.inlined
        || !info
            .header
            .insts
            .iter()
            .all(|i| matches!(i.op, Op::Const(_) | Op::Compare { .. }))
    {
        return None;
    }
    let (acc, j) = if x == info.counter { (y, 1) } else { (x, 0) };
    let start = facts.int(info.init.args[j])?;
    let mut values = HashMap::from([(info.counter, (0, n - 1))]);
    let mut step = None;
    let mut total = None;
    for inst in &info.body.insts {
        if matches!(inst.op, Op::Step) && step.is_none() {
            step = Some(inst);
            continue;
        }
        if matches!(inst.op, Op::Const(Const::Int(_))) {
            continue;
        }
        let Op::IntArith {
            kind: IntKind::I64,
            op,
            a,
            b,
            ..
        } = inst.op
        else {
            return None;
        };
        let get = |v| {
            values
                .get(&v)
                .copied()
                .or_else(|| facts.int(v).map(|c| (c, c)))
        };
        let dst = inst.dst?;
        if dst == info.back.args[j] {
            let term = match op {
                Arith::Add if a == acc => b,
                Arith::Add if b == acc => a,
                _ => return None,
            };
            let (first, last) = get(term)?;
            // Same-sign terms make every partial sum lie between the
            // initial and final sums. Two i64 endpoints times a positive
            // i64 count fit in i128. The series sum is an exact integer.
            if first.min(last) < 0 && first.max(last) > 0 {
                return None;
            }
            let sum = (i128::from(first) + i128::from(last)) * i128::from(n) / 2;
            total = Some(i64::try_from(sum + i128::from(start)).ok()?);
        } else {
            let (l, r) = get(a)?;
            let (u, v) = get(b)?;
            let eval = match op {
                Arith::Add => i64::checked_add,
                Arith::Sub => i64::checked_sub,
                Arith::Mul if l == r || u == v => i64::checked_mul,
                _ => return None,
            };
            values.insert(dst, (eval(l, u)?, eval(r, v)?));
        }
    }
    Some((n, total?, step?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    #[test]
    fn only_fold_linear_series_with_safe_intermediates() {
        for (start, term, expected) in [
            ("3", "i", true),
            ("100", "2 * (i + 1)", true),
            ("0", "100 - i", true),
            ("0", "i - 100", true),
            ("0", "i * i", false),
            ("0", "i - 50", false),
            ("0", "n", false),
            ("0", "sum", false),
            ("9223372036854775800", "1", false),
            ("0", "(i * 200000000000000000) * 0", false),
            ("0", "1 / (i - 3)", false),
        ] {
            let src = format!(
                "module t
function f(n: I64) -> I64 {{
  var sum = {start}
  var i = 0
  while i < 100 {{
    sum += {term}
    i += 1
  }}
  return sum + n
}}"
            );
            let (ws, _) = Workspace::build(vec![("t.rift".into(), src.clone())], 1);
            let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
            assert_eq!(fold(f).is_some(), expected, "{src}\n{f}");
        }
    }

    #[test]
    fn deferred_modular_sum_keeps_the_final_remainder_and_counts_the_steps() {
        let src = include_str!("../../bench/lang/rift/loop.rift");
        let (ws, _) = Workspace::build(vec![("loop.rift".into(), src.into())], 1);
        let f = ws.typed(ws.lookup("loop", "main").unwrap()).unwrap();
        let deferred = crate::tir::sums::defer(f).unwrap();
        let g = fold(&deferred).unwrap();
        let ops = || g.blocks.iter().flat_map(|b| b.insts.iter().map(|i| &i.op));
        assert!(!ops().any(|op| matches!(op, Op::IntArith { op: Arith::Mul, .. })));
        assert!(ops().any(|op| matches!(op, Op::IntArith { op: Arith::Rem, .. })));
        assert!(ops().any(|op| matches!(op, Op::Const(Const::Int(34_999_999_650_000_000)))));
        assert!(
            g.blocks
                .iter()
                .any(|b| b.insts.iter().filter(|i| i.op == Op::Step).count() == GROUP as usize)
        );
    }
}

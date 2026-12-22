//! A private range needs only its start and length. Check dynamic bounds
//! at the original call site. Keep its step and all steps inside the loop.
use crate::check::IntKind;
use crate::compile::{Arith, Rel};
use crate::tir::loops::Facts;
use crate::tir::{Const, End, Func, Kind, Op, Proved, Val};
use crate::vm::{Builtin, MAX_PRIVATE_RANGE};
use std::collections::HashMap;

pub(super) fn lower(f: &Func) -> Option<Func> {
    let mut ranges = HashMap::new();
    for inst in f.blocks.iter().flat_map(|b| &b.insts) {
        if let Op::CallExtern {
            builtin: Some(Builtin::ListRange),
            args,
            func,
            ..
        } = &inst.op
        {
            ranges.insert(inst.dst?, (*func, args[0], args[1]));
        }
    }
    if ranges.is_empty() {
        return None;
    }
    let mut facts = Facts::collect(f);
    for inst in f.blocks.iter().flat_map(|b| &b.insts) {
        if let Op::Drop { a } = inst.op {
            facts.uses[a.0 as usize] -= 1;
        }
    }
    // Each entry replaces a definition or removes it and its drops.
    let mut edits = HashMap::new();
    let guarded = guarded_reads(f, &facts);
    for inst in f.blocks.iter().flat_map(|b| &b.insts) {
        let Op::ListLen { list } = inst.op else {
            continue;
        };
        let Some(&(func, start, end)) = ranges.get(&list) else {
            continue;
        };
        let length = inst.dst?;
        let length_op = match (facts.int(start), facts.int(end)) {
            (Some(lo), Some(hi)) => {
                let len = hi.saturating_sub(lo).max(0);
                if len > MAX_PRIVATE_RANGE {
                    continue;
                }
                Op::Const(Const::Int(len))
            }
            _ => Op::CallExtern {
                func,
                builtin: Some(Builtin::RangeLength),
                types: Box::new([]),
                borrows: Builtin::RangeLength.row().reads(),
                args: vec![start, end],
            },
        };
        // The list can have one length read and at most one element
        // read. The latter must be guarded by this exact length.
        match facts.uses[list.0 as usize] {
            1 => {}
            2 => {
                let Some(&(item, index)) = guarded.get(&length) else {
                    continue;
                };
                // 0 <= index < end - start, hence start + index fits I64.
                let value = Op::IntArith {
                    kind: IntKind::I64,
                    op: Arith::Add,
                    a: index,
                    b: start,
                    proved: Proved {
                        overflow: true,
                        zero: false,
                        bounded_remainder: false,
                    },
                };
                edits.insert(item, Some((item, value)));
            }
            _ => continue,
        }
        // A constant belongs at the original length read. Moving it
        // before the loop extends its register lifetime. A dynamic
        // length can fail and must run at the original allocation site.
        let (keep, discard) = if matches!(length_op, Op::Const(_)) {
            (length, list)
        } else {
            (list, length)
        };
        edits.insert(keep, Some((length, length_op)));
        edits.insert(discard, None);
    }
    if edits.is_empty() {
        return None;
    }
    let mut body = f.clone();
    for block in &mut body.blocks {
        block.insts.retain_mut(|inst| {
            if let Op::Drop { a } = inst.op {
                return !edits.contains_key(&a);
            }
            match inst.dst.and_then(|dst| edits.get(&dst)) {
                Some(Some((dst, op))) => {
                    inst.dst = Some(*dst);
                    inst.op = op.clone();
                    true
                }
                Some(None) => false,
                None => true,
            }
        });
    }
    crate::tir::compact(&mut body);
    crate::tir::verify(&body, false).ok()?;
    Some(body)
}

fn guarded_reads(f: &Func, facts: &Facts) -> HashMap<Val, (Val, Val)> {
    let mut reads = HashMap::new();
    for (bi, header) in f.blocks.iter().enumerate() {
        let End::Branch { cond, then, .. } = &header.end else {
            continue;
        };
        let Some(&Op::Compare {
            kind: Kind::Int(IntKind::I64),
            rel: Rel::Lt,
            a: index,
            b: bound,
        }) = facts.def(*cond)
        else {
            continue;
        };
        let body = then.block.0 as usize;
        if let Some(&Op::ListLen { list }) = facts.def(bound)
            && facts.incoming[body].len() == 1
            && nonnegative(facts, bi, &header.params, index)
            && let Some(item) = f.blocks[body]
                .insts
                .iter()
                .find(|i| i.op == Op::ListGet { list, index })
                .and_then(|i| i.dst)
        {
            reads.insert(bound, (item, index));
        }
    }
    reads
}

// On every edge the index either starts at zero or advances by one.
// A checked increment cannot wrap around to a negative number.
fn nonnegative(facts: &Facts, bi: usize, params: &[Val], index: Val) -> bool {
    let Some(pos) = params.iter().position(|&p| p == index) else {
        return false;
    };
    facts.incoming[bi].iter().all(|(_, t)| {
        let v = t.args[pos];
        if facts.int(v) == Some(0) {
            return true;
        }
        let Some(&Op::IntArith {
            kind: IntKind::I64,
            op: Arith::Add,
            a,
            b,
            ..
        }) = facts.def(v)
        else {
            return false;
        };
        a == index && facts.int(b) == Some(1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    #[test]
    fn only_private_ranges_with_a_checked_or_small_length() {
        for (end, result, expected) in [
            ("8", "sum", true),
            ("3", "sum", true),
            ("0", "sum", true),
            ("4194308", "sum", false),
            ("n", "sum", true),
            ("8", "sum + xs[0]", false),
            ("n", "sum + xs[0]", false),
            ("n", "sum + list_length<I64>(xs)", false),
        ] {
            let src = format!(
                "module t
function go(n: I64) -> I64 {{
  const xs = list_range(3, {end})
  var sum = 0
  for x in xs {{
    sum = sum + x
  }}
  return {result}
}}"
            );
            let (ws, _) = Workspace::build(vec![("t.rift".into(), src.clone())], 1);
            let f = ws.typed(ws.lookup("t", "go").unwrap()).unwrap();
            assert_eq!(lower(f).is_some(), expected, "{src}");
        }
    }
}

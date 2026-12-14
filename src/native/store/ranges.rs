//! A for loop over a private constant range needs only its start and
//! length. Keep the step at list_range and all steps inside the loop.
use crate::check::IntKind;
use crate::compile::{Arith, Rel};
use crate::tir::loops::Facts;
use crate::tir::{Const, End, Func, Kind, Op, Proved, Val};
use crate::vm::Builtin;
use std::collections::{HashMap, HashSet};

pub(super) fn lower(f: &Func) -> Option<Func> {
    let mut ranges = HashMap::new();
    for inst in f.blocks.iter().flat_map(|b| &b.insts) {
        if let Op::CallExtern {
            builtin: Some(Builtin::ListRange),
            args,
            ..
        } = &inst.op
        {
            ranges.insert(inst.dst?, (args[0], args[1]));
        }
    }
    if ranges.is_empty() {
        return None;
    }
    let facts = Facts::collect(f);
    let drops: HashSet<_> = f
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .filter_map(|i| match i.op {
            Op::Drop { a } => Some(a),
            _ => None,
        })
        .collect();
    let mut replacements = HashMap::new();
    for (bi, header) in f.blocks.iter().enumerate() {
        let End::Branch { cond, then, .. } = &header.end else {
            continue;
        };
        let Some(&Op::Compare {
            kind: Kind::Int(IntKind::I64),
            rel: Rel::Lt,
            a: index,
            b: length,
        }) = facts.def(*cond)
        else {
            continue;
        };
        let Some(&Op::ListLen { list }) = facts.def(length) else {
            continue;
        };
        let Some(&(start, end)) = ranges.get(&list) else {
            continue;
        };
        let (Some(lo), Some(hi)) = (facts.int(start), facts.int(end)) else {
            continue;
        };
        let Some(len) = hi.checked_sub(lo) else {
            continue;
        };
        let body = then.block.0 as usize;
        // A length, one guarded read and a drop are the only uses.
        // Keep the ordinary allocation error path for oversized ranges.
        if !(1..=1 << 22).contains(&len)
            || facts.uses[list.0 as usize] != 3
            || facts.incoming[body].len() != 1
            || !drops.contains(&list)
            || !nonnegative(&facts, bi, &header.params, index)
        {
            continue;
        }
        let Some(item) = f.blocks[body]
            .insts
            .iter()
            .find(|i| i.op == Op::ListGet { list, index })
            .and_then(|i| i.dst)
        else {
            continue;
        };
        // Keep the owned slot and drop. An empty list uses the static header.
        replacements.insert(list, Op::MakeList { items: Vec::new() });
        replacements.insert(length, Op::Const(Const::Int(len)));
        // 0 <= index < hi - lo, hence lo + index fits I64.
        replacements.insert(
            item,
            Op::IntArith {
                kind: IntKind::I64,
                op: Arith::Add,
                a: index,
                b: start,
                proved: Proved {
                    overflow: true,
                    zero: false,
                },
            },
        );
    }
    if replacements.is_empty() {
        return None;
    }
    let mut body = f.clone();
    for inst in body.blocks.iter_mut().flat_map(|b| &mut b.insts) {
        if let Some(op) = inst.dst.and_then(|dst| replacements.remove(&dst)) {
            inst.op = op;
        }
    }
    crate::tir::verify(&body, false).ok()?;
    Some(body)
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
    fn require_a_private_range_with_a_small_constant_length() {
        for (end, result, expected) in [
            ("8", "sum", true),
            ("3", "sum", false),
            ("0", "sum", false),
            ("4194308", "sum", false),
            ("n", "sum", false),
            ("8", "sum + xs[0]", false),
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

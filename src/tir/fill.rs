//! Replace a fixed loop of identical scalar pushes with one allocation.
//! Keep both steps of each iteration. Only allocate on the loop exit.
use super::loops::{Facts, Loop};
use super::{Const, End, Func, Inst, Kind, Op, Val};
use crate::check::IntKind;
use crate::store::Workspace;
use crate::vm::Builtin;

pub(crate) fn lower(f: &Func, ws: &Workspace) -> Option<Func> {
    if !f
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .any(|i| matches!(i.op, Op::ListPush { .. }))
    {
        return None;
    }
    let facts = Facts::collect(f);
    let mut copy = None;
    for bi in 0..f.blocks.len() {
        let Some(info) = Loop::find(f, &facts, bi) else {
            continue;
        };
        let Some(fill) = recognize(f, &facts, &info) else {
            continue;
        };
        let g = copy.get_or_insert_with(|| f.clone());
        let body = super::series::count_steps(g, &info, fill.n, &fill.steps)?;
        // The loop carries only the counter now. Move the list definition
        // to the unique exit, which dominates every remaining read.
        let list = g.blocks[bi].params.remove(fill.pos);
        let entry = &mut g.blocks[info.entry];
        let End::Jump(init) = &mut entry.end else {
            return None;
        };
        let empty = init.args.remove(fill.pos);
        entry.insts.retain(|inst| inst.dst != Some(empty));
        let End::Jump(back) = &mut g.blocks[body].end else {
            return None;
        };
        back.args.remove(fill.pos);
        let mut prefix = Vec::new();
        let mut emit = |kind, op| {
            let v = Val(g.kinds.len() as u32);
            g.kinds.push(kind);
            prefix.push(Inst {
                dst: Some(v),
                op,
                span: fill.steps[0].span,
            });
            v
        };
        let value = if let Some(&Op::Const(c)) = facts.def(fill.value) {
            emit(f.kind(fill.value), Op::Const(c))
        } else {
            fill.value
        };
        let boxed = emit(Kind::Value, Op::Box { a: value });
        let count = emit(Kind::Int(IntKind::I64), Op::Const(Const::Int(fill.n)));
        prefix.push(Inst {
            dst: Some(list),
            op: Op::CallExtern {
                func: ws.lookup("prelude", "list_push")?,
                builtin: Some(Builtin::ListFill),
                types: Box::new([]),
                args: vec![boxed, count],
                borrows: Builtin::ListFill.row().reads(),
            },
            span: fill.steps[0].span,
        });
        g.blocks[fill.exit].insts.splice(0..0, prefix);
    }
    let mut g = copy?;
    super::own::compact(&mut g);
    super::verify(&g, false).ok()?;
    Some(g)
}

struct Fill<'a> {
    n: i64,
    pos: usize,
    exit: usize,
    value: Val,
    steps: [&'a Inst; 2],
}

fn recognize<'a>(f: &Func, facts: &Facts, info: &Loop<'a>) -> Option<Fill<'a>> {
    let [x, y] = *info.header.params.as_slice() else {
        return None;
    };
    let (n, next) = info.count(facts, facts.int(info.bound)?)?;
    let End::Branch { els, .. } = &info.header.end else {
        return None;
    };
    let exit = els.block.0 as usize;
    let (list, pos) = if x == info.counter { (y, 1) } else { (x, 0) };
    let empty = info.init.args[pos];
    let entry = &f.blocks[info.entry];
    if !(64..=8_388_608).contains(&n)
        || !els.args.is_empty()
        || facts.incoming[exit].len() != 1
        || !matches!(entry.end, End::Jump(_))
        || f.context_at_end(entry) != info.body.inlined
        || !entry.insts.iter().any(|i| {
            i.dst == Some(empty) && matches!(&i.op, Op::MakeList { items } if items.is_empty())
        })
        || facts.uses[empty.0 as usize] != 1
        || !info
            .header
            .insts
            .iter()
            .all(|i| matches!(i.op, Op::Const(_) | Op::Compare { .. }))
    {
        return None;
    }
    let pushed = info.back.args[pos];
    let &Op::ListPush {
        list: target,
        value,
    } = facts.def(pushed)?
    else {
        return None;
    };
    // Besides constants, the only scalar defined inside this loop is
    // the counter or its successor. Neither is a repeated value.
    if list != target
        || value == info.counter
        || value == next
        || !matches!(f.kind(value), Kind::Bool | Kind::Int(_) | Kind::F64)
        || info.header.insts.iter().any(|i| i.dst == Some(value))
    {
        return None;
    }
    let mut steps = Vec::new();
    for inst in &info.body.insts {
        match inst.op {
            Op::Step => steps.push(inst),
            Op::Const(_) => {}
            Op::ListPush { .. } if inst.dst == Some(pushed) => {}
            Op::IntArith { .. } if inst.dst == Some(next) => {}
            _ => return None,
        }
    }
    Some(Fill {
        n,
        pos,
        exit,
        value,
        steps: steps.try_into().ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_fold_invariant_pushes_into_an_empty_list() {
        for (init, value, bound, extra, accepted) in [
            ("[]", "7", "64", "", true),
            ("[]", "n", "65", "", true),
            ("[]", "n", "8388608", "", true),
            ("[]", "n", "8388609", "", false),
            ("[]", "n", "63", "", false),
            ("[]", "n", "0", "", false),
            ("[]", "n", "n", "", false),
            ("[7]", "n", "65", "", false),
            ("[]", "i", "65", "", false),
            ("[]", "i + 1", "65", "", false),
            ("[]", "n", "65", "const _ = 8 / n", false),
            ("[]", "n", "65", "if i == n { break }", false),
        ] {
            let source = format!(
                "module t
function run(n: I64) -> List<I64> {{
  var xs: List<I64> = {init}
  var i = 0
  while i < {bound} {{
    {extra}
    xs = list_push<I64>(xs, {value})
    i = i + 1
  }}
  return xs
}}"
            );
            let (ws, _) = Workspace::build(vec![("t.rift".into(), source.clone())], 1);
            let f = ws.typed(ws.lookup("t", "run").unwrap()).unwrap();
            let g = lower(f, &ws);
            assert_eq!(g.is_some(), accepted, "{source}\n{f}");
            if let Some(g) = g {
                let ops = || g.blocks.iter().flat_map(|b| &b.insts);
                assert!(!ops().any(|i| matches!(i.op, Op::ListPush { .. })));
                assert_eq!(
                    ops()
                        .filter(|i| matches!(
                            i.op,
                            Op::CallExtern {
                                builtin: Some(Builtin::ListFill),
                                ..
                            }
                        ))
                        .count(),
                    1
                );
            }
        }
    }

    #[test]
    fn prime_sieve_initializes_boolean_flags_in_one_call() {
        let source = include_str!("../../bench/lang/rift/sieve.rift");
        let (ws, _) = Workspace::build(vec![("sieve.rift".into(), source.into())], 1);
        let f = ws.typed(ws.lookup("sieve", "main").unwrap()).unwrap();
        let g = lower(f, &ws).unwrap();
        assert!(g.blocks.iter().flat_map(|b| &b.insts).any(|i| matches!(
            i.op,
            Op::CallExtern {
                builtin: Some(Builtin::ListFill),
                ..
            }
        )));
    }
}

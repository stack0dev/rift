//! A local function value that is only called need not be allocated.
//! Use the same direct call as a function written at the call site.
//! Keep the call's step, nesting check, source location and return kind.
use super::{Func, Inst, Kind, Op, Val, loops::Facts};
use std::collections::{HashMap, HashSet};

struct Site {
    block: usize,
    position: usize,
    result: Val,
    call: Op,
    remove: Vec<Val>,
}

pub(crate) fn lower(f: &Func) -> Option<Func> {
    if f.lambdas.is_empty()
        || !f
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .any(|i| matches!(i.op, Op::CallValue { .. }))
    {
        return None;
    }
    let facts = Facts::collect(f);
    let mut uses = facts.uses.clone();
    let mut candidates = HashMap::<Val, Vec<Site>>::new();
    for (bi, block) in f.blocks.iter().enumerate() {
        for (ii, inst) in block.insts.iter().enumerate() {
            if let Op::Drop { a } = inst.op {
                uses[a.0 as usize] -= 1;
            }
            if let Some((root, call)) = site(f, &facts, bi, ii, inst) {
                candidates.entry(root).or_default().push(call);
            }
        }
    }
    let mut copy = None;
    let mut removed = HashSet::new();
    for (root, calls) in candidates {
        // Each accepted call accounts for one use of the closure, either
        // directly or through a copy with no other readers. An escape,
        // a branch argument or an unknown signature keeps every call.
        if calls.len() != uses[root.0 as usize] {
            continue;
        }
        let g = copy.get_or_insert_with(|| f.clone());
        removed.insert(root);
        for site in calls {
            removed.extend(site.remove);
            let inst = &mut g.blocks[site.block].insts[site.position];
            inst.op = site.call;
            inst.dst = Some(site.result);
        }
    }
    let mut g = copy?;
    for b in &mut g.blocks {
        b.insts.retain(|i| {
            !matches!(i.op, Op::Drop { a } | Op::Unbox { a, .. } if removed.contains(&a))
                && i.dst.is_none_or(|v| !removed.contains(&v))
        });
    }
    super::own::compact(&mut g);
    // Captures now live in the caller. Keep each until its last use,
    // including on branches that do not reach any call.
    super::own::insert(&mut g);
    super::verify(&g, false).ok()?;
    Some(g)
}

fn site(
    f: &Func,
    facts: &Facts,
    block: usize,
    position: usize,
    inst: &Inst,
) -> Option<(Val, Site)> {
    let Op::CallValue {
        f: target, args, ..
    } = &inst.op
    else {
        return None;
    };
    let mut remove = Vec::new();
    let root = match facts.def(*target)? {
        Op::Dup { a } if facts.uses[target.0 as usize] == 1 => {
            remove.push(*target);
            *a
        }
        _ => *target,
    };
    let Op::MakeClosure { index, captures } = facts.def(root)? else {
        return None;
    };
    let callee = f.lambdas.get(*index as usize)?;
    if !callee.has_code() || callee.params.len() != args.len() + captures.len() {
        return None;
    }
    let mut direct = Vec::with_capacity(callee.params.len());
    for (j, (&v, &param)) in args.iter().chain(captures).zip(&callee.params).enumerate() {
        let kind = callee.kind(param);
        if kind == Kind::Value {
            // Keep the general path for a capture the body can change.
            if f.kind(v) != Kind::Value || (j >= args.len() && !callee.borrows.has(j)) {
                return None;
            }
            direct.push(v);
        } else {
            let &Op::Box { a } = facts.def(v)? else {
                return None;
            };
            if facts.uses[v.0 as usize] != 1 || f.kind(a) != kind {
                return None;
            }
            remove.push(v);
            direct.push(a);
        }
    }
    let boxed = inst.dst?;
    let result = if callee.ret == Kind::Value {
        boxed
    } else {
        let next = f.blocks[block].insts.get(position + 1)?;
        let Op::Unbox { a, kind } = next.op else {
            return None;
        };
        if a != boxed || kind != callee.ret || facts.uses[boxed.0 as usize] != 1 {
            return None;
        }
        // Reuse the scalar destination and remove its unbox.
        remove.push(boxed);
        next.dst?
    };
    let call = Op::CallLambda {
        index: *index,
        args: direct,
        borrows: callee.borrows,
    };
    Some((
        root,
        Site {
            block,
            position,
            result,
            call,
            remove,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    #[test]
    fn known_targets_call_the_lambda_and_escaping_values_keep_their_closure() {
        for (name, source, direct) in [
            (
                "local",
                include_str!("../../bench/lang/controls/local.rift"),
                true,
            ),
            (
                "records",
                include_str!("../../bench/lang/rift/records.rift"),
                true,
            ),
            (
                "escape",
                include_str!("../../bench/lang/controls/escape.rift"),
                false,
            ),
        ] {
            let (ws, _) = Workspace::build(vec![(format!("{name}.rift"), source.into())], 1);
            let f = ws.typed(ws.lookup(name, "main").unwrap()).unwrap();
            let body = lower(f);
            assert_eq!(body.is_some(), direct, "{name}");
            if let Some(g) = body {
                let ops = || g.blocks.iter().flat_map(|b| &b.insts);
                assert!(
                    ops().any(|i| matches!(i.op, Op::CallLambda {borrows,..} if borrows.has(1))),
                    "{name}"
                );
                assert!(
                    !ops().any(|i| matches!(i.op, Op::CallValue { .. })),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn a_second_use_outside_a_call_keeps_the_whole_closure() {
        let src = r#"module t
function apply(f: fn(I64) -> I64, i: I64) -> I64 {
  return f(i)
}
function main(data: List<I64>) -> I64 {
  const read = fn(i: I64) -> I64 { return data[i] }
  return read(0) + apply(read, 1)
}
"#;
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
        let f = ws.typed(ws.lookup("t", "main").unwrap()).unwrap();
        assert!(
            f.blocks
                .iter()
                .flat_map(|b| &b.insts)
                .any(|i| matches!(i.op, Op::CallValue { .. }))
        );
        assert!(lower(f).is_none());
    }
}

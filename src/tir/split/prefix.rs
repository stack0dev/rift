//! Avoid a split list when the only reads are of its first two fields.
//! Find the first separator once. Check the second field at the original
//! index instruction, so a missing field stops at the same step and span.
use super::*;
use std::collections::HashMap;

#[derive(Default)]
struct Fields {
    first: Option<(usize, Val)>,
    second: Option<(usize, Val)>,
}

impl Fields {
    // Do not move work from a single split to a read inside a loop.
    // Follow only the straight path from the split to each read. A join
    // or a loop header ends the search. Bound the cost for long functions.
    fn reached_once(&self, facts: &Facts, entry: usize) -> bool {
        [self.first, self.second]
            .into_iter()
            .flatten()
            .all(|(mut block, _)| {
                for _ in 0..8 {
                    if block == entry {
                        return true;
                    }
                    let [(pred, _)] = facts.incoming[block].as_slice() else {
                        return false;
                    };
                    block = *pred;
                }
                false
            })
    }
}

pub(super) fn rewrite(
    f: &Func,
    facts: &Facts,
    reads: &[usize],
    copy: &mut Option<Func>,
) -> Option<bool> {
    let mut fields = HashMap::<Val, Fields>::new();
    for (bi, block) in f.blocks.iter().enumerate() {
        for i in &block.insts {
            let (list, at) = match i.op {
                Op::Index { list, index }
                | Op::Borrow {
                    holder: list,
                    part: Part::Element(index),
                } => (list, index),
                _ => continue,
            };
            if !matches!(
                facts.def(list),
                Some(Op::CallExtern {
                    builtin: Some(Builtin::TextSplit),
                    ..
                })
            ) {
                continue;
            }
            match facts.int(at) {
                Some(0) => fields.entry(list).or_default().first = Some((bi, i.dst?)),
                Some(1) => fields.entry(list).or_default().second = Some((bi, i.dst?)),
                _ => {}
            }
        }
    }
    if fields.is_empty() {
        return Some(false);
    }
    let mut changed = false;
    for (bi, block) in f.blocks.iter().enumerate() {
        for i in &block.insts {
            let Op::CallExtern {
                func,
                builtin: Some(Builtin::TextSplit),
                args,
                ..
            } = &i.op
            else {
                continue;
            };
            let list = i.dst?;
            let Some(pair) = fields.get(&list) else {
                continue;
            };
            if reads[list.0 as usize]
                != usize::from(pair.first.is_some()) + usize::from(pair.second.is_some())
                || !pair.reached_once(facts, bi)
            {
                continue;
            }
            let Some(&Op::ConstValue(k)) = facts.def(args[1]) else {
                continue;
            };
            let Value::Text(sep) = &f.values[k as usize] else {
                continue;
            };
            let &[byte] = sep.as_str().as_bytes() else {
                continue;
            };
            let g = copy.get_or_insert_with(|| f.clone());
            let call = |builtin: Builtin, args| Op::CallExtern {
                func: *func,
                args,
                builtin: Some(builtin),
                types: Box::new([]),
                borrows: builtin.row().reads(),
            };
            let mut scalar = || {
                let v = Val(g.kinds.len() as u32);
                g.kinds.push(Kind::Int(IntKind::I64));
                v
            };
            let zero = scalar();
            let sep = scalar();
            let end = scalar();
            let insts = &mut g.blocks[bi].insts;
            let pos = insts.iter().position(|i| i.dst == Some(list))?;
            insts[pos].op = call(Builtin::SplitSource, vec![args[0]]);
            let inst = |dst, op| Inst {
                dst: Some(dst),
                op,
                span: i.span,
            };
            insts.splice(
                pos + 1..pos + 1,
                [
                    inst(zero, Op::Const(Const::Int(0))),
                    inst(sep, Op::Const(Const::Int(i64::from(byte)))),
                    inst(end, call(Builtin::SplitEnd, vec![list, zero, sep])),
                ],
            );
            if let Some((block, first)) = pair.first {
                let insts = &mut g.blocks[block].insts;
                if only_map_keys(insts, first, facts.uses[first.0 as usize]) {
                    use_key_slices(insts, first, list, zero, end)?;
                    // Keep the source until the last map call. Ownership
                    // insertion will place its drop after that call.
                    insts.retain(|i| {
                        i.dst != Some(first) && !matches!(i.op, Op::Drop {a} if a == list)
                    });
                } else {
                    definition(g, block, first)?.op =
                        call(Builtin::SplitField, vec![list, zero, end]);
                }
            }
            if let Some((block, second)) = pair.second {
                definition(g, block, second)?.op = call(Builtin::SplitSecond, vec![list, end, sep]);
            }
            changed = true;
        }
    }
    Some(changed)
}

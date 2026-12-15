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

/// A row read by a private split loop. Only an indexed split and
/// an optional comparison with empty text may read the row.
struct Row {
    source: Val,
    start: Val,
    limit: Val,
    empty: Option<(usize, Val, Rel)>,
}

fn rows(f: &Func, facts: &Facts, reads: &[usize], g: &Func) -> HashMap<Val, Row> {
    let mut rows = HashMap::new();
    let is_empty = |v| {
        let Some(&Op::ConstValue(k)) = facts.def(v) else {
            return false;
        };
        matches!(&f.values[k as usize], Value::Text(t) if t.as_str().is_empty())
    };
    for (bi, block) in g.blocks.iter().enumerate() {
        for i in &block.insts {
            let Op::CallExtern {
                builtin: Some(Builtin::SplitField),
                args,
                ..
            } = &i.op
            else {
                continue;
            };
            let Some(field) = i.dst else { continue };
            let empty = match reads[field.0 as usize] {
                1 => None,
                2 => {
                    let Some(test) = block.insts.iter().find_map(|test| {
                        let Op::CompareText {
                            rel: rel @ (Rel::Eq | Rel::Ne),
                            a,
                            b,
                        } = test.op
                        else {
                            return None;
                        };
                        if (a == field && is_empty(b)) || (b == field && is_empty(a)) {
                            Some((bi, test.dst?, rel))
                        } else {
                            None
                        }
                    }) else {
                        continue;
                    };
                    Some(test)
                }
                _ => continue,
            };
            rows.insert(
                field,
                Row {
                    source: args[0],
                    start: args[1],
                    limit: args[2],
                    empty,
                },
            );
        }
    }
    rows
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
    let rows = copy
        .as_ref()
        .map(|g| rows(f, facts, reads, g))
        .unwrap_or_default();
    let mut removed = HashSet::new();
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
            let sep = scalar();
            let end = scalar();
            let row = rows.get(&args[0]);
            let (source, start) = row.map_or_else(|| (list, scalar()), |r| (r.source, r.start));
            let inst = |dst, op| Inst {
                dst: Some(dst),
                op,
                span: i.span,
            };
            let mut prefix = Vec::with_capacity(4);
            let end_call = if let Some(r) = row {
                // An empty row has identical start and end offsets.
                if let Some((block, dst, rel)) = r.empty {
                    definition(g, block, dst)?.op = Op::Compare {
                        kind: Kind::Int(IntKind::I64),
                        rel,
                        a: start,
                        b: r.limit,
                    };
                }
                removed.extend([args[0], list]);
                call(Builtin::SplitBound, vec![source, start, r.limit, sep])
            } else {
                prefix.push(inst(list, call(Builtin::SplitSource, vec![args[0]])));
                prefix.push(inst(start, Op::Const(Const::Int(0))));
                call(Builtin::SplitEnd, vec![source, start, sep])
            };
            prefix.push(inst(sep, Op::Const(Const::Int(i64::from(byte)))));
            prefix.push(inst(end, end_call));
            let insts = &mut g.blocks[bi].insts;
            let pos = insts.iter().position(|i| i.dst == Some(list))?;
            insts.splice(pos..=pos, prefix);
            if let Some((block, first)) = pair.first {
                let insts = &mut g.blocks[block].insts;
                if only_map_keys(insts, first, facts.uses[first.0 as usize]) {
                    use_key_slices(insts, first, source, start, end)?;
                    // Keep the source until the last map call. Ownership
                    // insertion will place its drop after that call.
                    insts.retain(|i| {
                        i.dst != Some(first) && !matches!(i.op, Op::Drop {a} if a == list)
                    });
                } else {
                    definition(g, block, first)?.op =
                        call(Builtin::SplitField, vec![source, start, end]);
                }
            }
            if let Some((block, second)) = pair.second {
                if let Some(r) = row
                    && reads[second.0 as usize] == 1
                    && let Some((at, dst, skip)) = number(g, block, second)
                {
                    // The only possible stop is the original index read.
                    // Parsing cannot stop. Leave both step sites intact.
                    let skip_value = Val(g.kinds.len() as u32);
                    g.kinds.push(Kind::Int(IntKind::I64));
                    let insts = &mut g.blocks[block].insts;
                    insts.remove(at);
                    let read = insts.iter().position(|i| i.dst == Some(second))?;
                    insts[read].dst = Some(dst);
                    insts[read].op = call(
                        Builtin::SplitNumber,
                        vec![source, end, r.limit, sep, skip_value],
                    );
                    insts.insert(read, inst(skip_value, Op::Const(Const::Int(skip))));
                    removed.insert(second);
                } else {
                    definition(g, block, second)?.op = if let Some(r) = row {
                        call(Builtin::SplitSecondBound, vec![source, end, r.limit, sep])
                    } else {
                        call(Builtin::SplitSecond, vec![source, end, sep])
                    };
                }
            }
            changed = true;
        }
    }
    if !removed.is_empty() {
        for block in &mut copy.as_mut()?.blocks {
            block.insts.retain(|i| {
                i.dst.is_none_or(|v| !removed.contains(&v))
                    && !matches!(i.op, Op::Drop { a } if removed.contains(&a))
            });
        }
    }
    Some(changed)
}

/// Find the single parse that reads this field. Only the compiler's
/// one-byte removal operation can supply a nonnegative skip byte.
fn number(g: &Func, block: usize, field: Val) -> Option<(usize, Val, i64)> {
    let insts = &g.blocks[block].insts;
    insts.iter().enumerate().find_map(|(at, inst)| {
        let Op::CallExtern { builtin, args, .. } = &inst.op else {
            return None;
        };
        if args.first() != Some(&field) {
            return None;
        }
        let skip = match builtin {
            Some(Builtin::IntOfText) => -1,
            Some(Builtin::IntRemoving) => {
                let skip = insts[..at].iter().find(|i| i.dst == Some(args[1]))?;
                let Op::ConstValue(k) = skip.op else {
                    return None;
                };
                let Value::Text(t) = &g.values[k as usize] else {
                    return None;
                };
                let &[byte] = t.as_str().as_bytes() else {
                    return None;
                };
                i64::from(byte)
            }
            _ => return None,
        };
        Some((at, inst.dst?, skip))
    })
}

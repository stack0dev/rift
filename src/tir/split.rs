//! A private split read in order can keep the text and one byte offset.
//! Copy the current field only if a consumer needs a Text. Map operations
//! can read the slice directly. Keep every step at its original location.
use super::{Const, End, Func, Inst, Kind, Op, Part, Val, loops::Facts};
use crate::check::IntKind;
use crate::compile::{Arith, Rel};
use crate::value::Value;
use crate::vm::Builtin;
use std::collections::HashSet;
mod prefix;

pub(crate) fn lower(f: &Func) -> Option<Func> {
    if !f.blocks.iter().flat_map(|b| &b.insts).any(|i| {
        matches!(
            i.op,
            Op::CallExtern {
                builtin: Some(Builtin::TextSplit | Builtin::TextReplace),
                ..
            }
        )
    }) {
        return None;
    }
    let facts = Facts::collect(f);
    let mut reads = facts.uses.clone();
    for i in f.blocks.iter().flat_map(|b| &b.insts) {
        if let Op::Drop { a } = i.op {
            reads[a.0 as usize] -= 1;
        }
    }
    let mut copy = None;
    let mut elided = HashSet::new();
    for (bi, header) in f.blocks.iter().enumerate() {
        let End::Branch { cond, then, .. } = &header.end else {
            continue;
        };
        let Some(&Op::Compare {
            kind: Kind::Int(IntKind::I64),
            rel: Rel::Lt,
            a: index,
            b: end,
        }) = facts.def(*cond)
        else {
            continue;
        };
        let Some(&Op::ListLen { list }) = facts.def(end) else {
            continue;
        };
        let Some(Op::CallExtern {
            func,
            builtin: Some(Builtin::TextSplit),
            args,
            ..
        }) = facts.def(list)
        else {
            continue;
        };
        let Some(&Op::ConstValue(k)) = facts.def(args[1]) else {
            continue;
        };
        let Value::Text(sep) = &f.values[k as usize] else {
            continue;
        };
        let &[byte] = sep.as_str().as_bytes() else {
            continue;
        };
        let uses = |v: Val| reads[v.0 as usize];
        // Only the test and the guarded read observe the list. The
        // position is private to the test, the read and the increment.
        let body = then.block.0 as usize;
        if uses(list) != 2
            || uses(index) != 3
            || uses(end) != 1
            || uses(*cond) != 1
            || facts.incoming[body].len() != 1
            || !header.insts.iter().any(|i| i.dst == Some(end))
        {
            continue;
        }
        let Some(field) = f.blocks[body].insts.iter().find_map(|i| match i.op {
            Op::Index {
                list: holder,
                index: at,
            }
            | Op::Borrow {
                holder,
                part: Part::Element(at),
            } if holder == list && at == index => i.dst,
            _ => None,
        }) else {
            continue;
        };
        // Keep owned elements that escape into lists or other containers
        // on the ordinary split path. It can share repeated short texts.
        let key = matches!(facts.def(field), Some(Op::Index { .. }));
        if key && !only_map_keys(&f.blocks[body].insts, field, facts.uses[field.0 as usize]) {
            continue;
        }
        let Some((entry, tail, next)) = counter(f, &facts, bi, list, index) else {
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
        let sep = Val(g.kinds.len() as u32);
        g.kinds.push(Kind::Int(IntKind::I64));
        // Keep the same lifetime as the original list even if the text
        // was borrowed from a container that changes in the loop.
        let split = definition(g, entry, list)?;
        split.op = call(Builtin::SplitSource, vec![args[0]]);
        let span = split.span;
        g.blocks[entry].insts.push(Inst {
            dst: Some(sep),
            op: Op::Const(Const::Int(i64::from(byte))),
            span,
        });
        definition(g, bi, end)?.op = call(Builtin::SplitEnd, vec![list, index, sep]);
        // end == index is an empty field. After the last field the
        // cursor is one past the input and SplitEnd returns its length.
        let Op::Compare { rel, .. } = &mut definition(g, bi, *cond)?.op else {
            return None;
        };
        *rel = Rel::Le;
        if key {
            use_key_slices(&mut g.blocks[body].insts, field, list, index, end)?;
            elided.insert(field);
        } else {
            definition(g, body, field)?.op = call(Builtin::SplitField, vec![list, index, end]);
        }
        let Op::IntArith { a, .. } = &mut definition(g, tail, next)?.op else {
            return None;
        };
        *a = end;
    }
    let changed_fields = copy.is_some();
    numbers(f, &facts, &reads, &mut copy);
    let indexed = prefix::rewrite(f, &facts, &reads, &mut copy)?;
    let mut g = copy?;
    if !elided.is_empty() {
        for b in &mut g.blocks {
            b.insts
                .retain(|i| i.dst.is_none_or(|v| !elided.contains(&v)));
        }
    }
    super::own::compact(&mut g);
    if changed_fields || indexed {
        // The field now owns its text. Insert its drops on every exit,
        // including continue, break, and return through a different block.
        super::own::insert(&mut g);
    }
    super::verify(&g, false).ok()?;
    Some(g)
}

/// The entry creates the list and starts at zero. Only one edge
/// advances the index. Its result must go straight to the header.
fn counter(
    f: &Func,
    facts: &Facts,
    bi: usize,
    list: Val,
    index: Val,
) -> Option<(usize, usize, Val)> {
    let j = f.blocks[bi].params.iter().position(|&v| v == index)?;
    let [x, y] = facts.incoming[bi].as_slice() else {
        return None;
    };
    let ((entry, init), (tail, back)) = if facts.int(x.1.args[j]) == Some(0) {
        (*x, *y)
    } else {
        (*y, *x)
    };
    let next = back.args[j];
    let Some(&Op::IntArith {
        kind: IntKind::I64,
        op: Arith::Add,
        a,
        b,
        ..
    }) = facts.def(next)
    else {
        return None;
    };
    if facts.int(init.args[j]) != Some(0)
        || a != index
        || facts.int(b) != Some(1)
        || facts.uses[next.0 as usize] != 1
        || !matches!(f.blocks[entry].end, End::Jump(_))
        || !matches!(f.blocks[tail].end, End::Jump(_))
        || !f.blocks[entry].insts.iter().any(|i| i.dst == Some(list))
        || !f.blocks[tail].insts.iter().any(|i| i.dst == Some(next))
    {
        return None;
    }

    Some((entry, tail, next))
}

fn use_key_slices(insts: &mut [Inst], field: Val, list: Val, index: Val, end: Val) -> Option<()> {
    for inst in insts {
        if let Op::CallExtern {
            builtin,
            args,
            borrows,
            ..
        } = &mut inst.op
            && args.get(1) == Some(&field)
        {
            let op = match builtin {
                Some(Builtin::MapGetOr) => Builtin::SplitGetOr,
                Some(Builtin::MapSet) => Builtin::SplitSet,
                _ => return None,
            };
            *builtin = Some(op);
            *borrows = op.row().reads();
            *args = vec![args[0], list, index, end, args[2]];
        }
    }
    Some(())
}

fn only_map_keys(insts: &[Inst], field: Val, uses: usize) -> bool {
    insts
        .iter()
        .filter(|i| {
            matches!(
                &i.op,
                Op::CallExtern {
                    builtin: Some(Builtin::MapGetOr | Builtin::MapSet), args, ..
                } if args[1] == field
            )
        })
        .count()
        == uses
}

fn definition(f: &mut Func, block: usize, dst: Val) -> Option<&mut Inst> {
    f.blocks[block]
        .insts
        .iter_mut()
        .find(|i| i.dst == Some(dst))
}

/// Fuse int_of_text(text_replace(input, literal_byte, "")) at the
/// replacement site, while the input is live. Neither call can stop.
/// Keep both steps, including the one just before the original parse.
fn numbers(f: &Func, facts: &Facts, reads: &[usize], copy: &mut Option<Func>) {
    let literal = |v| {
        let &Op::ConstValue(k) = facts.def(v)? else {
            return None;
        };
        let Value::Text(t) = &f.values[k as usize] else {
            return None;
        };
        Some(t.as_str())
    };
    let mut removed = HashSet::new();
    for (bi, block) in f.blocks.iter().enumerate() {
        for (pos, inst) in block.insts.iter().enumerate() {
            let Op::CallExtern {
                func,
                builtin: Some(Builtin::IntOfText),
                args,
                ..
            } = &inst.op
            else {
                continue;
            };
            let text = args[0];
            let Some(Op::CallExtern {
                builtin: Some(Builtin::TextReplace),
                args,
                ..
            }) = facts.def(text)
            else {
                continue;
            };
            if reads[text.0 as usize] != 1
                || literal(args[1]).is_none_or(|s| s.len() != 1)
                || literal(args[2]) != Some("")
            {
                continue;
            }
            let Some(at) = block.insts[..pos]
                .iter()
                .rposition(|i| !matches!(i.op, Op::Drop { .. } | Op::Step))
            else {
                continue;
            };
            if block.insts[at].dst != Some(text) {
                continue;
            }
            let g = copy.get_or_insert_with(|| f.clone());
            let replace = &mut g.blocks[bi].insts[at];
            replace.dst = inst.dst;
            replace.op = Op::CallExtern {
                func: *func,
                builtin: Some(Builtin::IntRemoving),
                types: Box::new([]),
                borrows: Builtin::IntRemoving.row().reads(),
                args: vec![args[0], args[1]],
            };
            removed.insert(text);
        }
    }
    if let Some(g) = copy
        && !removed.is_empty()
    {
        for b in &mut g.blocks {
            b.insts.retain(|inst| match &inst.op {
                Op::Drop { a } => !removed.contains(a),
                Op::CallExtern {
                    builtin: Some(Builtin::IntOfText),
                    args,
                    ..
                } => !removed.contains(&args[0]),
                _ => true,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    fn operations(name: &str, source: &str) -> Vec<Builtin> {
        let (ws, _) = Workspace::build(vec![(format!("{name}.rift"), source.into())], 1);
        let f = ws.typed(ws.lookup(name, "main").unwrap()).unwrap();
        let optimized = lower(f);
        optimized
            .as_ref()
            .unwrap_or(f)
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .filter_map(|i| {
                if let Op::CallExtern { builtin, .. } = i.op {
                    builtin
                } else {
                    None
                }
            })
            .collect()
    }

    #[test]
    fn a_second_reader_keeps_the_row_but_a_lone_parse_needs_no_text() {
        let source = include_str!("../../bench/lang/controls/rows.rift");
        let ops = operations("rows", source);
        assert!(ops.contains(&Builtin::SplitNumber));
        assert!(!ops.contains(&Builtin::SplitField));
        let kept = source.replace("total + n", "total + n + text_length(row)");
        let ops = operations("rows", &kept);
        assert!(ops.contains(&Builtin::SplitField));
        assert!(!ops.contains(&Builtin::SplitNumber));
    }

    #[test]
    fn stream_lines_and_check_the_second_field_at_the_read() {
        let ops = operations(
            "stations",
            include_str!("../../bench/lang/workloads/stations.rift"),
        );
        assert!(!ops.contains(&Builtin::TextSplit));
        for (op, count) in [
            (Builtin::SplitSource, 1),
            (Builtin::SplitEnd, 1),
            (Builtin::SplitBound, 1),
            (Builtin::SplitField, 0),
            (Builtin::SplitSet, 1),
            (Builtin::SplitGetOr, 1),
            (Builtin::SplitSecondBound, 0),
            (Builtin::SplitNumber, 1),
            (Builtin::IntRemoving, 0),
        ] {
            assert_eq!(ops.iter().filter(|&&b| b == op).count(), count, "{op:?}");
        }
        assert!(!ops.contains(&Builtin::TextReplace));
        assert!(!ops.contains(&Builtin::IntOfText));
        let ops = operations(
            "events",
            include_str!("../../bench/lang/workloads/events.rift"),
        );
        assert!(ops.contains(&Builtin::SplitField));
        assert!(!ops.contains(&Builtin::TextSplit));
    }

    #[test]
    fn a_loop_that_only_uses_fields_as_keys_needs_no_field_copy_on_a_hit() {
        let ops = operations(
            "wordfreq",
            include_str!("../../bench/lang/rift/wordfreq.rift"),
        );
        assert!(ops.contains(&Builtin::SplitGetOr));
        assert!(ops.contains(&Builtin::SplitSet));
        assert!(!ops.contains(&Builtin::SplitField));
        assert!(!ops.contains(&Builtin::TextSplit));
    }

    #[test]
    fn keep_other_separators_and_shared_lists() {
        for (separator, result, stream) in [
            (r#"",""#, "count", true),
            (r#"",""#, "count + list_length<Text>(parts)", false),
            (r#""""#, "count", false),
            (r#""é""#, "count", false),
            (r#""::""#, "count", false),
            ("sep", "count", false),
        ] {
            let src = format!(
                r#"module t
function main(data: Text, sep: Text) -> I64 {{
  const parts = text_split(data, {separator})
  var count = 0
  for part in parts {{
    count = count + text_length(part)
  }}
  return {result}
}}
"#
            );
            let ops = operations("t", &src);
            assert_eq!(ops.contains(&Builtin::SplitField), stream, "{src}");
            assert_eq!(ops.contains(&Builtin::TextSplit), !stream, "{src}");
        }
    }
}

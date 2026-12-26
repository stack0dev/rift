//! Reuse the lookup when a map update reads and writes the same key.
use super::*;

impl Plan {
    pub(super) fn map_update(
        &mut self,
        f: &Func,
        facts: &Facts,
        block: &[Inst],
        i: usize,
    ) -> Option<()> {
        let Op::CallExtern { args, .. } = &block[i].op else {
            return None;
        };
        let d = block[i].dst?;
        let mv = args[0];
        let boxed = |v| box_expr(f.kind(v), v);
        let key = boxed(args[1]);
        // Delay copying an indexed split key only inside a single block.
        let mut find = format!("rift_map_find({mv}.data.p, {key}, rift_hash_val({key}))");
        let k = args[1];
        let mut deferred = None;
        if facts.uses[k.0 as usize] == 2
            && let Some(&Op::Index { list, index }) = facts.def(k)
            && self.splits.contains(&list)
            && let Some(at) = block[..i].iter().position(|inst| inst.dst == Some(k))
        {
            // The split holds the text, unless it is given up before the lookup.
            let given_up = block[at..i]
                .iter()
                .any(|inst| matches!(inst.op, Op::Drop { a } if a == list));
            let owner = if given_up {
                format!("rift_dup({list})")
            } else {
                "rift_val_unit()".into()
            };
            deferred = Some(format!(
                "RiftSpan _part_{k} = rift_split_at(&_split_{list}, {index}); {k} = {owner};"
            ));
            find = format!("rift_map_span_key({mv}, _part_{k}, &{k})");
        }
        let tail = &block[i + 1..];
        // No intervening operation can change the map. A call receives
        // only scalars. A shared map or a miss still uses map_set.
        let mut reads = Vec::new();
        let mut dropped = false;
        let mut record = None;
        for inst in tail {
            match &inst.op {
                Op::Step
                | Op::Const(_)
                | Op::Box { .. }
                | Op::Unbox { .. }
                | Op::IntArith { .. } => {}
                Op::FieldNumber { record, index } if *record == d => {
                    reads.push((inst.dst?, *index))
                }
                Op::Drop { a } if *a == d => dropped = true,
                Op::Call { args, .. }
                    if f.kind(inst.dst?) != Kind::Value
                        && args.iter().all(|&v| f.kind(v) != Kind::Value) => {}
                Op::MakeRecord { .. } if record.is_none() => record = inst.dst,
                Op::CallExtern {
                    builtin: Some(vm::Builtin::MapSet),
                    args: write,
                    ..
                } if f.kind(d) != Kind::Unit && write[..2] == args[..2] => {
                    let dest = inst.dst?;
                    if let Some(new) = record {
                        // Both records are temporary. Every use of the old
                        // record must be a field read here or its final drop.
                        let default = args[2];
                        if new != write[2]
                            || !dropped
                            || facts.uses[d.0 as usize] != reads.len() + 1
                            || !block[..i]
                                .iter()
                                .rev()
                                .take_while(|op| matches!(op.op, Op::Step | Op::MakeRecord { .. }))
                                .any(|op| op.dst == Some(default))
                        {
                            return None;
                        }
                        let (initial, n) = scalar_fields(facts, default)?;
                        let (updated, count) = scalar_fields(facts, new)?;
                        if n != count {
                            return None;
                        }
                        self.code.insert(default, String::new());
                        self.code.insert(new, String::new());
                        self.omit_drop.insert(d);
                        self.code.insert(d, format!("int64_t _idx_{d} = {find}; const RiftVal *_fields_{d} = rift_map_read_fields({mv}, _idx_{d}, {initial});"));
                        for (v, index) in reads {
                            let expr = unbox_expr(f.kind(v), &format!("_fields_{d}[{index}]"));
                            self.code.insert(v, format!("{v} = {expr};"));
                        }
                        self.code.insert(dest, format!("{dest} = rift_map_set_fields({mv}, {key}, _idx_{d}, {updated}, {n});"));
                    } else {
                        let lookup = format!("rift_map_lookup({mv}, _idx_{d}, {})", boxed(args[2]));
                        let read = unbox_expr(f.kind(d), &lookup);
                        self.code
                            .insert(d, format!("int64_t _idx_{d} = {find}; {d} = {read};"));
                        self.code.insert(
                            dest,
                            format!(
                                "{dest} = rift_map_replace({mv}, {key}, {}, _idx_{d});",
                                boxed(write[2])
                            ),
                        );
                    }
                    if let Some(code) = deferred {
                        self.code.insert(k, code);
                    }
                    return Some(());
                }
                _ => return None,
            }
        }
        None
    }
}

// Scalar fields need no reference count changes. Bound the temporary
// arrays in the generated C frame.
fn scalar_fields(facts: &Facts, v: Val) -> Option<(String, usize)> {
    let Op::MakeRecord { fields } = facts.def(v)? else {
        return None;
    };
    if facts.uses[v.0 as usize] != 1
        || !(1..=16).contains(&fields.len())
        || !fields
            .iter()
            .all(|&field| matches!(facts.def(field), Some(Op::Box { .. })))
    {
        return None;
    }
    let values = fields
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    Some((format!("(RiftVal[]){{{values}}}"), fields.len()))
}

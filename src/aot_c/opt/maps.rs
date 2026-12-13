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
                        self.code.insert(d, format!("int64_t _idx_{d}; const RiftVal *_fields_{d} = rift_map_read_fields({mv}, {key}, {initial}, &_idx_{d});"));
                        for (v, index) in reads {
                            let expr = unbox_expr(f.kind(v), &format!("_fields_{d}[{index}]"));
                            self.code.insert(v, format!("{v} = {expr};"));
                        }
                        self.code.insert(dest, format!("{dest} = rift_map_set_fields({mv}, {key}, _idx_{d}, {updated}, {n});"));
                    } else {
                        let find = format!(
                            "rift_map_lookup({mv}, {key}, {}, &_idx_{d})",
                            boxed(args[2])
                        );
                        let read = unbox_expr(f.kind(d), &find);
                        self.code
                            .insert(d, format!("int64_t _idx_{d}; {d} = {read};"));
                        self.code.insert(
                            dest,
                            format!(
                                "{dest} = rift_map_replace({mv}, {key}, {}, _idx_{d});",
                                boxed(write[2])
                            ),
                        );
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

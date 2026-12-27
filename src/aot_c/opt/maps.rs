//! Hash a key once for all the map operations on it, and reuse the lookup when a map
//! update reads and writes the same key.
use super::*;
use tir::dominance::Dominance;

/// The value whose contents `v` has: a copy and a boxed number hash as their source.
fn source(facts: &Facts, mut v: Val) -> Val {
    while let Some(&(Op::Dup { a } | Op::Box { a })) = facts.def(v) {
        v = a;
    }
    v
}

impl Plan {
    /// Finds the operations that use the hash of another. The first operation on a key
    /// writes the hash to a C local, and every operation it dominates reads the local. A
    /// value never changes, and a new pass of a loop defines its key again before the
    /// first operation, so the local always holds the hash of the key.
    pub(super) fn shared_hashes(&mut self, f: &Func, facts: &Facts) {
        let mut ops = Vec::new();
        for (bi, block) in f.blocks.iter().enumerate() {
            ops.extend(block.insts.iter().filter_map(|i| Some((bi, MapOp::of(i)?))));
        }
        if ops.len() < 2 {
            return;
        }
        let jumps_to = |from: &[(usize, _)]| from.iter().map(|&(b, _)| b).collect();
        let preds: Vec<Vec<usize>> = facts.incoming.iter().map(jumps_to).collect();
        let Ok(dominance) = Dominance::new(f, &preds) else {
            return;
        };
        ops.sort_by_key(|&(bi, _)| dominance.rank(bi));
        // The operations that write a hash, by the source of the key.
        let mut writers: BTreeMap<Val, Vec<(usize, MapOp)>> = BTreeMap::new();
        for (bi, op) in ops {
            let key = source(facts, op.key);
            let writers = writers.entry(key).or_default();
            let Some((_, writer)) = writers.iter().find(|w| dominance.dominates(w.0, bi)) else {
                writers.push((bi, op));
                continue;
            };
            let hash = format!("_hash_{}", writer.dst);
            if !self.hashes.contains_key(&writer.dst) {
                let _ = writeln!(self.declarations, "  uint64_t {hash} = 0;");
                let boxed = box_expr(f.kind(writer.key), writer.key);
                self.hash_code
                    .insert(writer.dst, format!("{hash} = rift_hash_val({boxed});"));
                self.hashes.insert(writer.dst, hash.clone());
            }
            self.hashes.insert(op.dst, hash);
        }
    }

    /// Reads the entries of a map in place of the list that a loop goes over
    /// (`tir::listed`). The name of the list is that of the map it reads.
    pub(super) fn listed(&mut self, f: &Func, facts: &Facts) {
        for l in tir::listed::loops(f, facts) {
            let reads: Vec<(Val, &Op, Val)> = (f.blocks.iter().flat_map(|b| &b.insts))
                .filter_map(|i| {
                    let (list, index) = tir::listed::element(&i.op)?;
                    (list == l.list).then_some((i.dst?, &i.op, index))
                })
                .collect();
            let mut results = [l.list, l.length]
                .into_iter()
                .chain(reads.iter().map(|r| r.0));
            if results.any(|v| self.code.contains_key(&v)) {
                continue;
            }
            let (list, map, length) = (l.list, l.map, l.length);
            let values = l.what == vm::LIST_VALUES;
            self.code
                .insert(list, format!("{list} = rift_map_listed({map}, {values});"));
            self.code.insert(
                length,
                format!("{length} = ((RiftMap *){list}.data.p)->entries_len;"),
            );
            for (d, op, index) in reads {
                let part = if values { "val" } else { "key" };
                let read = format!("rift_map_entry({list}, {index})->{part}");
                let read = match op {
                    Op::Index { .. } => format!("rift_dup({read})"),
                    Op::ListGet { .. } => unbox_expr(f.kind(d), &read),
                    _ => read,
                };
                self.code.insert(d, format!("{d} = {read};"));
            }
        }
    }

    /// Looks for a key from `map_keys` of the same map at its position there first
    /// (`tir::positions`), and takes its hash from there. `map_update` can have written the
    /// read already.
    pub(super) fn near_keys(&mut self, f: &Func, facts: &Facts) {
        let sources = tir::positions::Sources::new(f, facts);
        for op in f.blocks.iter().flat_map(|b| &b.insts).filter_map(MapOp::of) {
            if !matches!(op.name, "rift_map_get" | "rift_map_get_or") {
                continue;
            }
            let Some(near) = sources.position(op.map, op.key) else {
                continue;
            };
            let (dst, map) = (op.dst, op.map);
            let boxed = |v: Val| box_expr(f.kind(v), v);
            let key = boxed(op.key);
            // Only a hash that another operation shares is needed when the entry is there.
            if let Some(code) = self.hash_code.get_mut(&dst) {
                let hash = &self.hashes[&dst];
                *code = format!("{hash} = rift_hash_near({map}, {key}, {near});");
            }
            let at = match self.hashes.get(&dst) {
                Some(hash) => format!("rift_map_find_near({map}, {key}, {hash}, {near})"),
                None => format!("rift_map_seek_near({map}, {key}, {near})"),
            };
            let read = match op.value {
                Some(default) => {
                    let read = format!("rift_map_lookup({map}, {at}, {})", boxed(default));
                    unbox_expr(f.kind(dst), &read)
                }
                None => format!("rift_map_found({map}, {at})"),
            };
            self.code
                .entry(dst)
                .or_insert_with(|| format!("{dst} = {read};"));
        }
    }

    /// Writes the operations that share a hash and have no other code.
    pub(super) fn use_shared_hashes(&mut self, f: &Func) {
        for op in f.blocks.iter().flat_map(|b| &b.insts).filter_map(MapOp::of) {
            if let Some(hash) = self.hashes.get(&op.dst) {
                self.code.entry(op.dst).or_insert_with(|| op.code(f, hash));
            }
        }
    }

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
        let k = args[1];
        let key = boxed(k);
        // The write to the same key below shares the hash of this read.
        let hash = self.hashes.get(&d)?.clone();
        // Delay copying an indexed split key only inside a single block.
        let mut find = format!("rift_map_find({mv}.data.p, {key}, {hash})");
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
                "RiftSpan _part_{k} = rift_split_at(&_split_{list}, {index}); {hash} = rift_hash_text(_part_{k}); {k} = {owner};"
            ));
            find = format!("rift_map_span_key({mv}, _part_{k}, {hash}, &{k})");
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
                        self.code.insert(dest, format!("{dest} = rift_map_set_fields({mv}, {key}, {hash}, _idx_{d}, {updated}, {n});"));
                    } else {
                        let lookup = format!("rift_map_lookup({mv}, _idx_{d}, {})", boxed(args[2]));
                        let read = unbox_expr(f.kind(d), &lookup);
                        self.code
                            .insert(d, format!("int64_t _idx_{d} = {find}; {d} = {read};"));
                        self.code.insert(
                            dest,
                            format!(
                                "{dest} = rift_map_replace({mv}, {key}, {hash}, {}, _idx_{d});",
                                boxed(write[2])
                            ),
                        );
                    }
                    if let Some(code) = deferred {
                        // The text of the key is made only after the lookup.
                        self.hash_code.remove(&d);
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

//! Hash a key once for all the map operations on it, and look for it once for those on
//! the same map.
use super::*;
use tir::Part;
use tir::dominance::Dominance;
use tir::positions::Sources;

/// How many reads one inside another `Contents` follows.
const MOST_NESTED: usize = 32;

/// How a value is read. Two values with one `Read` have the same contents.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Read {
    Int(i64),
    Bool(bool),
    Constant(u32),
    Field(Val, u16),
    Payload(Val, u16),
    Element(Val, Val),
}

/// Names the contents of values. Values with the same name have the same contents: copies,
/// boxed numbers, equal constants, and reads of the same part of one value, which never
/// changes.
struct Contents<'a> {
    facts: &'a Facts<'a>,
    names: BTreeMap<Val, Val>,
    reads: BTreeMap<Read, Val>,
}

impl<'a> Contents<'a> {
    fn new(facts: &'a Facts<'a>) -> Self {
        Self {
            facts,
            names: BTreeMap::new(),
            reads: BTreeMap::new(),
        }
    }

    fn name(&mut self, v: Val, nested: usize) -> Val {
        if let Some(&name) = self.names.get(&v) {
            return name;
        }
        if nested == MOST_NESTED {
            return v;
        }
        let nested = nested + 1;
        let read = match self.facts.def(v) {
            Some(&(Op::Dup { a } | Op::Box { a })) => {
                let name = self.name(a, nested);
                self.names.insert(v, name);
                return name;
            }
            Some(&Op::Const(Const::Int(n))) => Read::Int(n),
            Some(&Op::Const(Const::Bool(b))) => Read::Bool(b),
            Some(&Op::ConstValue(at)) => Read::Constant(at),
            Some(
                &(Op::Field { record, index }
                | Op::FieldNumber { record, index }
                | Op::TakeField { record, index }
                | Op::Borrow {
                    holder: record,
                    part: Part::Field(index),
                }),
            ) => Read::Field(self.name(record, nested), index),
            Some(
                &(Op::Payload { a, index }
                | Op::PayloadNumber { a, index }
                | Op::Borrow {
                    holder: a,
                    part: Part::Payload(index),
                }),
            ) => Read::Payload(self.name(a, nested), index),
            Some(
                &(Op::Index { list, index }
                | Op::ListGet { list, index }
                | Op::Borrow {
                    holder: list,
                    part: Part::Element(index),
                }),
            ) => Read::Element(self.name(list, nested), self.name(index, nested)),
            _ => return v,
        };
        let name = *self.reads.entry(read).or_insert(v);
        self.names.insert(v, name);
        name
    }
}

/// The map operations of `f`, each with its block, an operation after those that dominate
/// it. `None` when there are fewer than two.
fn operations(f: &Func, facts: &Facts) -> Option<(Vec<(usize, MapOp)>, Dominance)> {
    let mut ops = Vec::new();
    for (bi, block) in f.blocks.iter().enumerate() {
        ops.extend(block.insts.iter().filter_map(|i| Some((bi, MapOp::of(i)?))));
    }
    if ops.len() < 2 {
        return None;
    }
    let jumps_to = |from: &[(usize, _)]| from.iter().map(|&(b, _)| b).collect();
    let preds: Vec<Vec<usize>> = facts.incoming.iter().map(jumps_to).collect();
    let dominance = Dominance::new(f, &preds).ok()?;
    ops.sort_by_key(|&(bi, _)| dominance.rank(bi));
    Some((ops, dominance))
}

impl Plan {
    /// Finds the operations that use the hash of another. The first operation on a key
    /// writes the hash to a C local, and every operation it dominates reads the local. A
    /// value never changes, and a new pass of a loop defines what its key is read from
    /// again before the first operation, so the local always holds the hash of the key.
    pub(super) fn shared_hashes(&mut self, f: &Func, facts: &Facts) {
        let Some((ops, dominance)) = operations(f, facts) else {
            return;
        };
        let mut contents = Contents::new(facts);
        // The operations that write a hash, by the source of the key.
        let mut writers: BTreeMap<Val, Vec<(usize, MapOp)>> = BTreeMap::new();
        for (bi, op) in ops {
            let key = contents.name(op.key, 0);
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

    /// Looks for a key once for the operations on one map. The first lookup writes the
    /// number of the entry, or -1, to a C local, and every operation it dominates reads the
    /// local. The number stays right until the map is given up: a map has the same entries
    /// at the same places for as long as a value names it, and `rift_map_unique` copies each
    /// entry to its place. `map_update` can have written an operation already.
    pub(super) fn shared_lookups(&mut self, f: &Func, facts: &Facts) {
        let Some((ops, dominance)) = operations(f, facts) else {
            return;
        };
        let sources = Sources::new(f, facts);
        let mut contents = Contents::new(facts);
        let mut lookups: BTreeMap<(Val, Val), Vec<(usize, MapOp)>> = BTreeMap::new();
        for (bi, op) in ops {
            if self.code.contains_key(&op.dst) {
                continue;
            }
            let of = (contents.name(op.map, 0), contents.name(op.key, 0));
            let lookups = lookups.entry(of).or_default();
            let Some((_, first)) = lookups.iter().find(|l| dominance.dominates(l.0, bi)) else {
                if !op.changes_entries() {
                    lookups.push((bi, op));
                }
                continue;
            };
            let at = format!("_at_{}", first.dst);
            if !self.code.contains_key(&first.dst) {
                let _ = writeln!(self.declarations, "  int64_t {at} = -1;");
                let find = self.find(f, first, sources.position(first.map, first.key));
                let read = first.code_at(f, "", &at);
                self.code
                    .insert(first.dst, format!("{at} = {find}; {read}"));
            }
            let code = op.code_at(f, &self.hashes[&op.dst], &at);
            self.code.insert(op.dst, code);
        }
    }

    /// The expression that looks for the key of `op`, which can be at `near`, where the key
    /// was listed.
    fn find(&mut self, f: &Func, op: &MapOp, near: Option<Val>) -> String {
        let map = op.map;
        let key = box_expr(f.kind(op.key), op.key);
        let hash = self.hashes.get(&op.dst);
        let Some(near) = near else {
            let hash = hash.map_or_else(|| format!("rift_hash_val({key})"), String::clone);
            return format!("rift_map_find({map}.data.p, {key}, {hash})");
        };
        // Only a hash that another operation shares is needed when the entry is there.
        if let Some(code) = self.hash_code.get_mut(&op.dst) {
            let hash = &self.hashes[&op.dst];
            *code = format!("{hash} = rift_hash_near({map}, {key}, {near});");
        }
        match hash {
            Some(hash) => format!("rift_map_find_near({map}, {key}, {hash}, {near})"),
            None => format!("rift_map_seek_near({map}, {key}, {near})"),
        }
    }

    /// Looks for a key from `map_keys` of the same map at its position there first
    /// (`tir::positions`), and takes its hash from there. `map_update` or
    /// `shared_lookups` can have written the read already.
    pub(super) fn near_keys(&mut self, f: &Func, facts: &Facts) {
        let sources = Sources::new(f, facts);
        for op in f.blocks.iter().flat_map(|b| &b.insts).filter_map(MapOp::of) {
            if !matches!(op.name, "rift_map_get" | "rift_map_get_or")
                || self.code.contains_key(&op.dst)
            {
                continue;
            }
            let Some(near) = sources.position(op.map, op.key) else {
                continue;
            };
            let at = self.find(f, &op, Some(near));
            self.code.insert(op.dst, op.code_at(f, "", &at));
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

//! A constant range used only for length and scalar reads needs no
//! backing list. Keep bounds checks even for an empty or reversed range.
use super::*;

impl Plan {
    pub(super) fn ranges(&mut self, f: &Func, facts: &Facts) {
        let mut candidates = BTreeMap::new();
        for inst in f.blocks.iter().flat_map(|b| &b.insts) {
            if let Op::CallExtern {
                builtin: Some(vm::Builtin::ListRange),
                args,
                ..
            } = &inst.op
                && let (Some(lo), Some(hi)) = (facts.int(args[0]), facts.int(args[1]))
                && let Some(n) = hi.checked_sub(lo)
                && n <= i32::MAX as i64 / 8
            {
                candidates.insert(inst.dst.unwrap(), (args[0], n.max(0)));
            }
        }
        if candidates.is_empty() {
            return;
        }
        for b in &f.blocks {
            for inst in &b.insts {
                if !matches!(
                    inst.op,
                    Op::ListLen { .. } | Op::ListGet { .. } | Op::Drop { .. }
                ) {
                    inst.op.each_operand(|v, _| {
                        candidates.remove(&v);
                    });
                }
            }
            b.end.each_operand(|v, _| {
                candidates.remove(&v);
            });
        }
        for inst in f.blocks.iter().flat_map(|b| &b.insts) {
            let Some(d) = inst.dst else { continue };
            match inst.op {
                Op::ListLen { list } if candidates.contains_key(&list) => {
                    self.code
                        .insert(d, format!("{d} = {}LL;", candidates[&list].1));
                }
                Op::ListGet { list, index } if candidates.contains_key(&list) => {
                    let (lo, n) = candidates[&list];
                    self.code.insert(d,format!("if ((uint64_t){index} >= {n}ULL) rift_trap(\"list index out of range\"); {d} = {lo} + {index};"));
                }
                _ => {}
            }
        }
        for v in candidates.keys() {
            self.code.insert(*v, String::new());
            self.omit_drop.insert(*v);
        }
    }
}

// The output of a map loop grows once per input element. Reserve space
// up front when the input length is known at the empty list definition.
// Keep the normal push and copy-on-write paths for every iteration.
impl Plan {
    pub(super) fn reserve(&mut self, f: &Func, facts: &Facts, bi: usize) -> Option<()> {
        let header = &f.blocks[bi];
        let End::Branch { cond, then, .. } = &header.end else {
            return None;
        };
        let &Op::Compare {
            rel: Rel::Lt, b, ..
        } = facts.def(*cond)?
        else {
            return None;
        };
        let &Op::ListLen { list: input } = facts.def(b)? else {
            return None;
        };
        let body = &f.blocks[then.block.0 as usize];
        let End::Jump(t) = &body.end else { return None };
        let End::Jump(back) = &f.blocks[t.block.0 as usize].end else {
            return None;
        };
        if back.block.0 as usize != bi {
            return None;
        }
        let [x, y] = facts.incoming[bi].as_slice() else {
            return None;
        };
        let initial = if x.0 == t.block.0 as usize { y.1 } else { x.1 };
        let capacity = match facts.def(input) {
            Some(Op::CallExtern {
                builtin: Some(vm::Builtin::ListRange),
                args,
                ..
            }) => {
                let n = facts.int(args[1])?.checked_sub(facts.int(args[0])?)?;
                if !(1..=1 << 22).contains(&n) {
                    return None;
                }
                n.to_string()
            }
            _ if f
                .params
                .iter()
                .position(|&v| v == input)
                .is_some_and(|i| f.borrows.has(i))
                && f.kind(input) == Kind::Value =>
            {
                format!("rift_list_len({input})")
            }
            _ => return None,
        };
        for (j, &list) in header.params.iter().enumerate() {
            let root = initial.args[j];
            let out = back.args[j];
            // A loop may also carry a list in a field of a fresh record.
            if let (
                Some(Op::MakeRecord { fields }),
                Some(Op::UpdateRecord {
                    base,
                    values,
                    positions,
                }),
            ) = (facts.def(root), facts.def(out))
                && *base == list
                && facts.uses[root.0 as usize] == 1
            {
                for (&value, &pos) in values.iter().zip(positions.iter()) {
                    if let Some(&Op::Box { a }) = facts.def(fields[pos as usize])
                        && let Some(start) = facts.int(a)
                        && positions.iter().filter(|&&p| p == pos).count() == 1
                    {
                        self.field_remainder(facts, list, pos, start, value);
                    }
                    if let Some(&Op::ListPush { list: src, .. }) = facts.def(value)
                        && matches!(facts.def(src), Some(Op::TakeField{record,index}) if *record==list && *index==pos)
                    {
                        self.reserve_push(f, facts, fields[pos as usize], src, value, &capacity);
                    }
                }
            } else {
                self.reserve_push(f, facts, root, list, out, &capacity);
            }
        }
        Some(())
    }

    // The initial field lies in [0,d). Each subsequent record writes
    // the remainder of that field plus a nonnegative term at most d.
    // Retain the original checked addition before reducing the sum.
    fn field_remainder(
        &mut self,
        facts: &Facts,
        record: Val,
        index: u16,
        start: i64,
        result: Val,
    ) -> Option<()> {
        let &Op::IntArith {
            kind: IntKind::I64,
            op: Arith::Rem,
            a,
            b,
            ..
        } = facts.def(result)?
        else {
            return None;
        };
        let &Op::IntArith {
            op: Arith::Add,
            a: x,
            b: y,
            ..
        } = facts.def(a)?
        else {
            return None;
        };
        let field = |v| matches!(facts.def(v),Some(Op::FieldNumber{record:r,index:i}) if *r==record && *i==index);
        let term = if field(x) {
            y
        } else if field(y) {
            x
        } else {
            return None;
        };
        let d = facts.int(b)?;
        if (0..d).contains(&start) && upper(facts, None, term, 8)? <= d {
            self.code
                .insert(result, format!("{result} = {a} >= {b} ? {a} - {b} : {a};"));
        }
        Some(())
    }

    fn reserve_push(
        &mut self,
        f: &Func,
        facts: &Facts,
        root: Val,
        list: Val,
        out: Val,
        capacity: &str,
    ) {
        let Some(&Op::ListPush { list: src, value }) = facts.def(out) else {
            return;
        };
        if src != list
            || !matches!(facts.def(root),Some(Op::MakeList{items}) if items.is_empty())
            || !matches!(f.kind(value), Kind::Int(IntKind::I64) | Kind::F64)
            || facts.uses[root.0 as usize] != 1
        {
            return;
        }
        let kind = list_kind_of(f.kind(value));
        self.code.insert(root,format!("{{ int64_t _n = {capacity}; {root} = _n > 0 && _n <= 4194304 ? rift_val_list(rift_list_alloc({kind}, _n)) : rift_val_list(rift_list_alloc(LK_EMPTY, 0)); }}"));
    }
}

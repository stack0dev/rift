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

/// The room that a list gets before a loop appends to it.
#[derive(Clone, Copy)]
pub(super) struct Room {
    items: Items,
    /// The C name of the kind of the list.
    kind: &'static str,
}

/// How many items a loop appends.
#[derive(Clone, Copy)]
enum Items {
    Count(i64),
    /// As many as the borrowed list of a parameter has.
    LengthOf(Val),
}

// The length of a list the loop reads: a constant range, or a borrowed parameter.
fn range_or_param_length(f: &Func, facts: &Facts, input: Val) -> Option<Items> {
    if let Some(Op::CallExtern {
        builtin: Some(vm::Builtin::ListRange),
        args,
        ..
    }) = facts.def(input)
    {
        let n = facts.int(args[1])?.checked_sub(facts.int(args[0])?)?;
        return (1..=1 << 22).contains(&n).then_some(Items::Count(n));
    }
    let borrowed = (f.params.iter().position(|&v| v == input)).is_some_and(|i| f.borrows.has(i));
    (borrowed && f.kind(input) == Kind::Value).then_some(Items::LengthOf(input))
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
            rel: Rel::Lt, a, b, ..
        } = facts.def(*cond)?
        else {
            return None;
        };
        let mut last = then.block.0 as usize;
        let End::Jump(first) = &f.blocks[last].end else {
            return None;
        };
        let mut back = first;
        // A range loop counts in a block of its own, unless `cases` joined the two.
        if back.block.0 as usize != bi {
            last = back.block.0 as usize;
            let End::Jump(next) = &f.blocks[last].end else {
                return None;
            };
            back = next;
        }
        if back.block.0 as usize != bi {
            return None;
        }
        let [x, y] = facts.incoming[bi].as_slice() else {
            return None;
        };
        let initial = if x.0 == last { y.1 } else { x.1 };
        // The largest value of a counter that starts at zero or more.
        let mut counter = None;
        let capacity = match *facts.def(b)? {
            Op::Const(Const::Int(end)) => {
                let i = header.params.iter().position(|&v| v == a)?;
                let start = facts.int(initial.args[i])?;
                let &Op::IntArith {
                    op: Arith::Add,
                    a: from,
                    b: step,
                    ..
                } = facts.def(back.args[i])?
                else {
                    return None;
                };
                let n = end.checked_sub(start)?;
                if from != a || facts.int(step)? != 1 || !(1..=1 << 22).contains(&n) {
                    return None;
                }
                counter = (start >= 0).then_some((a, end - 1));
                Items::Count(n)
            }
            Op::ListLen { list: input } => range_or_param_length(f, facts, input)?,
            _ => return None,
        };
        for (j, &list) in header.params.iter().enumerate() {
            let root = initial.args[j];
            let out = back.args[j];
            // The test runs once more than the body, with the counter at its end.
            let in_test = |v| header.insts.iter().any(|i| i.dst == Some(v));
            if self.code.contains_key(&out) {
                continue;
            }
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
                        && !in_test(value)
                    {
                        let before = |v| matches!(facts.def(v),Some(Op::FieldNumber{record,index}) if *record==list && *index==pos);
                        self.remainder(facts, counter, before, start, value);
                    }
                    if let Some(&Op::ListPush { list: src, .. }) = facts.def(value)
                        && matches!(facts.def(src), Some(Op::TakeField{record,index}) if *record==list && *index==pos)
                    {
                        self.reserve_push(f, facts, fields[pos as usize], src, value, capacity);
                    }
                }
            } else if let Some(start) = facts.int(root)
                && !in_test(out)
            {
                self.remainder(facts, counter, |v| v == list, start, out);
            } else {
                self.reserve_push(f, facts, root, list, out, capacity);
            }
        }
        Some(())
    }

    /// Whether the value has code that a plan wrote for it.
    pub(in crate::aot_c) fn has_code(&self, v: Val) -> bool {
        self.code.contains_key(&v)
    }

    /// Takes the reservations of the plan `before`, which was made for the same function
    /// with loops of fewer blocks. `origin` has, for each value now, the value it was then.
    /// The lists, and the parameters whose lengths they get, come before the loops.
    pub(in crate::aot_c) fn keep_reserved(&mut self, before: &Plan, origin: &[Option<Val>]) {
        let now = |v: Val| {
            let at = origin.iter().position(|&o| o == Some(v))?;
            Some(Val(at as u32))
        };
        for (&list, &room) in &before.reserved {
            let items = match room.items {
                Items::Count(_) => Some(room.items),
                Items::LengthOf(input) => now(input).map(Items::LengthOf),
            };
            if let (Some(list), Some(items)) = (now(list), items)
                && !self.code.contains_key(&list)
            {
                self.make_with_room(list, Room { items, ..room });
            }
        }
    }

    // The initial number lies in [0,d). Each pass writes the remainder
    // of the one before it plus a nonnegative term at most d.
    // Retain the original checked addition before reducing the sum.
    fn remainder(
        &mut self,
        facts: &Facts,
        counter: Option<(Val, i64)>,
        before: impl Fn(Val) -> bool,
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
        let term = if before(x) {
            y
        } else if before(y) {
            x
        } else {
            return None;
        };
        let d = facts.int(b)?;
        if (0..d).contains(&start) && upper(facts, counter, term, 8)? <= d {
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
        items: Items,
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
        self.make_with_room(root, Room { items, kind });
    }

    fn make_with_room(&mut self, root: Val, room: Room) {
        let Room { items, kind } = room;
        let capacity = match items {
            Items::Count(n) => n.to_string(),
            Items::LengthOf(list) => format!("rift_list_len({list})"),
        };
        self.reserved.insert(root, room);
        self.code.insert(root,format!("{{ int64_t _n = {capacity}; {root} = _n > 0 && _n <= 4194304 ? rift_val_list(rift_list_alloc({kind}, _n)) : rift_val_list(rift_list_alloc(LK_EMPTY, 0)); }}"));
    }
}

// A counted loop may append several items on every pass. The append
// chain must start with an empty list and be its only use inside the loop.
pub(super) struct Fill<'a> {
    pub entry: usize,
    pub header: &'a tir::Block,
    pub body: &'a tir::Block,
    pub counter: Val,
    pub n: i64,
    pub root: Val,
    pub list: Val,
    pub result: Val,
}

impl Fill<'_> {
    pub(super) fn emit(&self, plan: &mut Plan, f: &Func, facts: &Facts) -> Option<()> {
        let Self {
            entry,
            header,
            body,
            counter,
            n,
            root,
            list,
            result,
        } = *self;
        if !matches!(facts.def(root),Some(Op::MakeList{items}) if items.is_empty())
            || facts.uses[root.0 as usize] != 1
            || !matches!(f.blocks[entry].end, End::Jump(_))
            || !f.blocks[entry].insts.iter().any(|i| i.dst == Some(root))
        {
            return None;
        }
        let mut pushes = Vec::new();
        let mut last = list;
        for inst in header.insts.iter().chain(&body.insts) {
            if let Op::ListPush { list: src, value } = inst.op
                && src == last
            {
                let d = inst.dst?;
                if facts.uses[d.0 as usize] != 1
                    || !matches!(f.kind(value), Kind::Int(IntKind::I64) | Kind::Bool)
                {
                    return None;
                }
                pushes.push((src, d, value));
                last = d;
            } else {
                let mut reads = false;
                inst.op.each_operand(|v, _| reads |= v == list);
                if reads {
                    return None;
                }
            }
        }
        let &(_, first, first_value) = pushes.first()?;
        if last != result || !body.insts.iter().any(|i| i.dst == Some(first)) {
            return None;
        }
        let width = pushes.len();
        let total = n.checked_mul(width as i64)?;
        let kind = f.kind(first_value);
        let bytes = if kind == Kind::Bool { 1 } else { 8 };
        if total > 64 * 1024 * 1024 / bytes || pushes.iter().any(|&(_, _, v)| f.kind(v) != kind) {
            return None;
        }

        // Narrow only temporary I64 arrays. No reference to their storage
        // can escape. All readers are after the final loop test.
        if kind == Kind::Int(IntKind::I64)
            && pushes
                .iter()
                .all(|&(_, _, v)| fits_i32(facts, v, counter, n))
            && let Some(reads) = self.readers(f, facts, total)
        {
            let _ = writeln!(plan.declarations, "  int32_t *_packed_{list};");
            plan.code.insert(root,format!("_packed_{list} = malloc({total} * sizeof(int32_t)); if (!_packed_{list}) rift_trap(\"out of memory\");"));
            for (offset, &(_, d, value)) in pushes.iter().enumerate() {
                plan.code.insert(
                    d,
                    format!("_packed_{list}[{counter} * {width} + {offset}] = (int32_t){value};"),
                );
            }
            plan.code.extend(reads);
            plan.packed.insert(list);
            return Some(());
        }
        let elem = if kind == Kind::Bool {
            "uint8_t"
        } else {
            "uint64_t"
        };
        let lk = list_kind_of(kind);
        // The loop makes `n` passes and nothing reads the list before its end, so the
        // length is written once.
        let len = total.max(0);
        plan.code.insert(
            root,
            format!("{{ RiftList *_new = rift_list_alloc({lk}, {total}); _new->len = {len}; {root} = rift_val_list(_new); }}"),
        );
        for (offset, &(src, d, value)) in pushes.iter().enumerate() {
            let index = format!("{counter} * {width} + {offset}");
            plan.code.insert(d,format!("{{ RiftList *_dst = {src}.data.p; (({elem} *)_dst->data)[{index}] = ({elem}){value}; {d} = {src}; }}"));
        }
        Some(())
    }

    fn readers(&self, f: &Func, facts: &Facts, total: i64) -> Option<BTreeMap<Val, String>> {
        let list = self.list;
        let mut uses = 1; // First push.
        let mut code = BTreeMap::new();
        for i in f.blocks.iter().flat_map(|b| &b.insts) {
            match i.op {
                Op::Drop { a } if a == list => {}
                Op::ListGet { list: v, index } if v == list => {
                    let d = i.dst?;
                    code.insert(d,format!("if ((uint64_t){index} >= {total}ULL) rift_trap(\"list index out of range\"); {d} = _packed_{list}[{index}];"));
                }
                Op::ListLen { list: v } if v == list => {
                    let d = i.dst?;
                    code.insert(d, format!("{d} = {total}LL;"));
                }
                _ => continue,
            }
            uses += 1;
        }
        (uses == facts.uses[list.0 as usize]).then_some(code)
    }
}

// A signed remainder has smaller magnitude than its divisor, even
// when the dividend is negative. Keep the original arithmetic and stops.
fn fits_i32(facts: &Facts, v: Val, counter: Val, n: i64) -> bool {
    match facts.def(v) {
        Some(Op::Const(Const::Int(k))) => i32::try_from(*k).is_ok(),
        Some(Op::IntArith {
            op: Arith::Rem, b, ..
        }) => facts
            .int(*b)
            .is_some_and(|d| (1..=1 << 31).contains(&d.unsigned_abs())),
        _ => upper(facts, Some((counter, n - 1)), v, 8).is_some_and(|max| max <= i32::MAX as i64),
    }
}

//! Local specializations for the hosted C backend. Leave the shared typed form intact.
//! A replacement must consume the same owned operands as the original instructions.
use super::*;
use tir::Inst;
mod fusion;
mod lists;
mod maps;
mod ranges;
mod split;
mod stream;
mod trees;

#[derive(Default)]
pub(super) struct Plan {
    code: BTreeMap<Val, String>,
    regions: BTreeSet<Val>,
    pub(super) trees: BTreeSet<trees::Tree>,
    pub(super) tree_builder: bool,
    pub(super) json_pool: bool,
    pub(super) searches: BTreeSet<Val>,
    omit_drop: BTreeSet<Val>,
    packed: BTreeSet<Val>,
    splits: BTreeSet<Val>,
    pub(super) declarations: String,
}

struct Facts<'a> {
    defs: Vec<Option<&'a Op>>,
    uses: Vec<usize>,
    incoming: Vec<Vec<(usize, &'a Target)>>,
}

impl<'a> Facts<'a> {
    fn collect(f: &'a Func) -> Self {
        let mut defs = vec![None; f.kinds.len()];
        let mut uses = vec![0; f.kinds.len()];
        let mut incoming = vec![Vec::new(); f.blocks.len()];
        let mut count = |v: Val, _| uses[v.0 as usize] += 1;
        for (i, b) in f.blocks.iter().enumerate() {
            for inst in &b.insts {
                if let Some(d) = inst.dst {
                    defs[d.0 as usize] = Some(&inst.op);
                }
                inst.op.each_operand(&mut count);
            }
            b.end.each_operand(&mut count);
            for t in b.end.each_target() {
                incoming[t.block.0 as usize].push((i, t));
            }
        }
        Self {
            defs,
            uses,
            incoming,
        }
    }

    fn def(&self, v: Val) -> Option<&Op> {
        self.defs[v.0 as usize]
    }

    fn int(&self, v: Val) -> Option<i64> {
        match self.def(v)? {
            Op::Const(Const::Int(n)) => Some(*n),
            _ => None,
        }
    }
}

impl Plan {
    pub(super) fn new(f: &Func, owner: SymbolId, funcs: &BTreeMap<SymbolId, &Func>) -> Self {
        let facts = Facts::collect(f);
        let mut plan = Self::default();
        plan.splits_and_numbers(f, &facts);
        plan.private_values(f, &facts);
        plan.ranges(f, &facts);
        plan.read_only_json(f);
        for (bi, block) in f.blocks.iter().enumerate() {
            plan.code_points(f, &facts, bi);
            plan.counted_loop(f, &facts, bi, funcs);
            plan.reserve(f, &facts, bi);
            for (i, inst) in block.insts.iter().enumerate() {
                let Some(d) = inst.dst else { continue };
                if let Op::Call { .. } = inst.op
                    && !plan.code.contains_key(&d)
                {
                    if facts.uses[d.0 as usize] == 2 {
                        plan.map_fold(&facts, funcs, &block.insts[i..]);
                    }
                    plan.fold_sum(&facts, funcs, inst);
                }
                match &inst.op {
                    // Only index a text defined by an instruction in another
                    // block. Parameters can change on an edge without running
                    // the invalidation in emit. A local definition in this
                    // block would reset the index on every pass.
                    Op::CallExtern {
                        builtin:
                            Some(
                                kind @ (vm::Builtin::TextContains
                                | vm::Builtin::TextFind
                                | vm::Builtin::TextFindFrom),
                            ),
                        args,
                        ..
                    } if facts.def(args[0]).is_some()
                        && !block.insts.iter().any(|op| op.dst == Some(args[0])) =>
                    {
                        let (text, part) = (args[0], args[1]);
                        if plan.searches.is_empty() {
                            plan.declarations.push_str("  RiftSearch _search = {0};\n");
                        }
                        plan.searches.insert(text);
                        let code = if *kind == vm::Builtin::TextContains {
                            format!(
                                "{d} = rift_search_lookup(&_search, &{text}, {part}, 0) != SIZE_MAX;"
                            )
                        } else {
                            let from = args.get(2).map_or_else(|| "0".into(), |v| vname(*v));
                            format!("{d} = rift_search_find(&_search, &{text}, {part}, {from});")
                        };
                        plan.code.insert(d, code);
                    }
                    // Lowering boxes each element of a literal. Recover the flat
                    // layout used by list_push when all elements are integers.
                    Op::MakeList { items } if !items.is_empty() => {
                        let unboxed = items
                            .iter()
                            .map(|&item| match facts.def(item) {
                                Some(&Op::Box { a }) if matches!(f.kind(a), Kind::Int(_)) => {
                                    Some(a)
                                }
                                _ => None,
                            })
                            .collect::<Option<Vec<_>>>();
                        if let Some(values) = unboxed
                            && values.iter().all(|&v| f.kind(v) == f.kind(values[0]))
                        {
                            let mut code = String::new();
                            emit_list(&mut code, f, d, &values);
                            plan.code.insert(d, code);
                        }
                    }
                    // Decode before the source can be released or mutated.
                    Op::CallExtern {
                        builtin: Some(vm::Builtin::BytesSlice),
                        args,
                        ..
                    } if facts.uses[d.0 as usize] == 2 => {
                        let mut tail = block.insts[i + 1..]
                            .iter()
                            .filter(|i| !matches!(i.op, Op::Step));
                        if let Some(Inst {
                            dst: Some(text),
                            op:
                                Op::CallExtern {
                                    builtin: Some(vm::Builtin::TextOfBytesLossy),
                                    args: input,
                                    ..
                                },
                            ..
                        }) = tail.next()
                            && input[0] == d
                            && matches!(tail.next().map(|i| &i.op),Some(Op::Drop{a}) if *a == d)
                        {
                            plan.code.insert(d, String::new());
                            plan.code.insert(
                                *text,
                                format!(
                                    "{text} = rift_decode_slice({}, {}, {});",
                                    args[0], args[1], args[2]
                                ),
                            );
                            plan.omit_drop.insert(d);
                        }
                    }
                    Op::CallExtern {
                        builtin: Some(vm::Builtin::MapGetOr),
                        ..
                    } => {
                        plan.map_update(f, &facts, &block.insts, i);
                    }
                    Op::Call {
                        func, args, proved, ..
                    } if facts.uses[d.0 as usize] == 2
                        && let Some(read) = consumed_here(&block.insts[i + 1..], d, funcs)
                        && let Some(make) = funcs.get(func)
                        && builder(make) =>
                    {
                        if plan
                            .tree_pair(make, d, args, *proved, read, funcs)
                            .is_some()
                        {
                            continue;
                        }
                        let mut actual = format!("&_pool_{d}, {proved}");
                        for arg in args {
                            let _ = write!(actual, ", {arg}");
                        }
                        plan.regions.insert(d);
                        plan.code.insert(
                            d,
                            format!(
                                "RiftRegion *_pool_{d} = NULL; {d} = {}_in({actual});",
                                fn_cname(*func)
                            ),
                        );
                    }
                    Op::Concat { a, b } if facts.uses[d.0 as usize] == 2 => {
                        if let [
                            Inst {
                                dst: Some(last),
                                op: Op::Concat { a: mid, b: c },
                                ..
                            },
                            Inst {
                                op: Op::Drop { a: dead },
                                ..
                            },
                            ..,
                        ] = &block.insts[i + 1..]
                            && *mid == d
                            && *dead == d
                            && !plan.code.contains_key(&d)
                        {
                            plan.code.insert(d, String::new());
                            plan.code
                                .insert(*last, format!("{last} = rift_concat3({a}, {b}, {c});"));
                            plan.omit_drop.insert(d);
                        }
                    }
                    Op::CallValue { f: fv, args } => {
                        let original = match facts.def(*fv) {
                            Some(Op::Dup { a }) => *a,
                            _ => *fv,
                        };
                        if let Some(Op::MakeClosure { index, .. }) = facts.def(original) {
                            let callee = box_lam_cname(owner, *index);
                            let args_contain_original = args.contains(&original);
                            let n = args.len();
                            let args = args
                                .iter()
                                .map(|&a| box_expr(f.kind(a), a))
                                .collect::<Vec<_>>()
                                .join(", ");
                            let argv = if n == 0 {
                                "NULL".into()
                            } else {
                                format!("(RiftVal[]){{{args}}}")
                            };
                            // The original is live across an immediately adjacent call.
                            let borrow = !args_contain_original
                                && original != *fv
                                && facts.uses[fv.0 as usize] == 1
                                && i > 0
                                && block.insts[i - 1].dst == Some(*fv);
                            let (target, release) = if borrow {
                                plan.code.insert(*fv, String::new());
                                (original, String::new())
                            } else {
                                (*fv, format!("rift_drop({fv});"))
                            };
                            plan.code.insert(d, format!("{{ RiftFunc *_fn = (RiftFunc *){target}.data.p; {d} = {callee}(_fn->caps, _fn->n_caps, {argv}, {n}); {release} }}"));
                        }
                    }
                    _ => {}
                }
            }
        }
        plan.stream(f, &facts);
        plan
    }

    pub(super) fn emit(&self, out: &mut String, inst: &Inst) -> bool {
        // Reset before any replacement code, including fused definitions.
        let source = match inst.op {
            Op::Drop { a } => Some(a),
            _ => inst.dst,
        };
        if let Some(v) = source
            && self.searches.contains(&v)
        {
            let _ = writeln!(
                out,
                "  if (_search.source == &{v}) rift_search_reset(&_search);"
            );
        }
        if let Some(d) = inst.dst
            && let Some(code) = self.code.get(&d)
        {
            if !code.is_empty() {
                let _ = writeln!(out, "  {code}");
            }
            return true;
        }
        if let Op::Drop { a } = inst.op
            && self.packed.contains(&a)
        {
            let _ = writeln!(out, "  free(_packed_{a});");
            return true;
        }
        if let Op::Drop { a } = inst.op
            && self.splits.contains(&a)
        {
            let _ = writeln!(out, "  rift_split_free(&_split_{a}); rift_drop({a});");
            return true;
        }
        if let Op::Drop { a } = inst.op
            && self.regions.contains(&a)
        {
            let _ = writeln!(out, "  rift_region_free(_pool_{a});");
            return true;
        }
        matches!(inst.op, Op::Drop{a} if self.omit_drop.contains(&a))
    }
}

impl Plan {
    // A positive countdown appends the same byte on every pass.
    // Execute the first pass at its original site so that a zero count
    // skips the byte read and a bad index still stops before the append.
    fn repeat_byte(
        &mut self,
        header: &tir::Block,
        body: &tir::Block,
        back: &Target,
        counter: Val,
        facts: &Facts,
    ) -> Option<()> {
        if header.params.len() != 2
            || !header
                .insts
                .iter()
                .all(|i| matches!(i.op, Op::Step | Op::Const(_) | Op::Compare { .. }))
        {
            return None;
        }
        let n = header.params.iter().position(|&v| v == counter)?;
        let decrement = back.args[n];
        let out = back.args[1 - n];
        let &Op::IntArith {
            op: Arith::Sub,
            a,
            b,
            ..
        } = facts.def(decrement)?
        else {
            return None;
        };
        let &Op::BytesPush { bytes, byte } = facts.def(out)? else {
            return None;
        };
        if a != counter
            || facts.int(b)? != 1
            || bytes != header.params[1 - n]
            || facts.uses[decrement.0 as usize] != 1
            || facts.uses[out.0 as usize] != 1
        {
            return None;
        }
        // Every other operand must be independent of both loop parameters.
        // The allowed operations have no effects after their first success.
        for i in &body.insts {
            if i.dst == Some(out) || i.dst == Some(decrement) {
                continue;
            }
            if !matches!(
                i.op,
                Op::Step | Op::Const(_) | Op::IntArith { .. } | Op::BytesGet { .. }
            ) {
                return None;
            }
            let mut varies = false;
            i.op.each_operand(|v, _| varies |= v == bytes || v == counter);
            if varies {
                return None;
            }
        }
        self.code.insert(
            out,
            format!("{out} = rift_bytes_repeat({bytes}, {byte}, {counter});"),
        );
        self.code.insert(decrement, format!("{decrement} = 0;"));
        Some(())
    }

    // A single entry edge and one straight-line back edge. The loop counter
    // increases by one. Only the true edge of the test reaches the body.
    fn counted_loop(
        &mut self,
        f: &Func,
        facts: &Facts,
        bi: usize,
        funcs: &BTreeMap<SymbolId, &Func>,
    ) -> Option<()> {
        let header = &f.blocks[bi];
        let End::Branch { cond, then, .. } = &header.end else {
            return None;
        };
        let body_id = then.block.0 as usize;
        let body = &f.blocks[body_id];
        let End::Jump(back) = &body.end else {
            return None;
        };
        if back.block.0 as usize != bi
            || facts.incoming[body_id].len() != 1
            || !then.args.is_empty()
        {
            return None;
        }
        let [left, right] = facts.incoming[bi].as_slice() else {
            return None;
        };
        let &(entry, init) = if left.0 == body_id { right } else { left };
        let &Op::Compare {
            kind: Kind::Int(IntKind::I64),
            rel,
            a: counter,
            b,
        } = facts.def(*cond)?
        else {
            return None;
        };
        if rel == Rel::Gt && facts.int(b) == Some(0) {
            return self.repeat_byte(header, body, back, counter, facts);
        }
        // A zero-argument function can name a constant. Keep the call.
        let bound = match facts.def(b)? {
            Op::Call { func, args, .. } if args.is_empty() => {
                let [block] = funcs.get(func)?.blocks.as_slice() else {
                    return None;
                };
                let End::Return(ret) = block.end else {
                    return None;
                };
                let inst = block.insts.last()?;
                let Op::Const(Const::Int(n)) = inst.op else {
                    return None;
                };
                if inst.dst != Some(ret) {
                    return None;
                }
                n
            }
            _ => facts.int(b)?,
        };
        let n = match rel {
            Rel::Lt => bound,
            Rel::Le => bound.checked_add(1)?,
            _ => return None,
        };
        let i = header.params.iter().position(|&v| v == counter)?;
        let next = back.args[i];
        let &Op::IntArith {
            op: Arith::Add,
            a,
            b,
            ..
        } = facts.def(next)?
        else {
            return None;
        };
        if a != counter || facts.int(b)? != 1 || facts.int(init.args[i])? != 0 || n <= 0 {
            return None;
        }
        for (j, &v) in header.params.iter().enumerate() {
            let result = back.args[j];
            match facts.def(result) {
                // By induction the accumulator stays in [0,d). One subtraction
                // suffices if each increment is also in [0,d]. Keep the checked add.
                Some(&Op::IntArith {
                    op: Arith::Rem,
                    kind: IntKind::I64,
                    a,
                    b,
                    ..
                }) => {
                    let Some(&Op::IntArith {
                        op: Arith::Add,
                        a: x,
                        b: y,
                        ..
                    }) = facts.def(a)
                    else {
                        continue;
                    };
                    let term = if x == v {
                        y
                    } else if y == v {
                        x
                    } else {
                        continue;
                    };
                    if let Some(d) = facts.int(b)
                        && let Some(start) = facts.int(init.args[j])
                        && (0..d).contains(&start)
                        && let Some(max) = upper(facts, Some((counter, n - 1)), term, 8)
                        && max <= d
                    {
                        self.code
                            .insert(result, format!("{result} = {a} >= {b} ? {a} - {b} : {a};"));
                    }
                }
                // The buffer starts empty and has exactly one push per pass.
                // No other use can retain a snapshot before the next write.
                // Limit the reservation in case the loop stops early.
                Some(&Op::BytesPush { bytes, byte }) if bytes == v && n <= 64 * 1024 * 1024 => {
                    let root = init.args[j];
                    if !matches!(
                        facts.def(root),
                        Some(Op::CallExtern {
                            builtin: Some(vm::Builtin::BytesEmpty),
                            ..
                        })
                    ) || !matches!(f.blocks[entry].end, End::Jump(_))
                        || facts.uses[root.0 as usize] != 1
                        || facts.uses[result.0 as usize] != 1
                        || !f.blocks[entry]
                            .insts
                            .iter()
                            .any(|inst| inst.dst == Some(root))
                        || !body.insts.iter().any(|inst| inst.dst == Some(result))
                    {
                        continue;
                    }
                    let mut other_use = false;
                    for inst in header.insts.iter().chain(&body.insts) {
                        if inst.dst != Some(result) {
                            inst.op.each_operand(|a, _| other_use |= a == v);
                        }
                    }
                    body.end.each_operand(|a, _| other_use |= a == v);
                    if other_use {
                        continue;
                    }
                    self.code.insert(
                        root,
                        format!("{root} = rift_val_bytes(rift_bytes_alloc({n}LL));"),
                    );
                    self.code.insert(result, format!("{{ RiftBytes *_buf = (RiftBytes *){bytes}.data.p; _buf->data[{counter}] = {byte}; _buf->len = {counter} + 1; {result} = {bytes}; }}"));
                }
                Some(&Op::ListPush { list, value })
                    if list == v
                        && header.params.len() == 2
                        && n <= i32::MAX as i64
                        && matches!(facts.def(init.args[j]),Some(Op::MakeList{items}) if items.is_empty())
                        && matches!(facts.def(value), Some(Op::Const(Const::Bool(_))))
                        && header
                            .insts
                            .iter()
                            .all(|inst| matches!(inst.op, Op::Const(_) | Op::Compare { .. }))
                        && body.insts.iter().all(|inst| {
                            matches!(inst.op, Op::Step | Op::Const(_))
                                || inst.dst == Some(result)
                                || inst.dst == Some(next)
                        }) =>
                {
                    self.code.insert(result, format!("{{ RiftList *_fill = rift_list_alloc(LK_BOOL, {n}); memset(_fill->data, {value}, {n}); _fill->len = {n}; rift_drop({list}); {result} = rift_val_list(_fill); }}"));
                    self.code.insert(next, format!("{next} = {n}LL;"));
                }
                Some(Op::ListPush { .. }) => {
                    let fill = ranges::Fill {
                        entry,
                        header,
                        body,
                        counter,
                        n,
                        root: init.args[j],
                        list: v,
                        result,
                    };
                    fill.emit(self, f, facts);
                }
                _ => {}
            }
        }
        Some(())
    }
}

// Return an inclusive upper bound only for nonnegative expressions.
// Bound the walk even for a graph with repeated shared operands.
fn upper(facts: &Facts, induction: Option<(Val, i64)>, v: Val, depth: usize) -> Option<i64> {
    if let Some((counter, max)) = induction
        && v == counter
    {
        return Some(max);
    }
    if depth == 0 {
        return None;
    }
    let bound = |x| upper(facts, induction, x, depth - 1);
    match *facts.def(v)? {
        Op::Const(Const::Int(n)) if n >= 0 => Some(n),
        Op::ListGet { list, .. } => {
            let Op::CallExtern {
                builtin: Some(vm::Builtin::ListRange),
                args,
                ..
            } = facts.def(list)?
            else {
                return None;
            };
            let start = facts.int(args[0])?;
            let end = facts.int(args[1])?;
            if start < 0 || end <= start {
                return None;
            }
            Some(end - 1)
        }
        Op::IntArith {
            kind: IntKind::I64,
            op: Arith::Rem,
            a,
            b,
            ..
        } => {
            let max = bound(a)?;
            let d = facts.int(b)?;
            if d <= 0 {
                return None;
            }
            Some(max.min(d - 1))
        }
        Op::IntArith {
            kind: IntKind::I64,
            op: Arith::Mul,
            a,
            b,
            ..
        } => bound(a)?.checked_mul(bound(b)?),
        Op::IntArith {
            kind: IntKind::I64,
            op: Arith::Add,
            a,
            b,
            ..
        } => bound(a)?.checked_add(bound(b)?),
        _ => None,
    }
}

// A builder cannot insert a foreign allocation, retain a node, or drop one.
// A reader can inspect nodes through borrows but cannot save or return them.
pub(super) fn builder(f: &Func) -> bool {
    let mut recursive = false;
    let mut allocates = false;
    f.ret == Kind::Value
        && f.params.iter().all(|&v| f.kind(v) != Kind::Value)
        && f.blocks
            .iter()
            .flat_map(|b| &b.insts)
            .all(|inst| match &inst.op {
                Op::Step
                | Op::Const(_)
                | Op::Compare { .. }
                | Op::IntArith { .. }
                | Op::Box { .. } => true,
                Op::Call { func, .. } if *func == f.symbol => {
                    recursive = true;
                    true
                }
                Op::MakeVariant { values, .. } => {
                    allocates |= !values.is_empty();
                    true
                }
                _ => false,
            })
        && recursive
        && allocates
}

fn reader(f: &Func) -> bool {
    f.ret != Kind::Value
        && f.params
            .iter()
            .enumerate()
            .all(|(i, &v)| f.kind(v) != Kind::Value || f.borrows.has(i))
        && f.blocks
            .iter()
            .flat_map(|b| &b.insts)
            .all(|inst| match &inst.op {
                Op::Step
                | Op::Const(_)
                | Op::Compare { .. }
                | Op::IntArith { .. }
                | Op::TagIs { .. }
                | Op::Borrow {
                    part: Part::Payload(_),
                    ..
                }
                | Op::PayloadNumber { .. } => true,
                Op::Call { func, .. } => *func == f.symbol,
                _ => false,
            })
}

// Both uses must follow the construction in this block. A loop can then
// release all nodes before its back edge. Other calls keep normal ownership.
fn consumed_here<'a>(
    tail: &'a [Inst],
    d: Val,
    funcs: &BTreeMap<SymbolId, &Func>,
) -> Option<&'a Inst> {
    let [
        Inst { op: Op::Step, .. },
        read,
        Inst {
            op: Op::Drop { a }, ..
        },
        ..,
    ] = tail
    else {
        return None;
    };
    let Op::Call {
        args,
        func,
        borrows,
        ..
    } = &read.op
    else {
        return None;
    };
    (*a == d
        && args
            .iter()
            .enumerate()
            .any(|(i, &arg)| arg == d && borrows.has(i))
        && reader(funcs.get(func)?))
    .then_some(read)
}

// Turn a tail sum into a checked accumulator. The body can only call
// itself with a smaller nonnegative argument. Every leaf of a recursive
// call is nonnegative. Reassociation therefore preserves overflow, and
// no other operation in the body can stop or have an observable effect.
pub(super) fn tail_sum(f: &Func, name: &str) -> Option<String> {
    let [n] = f.params.as_slice() else {
        return None;
    };
    if f.kind(*n) != Kind::Int(IntKind::I64) || f.ret != f.kind(*n) || f.blocks.len() != 3 {
        return None;
    }
    let facts = Facts::collect(f);
    let head = &f.blocks[0];
    let End::Branch { cond, then, els } = &head.end else {
        return None;
    };
    let base = &f.blocks[then.block.0 as usize];
    let rec = &f.blocks[els.block.0 as usize];
    let &Op::Compare { rel, a, b, .. } = facts.def(*cond)? else {
        return None;
    };
    if a != *n
        || !base.insts.is_empty()
        || base.end != End::Return(*n)
        || !head
            .insts
            .iter()
            .all(|i| matches!(i.op, Op::Const(_) | Op::Compare { .. }))
    {
        return None;
    }
    let limit = match rel {
        Rel::Lt => facts.int(b)?,
        Rel::Le => facts.int(b)?.checked_add(1)?,
        _ => return None,
    };
    let End::Return(sum) = rec.end else {
        return None;
    };
    let &Op::IntArith {
        op: Arith::Add,
        a,
        b,
        ..
    } = facts.def(sum)?
    else {
        return None;
    };
    let step = |v| {
        let Op::Call { func, args, .. } = facts.def(v)? else {
            return None;
        };
        let [arg] = args.as_slice() else { return None };
        let &Op::IntArith {
            op: Arith::Sub,
            a,
            b,
            ..
        } = facts.def(*arg)?
        else {
            return None;
        };
        let delta = facts.int(b)?;
        (*func == f.symbol && a == *n && (1..=limit).contains(&delta)).then_some((delta, *arg))
    };
    let (x, xarg) = step(a)?;
    let (y, yarg) = step(b)?;
    if a == b
        || !rec.insts.iter().all(|i| {
            matches!(i.op, Op::Const(_) | Op::Step)
                || i.dst.is_some_and(|v| [xarg, yarg, a, b, sum].contains(&v))
        })
    {
        return None;
    }
    Some(format!(
        r#"  int64_t acc = 0;
  while ({n} >= {limit}LL) {{
    int64_t part = {name}(false, {n} - {x}LL);
    if (__builtin_add_overflow(acc, part, &acc)) rift_trap("integer overflow");
    {n} -= {y}LL;
  }}
  if (__builtin_add_overflow(acc, {n}, &acc)) rift_trap("integer overflow");
  return acc;
}}

"#
    ))
}

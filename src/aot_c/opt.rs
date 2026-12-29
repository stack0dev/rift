//! Local specializations for the hosted C backend. Leave the shared typed form intact.
//! A replacement must consume the same owned operands as the original instructions.
use super::*;
use tir::Inst;
mod arrays;
mod bounded;
mod buffers;
mod exit;
mod fusion;
mod lists;
mod maps;
mod pushes;
mod ranges;
mod records;
mod returns;
mod skip;
mod split;
mod stream;
mod trees;
pub(super) use bounded::Bounded;
pub(super) use returns::{Shape, Shapes, find as returned_in_parts, name as parts_name};

/// Code for a jump from one block to another, before and after its moves.
#[derive(Default)]
pub(super) struct Edge {
    pub(super) before: String,
    pub(super) after: String,
}

#[derive(Default)]
pub(super) struct Plan {
    code: BTreeMap<Val, String>,
    /// The empty lists that `code` makes with room for what a loop appends.
    reserved: BTreeMap<Val, ranges::Room>,
    regions: BTreeSet<Val>,
    pub(super) trees: BTreeSet<trees::Tree>,
    pub(super) tree_builder: bool,
    pub(super) json_pool: bool,
    pub(super) fixed_rows: bool,
    pub(super) searches: BTreeSet<Val>,
    omit_drop: BTreeSet<Val>,
    /// The reads and sets of an element with code of their own that still work on an
    /// ordinary flat list.
    plain: BTreeSet<Val>,
    packed: BTreeSet<Val>,
    splits: BTreeSet<Val>,
    /// The records and cases kept in C locals.
    layout: records::Layout,
    /// How the function returns its result, when it returns it in parts.
    returns: Option<Shape>,
    pub(super) edges: BTreeMap<(usize, usize), Edge>,
    /// The number of lists that a loop appends to through a pointer.
    appended: usize,
    pub(super) declarations: String,
    /// The end in bytes of the text that a loop over `text_codes` reads, by the length
    /// of the list that is not made.
    text_ends: BTreeMap<Val, String>,
    /// The C local with the hash of the key, by the map operation that uses it.
    hashes: BTreeMap<Val, String>,
    /// The statement that writes such a local, by the map operation it comes before.
    hash_code: BTreeMap<Val, String>,
    /// The statement that writes the length of a list that `pushes.rs` appends to, by the
    /// result of the built-in that reads the list after it.
    stores: BTreeMap<Val, String>,
    /// For each block of a function that ends the program, the index of the instruction
    /// from which nothing is given up. Empty for any other function.
    tails: Vec<Option<usize>>,
    /// The code of a `Drop` of a list whose memory goes to an empty list, by the block and
    /// the index of the `Drop`.
    emptied: BTreeMap<(usize, usize), String>,
    /// The second copy of a loop, by its header.
    bounded: BTreeMap<usize, Bounded>,
}

use tir::loops::{Facts, Loop, upper};

impl Plan {
    /// With `audit` no loop gets a copy without checks.
    pub(super) fn new(
        f: &Func,
        owner: SymbolId,
        funcs: &BTreeMap<SymbolId, &Func>,
        shapes: &Shapes,
        returns: Option<&Shape>,
        audit: bool,
    ) -> Self {
        let facts = Facts::collect(f);
        let mut plan = Self {
            returns: returns.cloned(),
            ..Self::default()
        };
        plan.splits_and_numbers(f, &facts);
        plan.parts(f, &facts, shapes);
        plan.private_values(f, &facts);
        plan.ranges(f, &facts);
        plan.read_only_json(f);
        plan.shared_hashes(f, &facts);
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
                    if !plan.code.contains_key(&d) {
                        plan.fold_powers(&facts, funcs, inst);
                    }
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
                    Op::CallValue { f: fv, args, .. } => {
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
        for bi in 0..f.blocks.len() {
            plan.skip_flags(f, &facts, bi);
        }
        plan.pushes(f, &facts);
        plan.arrays(f, &facts);
        plan.listed(f, &facts);
        plan.shared_lookups(f, &facts);
        plan.near_keys(f, &facts);
        plan.use_shared_hashes(f);
        plan.buffers(f, &facts);
        if !audit {
            plan.bounded(f, &facts);
        }
        plan
    }

    /// The second copy of the loop with this header.
    pub(super) fn copy_of(&self, header: usize) -> Option<&Bounded> {
        self.bounded.get(&header)
    }

    /// Whether the plan has no code of its own for the records or trees that the function
    /// makes.
    pub(super) fn keeps_records(&self) -> bool {
        !self.fixed_rows && self.trees.is_empty() && !self.tree_builder
    }

    /// How the function returns its result, when it returns it in parts.
    pub(super) fn returns(&self) -> Option<&Shape> {
        self.returns.as_ref()
    }

    /// The code of `return v` in a function that returns its result in parts.
    pub(super) fn return_parts(&self, v: Val) -> Option<String> {
        Some(self.layout.returned(v, self.returns()?))
    }

    /// Whether a `Drop` of `v` gives up a reference that `v` holds.
    pub(super) fn drops(&self, v: Val) -> bool {
        ![&self.omit_drop, &self.packed, &self.splits, &self.regions]
            .iter()
            .any(|left_out| left_out.contains(&v))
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
        if let Some(code) = inst.dst.and_then(|d| self.hash_code.get(&d)) {
            let _ = writeln!(out, "  {code}");
        }
        if let Some(code) = inst.dst.and_then(|d| self.stores.get(&d)) {
            let _ = writeln!(out, "  {code}");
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
            && self.drop_parts(out, a)
        {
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
        let loop_info = Loop::find(f, facts, bi)?;
        let Loop {
            header,
            body,
            entry,
            init,
            back,
            counter,
            rel,
            bound: b,
        } = loop_info;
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
        let (n, next) = loop_info.count(facts, bound)?;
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
                    if loop_info.can_subtract(facts, n, j, a, b) {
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
                        // Nothing reads the bytes before the `n` passes end.
                        format!("{{ RiftBytes *_new = rift_bytes_alloc({n}LL); _new->len = {len}; {root} = rift_val_bytes(_new); }}", len = n.max(0)),
                    );
                    self.code.insert(result, format!("{{ RiftBytes *_buf = (RiftBytes *){bytes}.data.p; _buf->data[{counter}] = {byte}; {result} = {bytes}; }}"));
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

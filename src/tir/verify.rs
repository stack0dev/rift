//! Checks that a function in the typed form is well formed. Lowering runs it on every
//! function it builds; a failure is a bug in the compiler, not in the program.

use super::{Builtin, Const, End, Func, Kind, Op, Target, Use, Val};
use crate::check::IntKind;
use crate::compile::Rel;

/// Where a value is defined: its block, and 0 for a parameter or `i + 1` for the
/// instruction at index `i`.
#[derive(Clone, Copy)]
struct Def {
    block: usize,
    at: usize,
}

/// Checks the rules of the form:
///
/// - every value is defined exactly once, by a function parameter (in the entry block),
///   a block parameter, or an instruction, and has a kind;
/// - the entry block has no parameters and no jump goes to it;
/// - every block is reached from the entry;
/// - every use of a value is reached only through its definition: the definition is
///   earlier in the same block, or in a block that every path to the use passes;
/// - each instruction's operands and result have the kinds it needs, and it defines a
///   value exactly when it has a result;
/// - every jump names a block and passes the right number and kinds of arguments;
/// - every `Return` returns the function's kind;
/// - every `Block::inlined` names a body of `Func::inlined`, each body is inside an
///   earlier one or the function itself, and no block of a body returns: its `return`s
///   jump to the block after it (`check_inlined`);
/// - the ownership rule (`ownership`).
///
/// Every block ends by construction: `Block::end` is not optional.
pub fn verify(func: &Func) -> Result<(), String> {
    if func.blocks.is_empty() {
        return Err("the function has no blocks".into());
    }
    check_inlined(func)?;
    let defs = definitions(func)?;
    if !func.blocks[0].params.is_empty() {
        return Err("the entry block has parameters".into());
    }
    let preds = predecessors(func)?;
    if !preds[0].is_empty() {
        return Err("a jump goes to the entry block".into());
    }
    let order = reverse_postorder(func);
    let idom = dominators(func, &preds, &order)?;
    // Each instruction's operands, in a list kept for the whole function.
    let mut operands = Vec::new();
    for (bi, b) in func.blocks.iter().enumerate() {
        let here = |what: String| format!("b{bi}: {what}");
        for (ii, inst) in b.insts.iter().enumerate() {
            let at = |what: String| format!("b{bi}, instruction {ii}: {what}");
            operands.clear();
            inst.op.each_operand(|v, how| operands.push((v, how)));
            if let Some((v, _)) = operands.iter().find(|(v, _)| v.0 as usize >= defs.len()) {
                return Err(at(format!("{v} has no kind")));
            }
            check_inst(func, inst.dst, &inst.op).map_err(at)?;
            for &(v, _) in &operands {
                check_reached(&defs, &idom, v, bi, ii + 1).map_err(at)?;
            }
        }
        operands.clear();
        b.end.each_operand(|v, how| operands.push((v, how)));
        for &(v, _) in &operands {
            check_reached(&defs, &idom, v, bi, b.insts.len() + 1).map_err(here)?;
        }
        match &b.end {
            End::Return(v) if func.kind(*v) != func.ret => {
                return Err(here(format!(
                    "returns {v} of kind {}, but the function returns {}",
                    func.kind(*v),
                    func.ret
                )));
            }
            End::Branch { cond, .. } if func.kind(*cond) != Kind::Bool => {
                return Err(here(format!(
                    "branches on {cond}, which is {}",
                    func.kind(*cond)
                )));
            }
            _ => {}
        }
        for t in b.end.each_target() {
            check_target(func, t).map_err(here)?;
        }
    }
    ownership(func, &order)
}

/// Checks the ownership rule of the typed form (`Op::operands`, `End::operands`): every
/// owned value, on every path from its definition, is given up exactly once, and is not
/// used after that. A block's owned values must be the same on every path into it, so
/// a value given up on one path to a join only is an error. A block that holds only a
/// `Stop` accepts any set: the program stops there, and the frame's owned values are
/// dropped with it. Each error names the function, the value, and a path from the
/// entry.
fn ownership(func: &Func, order: &[usize]) -> Result<(), String> {
    let owned = |v: Val| func.kind(v) == Kind::Value;
    let n = func.blocks.len();
    let values = func.kinds.len();
    let mut operands = Vec::new();
    // The owned values at the start of each block, before its parameters, and the
    // block that first jumped there with them, for the path in errors.
    let mut at_start: Vec<Option<Held>> = vec![None; n];
    let mut came_from: Vec<Option<usize>> = vec![None; n];
    let mut entry = Held::new(values);
    for &p in func.params.iter().filter(|&&p| owned(p)) {
        entry.insert(p);
    }
    at_start[0] = Some(entry);
    let fail = |what: String, came_from: &[Option<usize>], b: usize| {
        Err(format!(
            "in `{}`, {what}, on the path {}",
            func.name,
            path(came_from, b)
        ))
    };
    // Gives up `v` when `how` takes it, after checking that it is still held.
    let give = |held: &mut Held, v: Val, how: Use, at: At| {
        if !owned(v) {
            return Ok(());
        }
        if !held.contains(v) {
            return Err(format!("{v} is used after it is given up, at {at}"));
        }
        if how == Use::Take {
            held.remove(v);
        }
        Ok(())
    };
    for &b in order {
        let block = &func.blocks[b];
        let Some(mut held) = at_start[b].clone() else {
            unreachable!("reverse postorder reaches a block after a block that jumps to it");
        };
        for &p in block.params.iter().filter(|&&p| owned(p)) {
            held.insert(p);
        }
        for (ii, inst) in block.insts.iter().enumerate() {
            let at = At::Inst(b, ii);
            operands.clear();
            inst.op.each_operand(|v, how| operands.push((v, how)));
            for &(v, how) in &operands {
                if let Err(e) = give(&mut held, v, how, at) {
                    return fail(e, &came_from, b);
                }
            }
            if let Some(d) = inst.dst.filter(|&d| owned(d)) {
                held.insert(d);
            }
        }
        let at = At::End(b);
        if let End::Return(v) | End::Branch { cond: v, .. } = &block.end {
            let how = match block.end {
                End::Return(_) => Use::Take,
                _ => Use::Borrow,
            };
            let mut taken = held.clone();
            if let Err(e) = give(&mut taken, *v, how, at) {
                return fail(e, &came_from, b);
            }
            if let Some(v) = taken.first().filter(|_| how == Use::Take) {
                return fail(format!("{v} is never given up"), &came_from, b);
            }
        }
        for t in block.end.each_target() {
            let mut out = held.clone();
            for &a in &t.args {
                if let Err(e) = give(&mut out, a, Use::Take, at) {
                    return fail(e, &came_from, b);
                }
            }
            let to = t.block.0 as usize;
            // A block that only stops reads none of the values it is reached with.
            let stops =
                matches!(func.blocks[to].end, End::Stop { .. }) && func.blocks[to].insts.is_empty();
            match &at_start[to] {
                None => {
                    at_start[to] = Some(out);
                    came_from[to] = Some(b);
                }
                Some(before) if *before == out || stops => {}
                Some(before) => {
                    let v = before.first_difference(&out).expect("the sets differ");
                    let first = came_from[to].unwrap_or(to);
                    let (has, lacks) = if out.contains(v) {
                        (b, first)
                    } else {
                        (first, b)
                    };
                    return fail(
                        format!(
                            "{v} is owned on the jump from b{has} to b{to} but not on the jump from b{lacks}"
                        ),
                        &came_from,
                        b,
                    );
                }
            }
        }
    }
    Ok(())
}

/// Where `ownership` found an error, written only when there is one.
#[derive(Clone, Copy)]
enum At {
    /// A block and the index of an instruction in it.
    Inst(usize, usize),
    /// The end of a block.
    End(usize),
}

impl std::fmt::Display for At {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            At::Inst(b, i) => write!(f, "b{b}, instruction {i}"),
            At::End(b) => write!(f, "the end of b{b}"),
        }
    }
}

/// The owned values a path holds, as bits by `Val`.
#[derive(Clone, PartialEq, Eq)]
struct Held(Vec<u64>);

impl Held {
    fn new(values: usize) -> Held {
        Held(vec![0; values.div_ceil(64)])
    }

    fn contains(&self, v: Val) -> bool {
        let i = v.0 as usize;
        self.0[i / 64] & (1 << (i % 64)) != 0
    }

    fn insert(&mut self, v: Val) {
        let i = v.0 as usize;
        self.0[i / 64] |= 1 << (i % 64);
    }

    fn remove(&mut self, v: Val) {
        let i = v.0 as usize;
        self.0[i / 64] &= !(1 << (i % 64));
    }

    /// The lowest value in the set.
    fn first(&self) -> Option<Val> {
        let (w, bits) = self.0.iter().enumerate().find(|(_, b)| **b != 0)?;
        Some(Val((w * 64) as u32 + bits.trailing_zeros()))
    }

    /// The lowest value in one set and not the other.
    fn first_difference(&self, other: &Held) -> Option<Val> {
        let mut words = self.0.iter().zip(&other.0).enumerate();
        let (w, bits) = words.find_map(|(w, (a, b))| (a ^ b != 0).then_some((w, a ^ b)))?;
        Some(Val((w * 64) as u32 + bits.trailing_zeros()))
    }
}

/// The blocks from the entry to `b` along the jumps that first reached each block, as
/// `b0 -> b2 -> b5`.
fn path(came_from: &[Option<usize>], mut b: usize) -> String {
    let mut blocks = vec![b];
    while let Some(p) = came_from[b] {
        if blocks.contains(&p) {
            break;
        }
        blocks.push(p);
        b = p;
    }
    let names: Vec<String> = blocks.iter().rev().map(|b| format!("b{b}")).collect();
    names.join(" -> ")
}

/// The blocks reached from the entry in reverse postorder: each block after every block
/// that jumps to it, except along a loop's jump back.
fn reverse_postorder(func: &Func) -> Vec<usize> {
    let n = func.blocks.len();
    let mut order = Vec::with_capacity(n);
    let mut seen = vec![false; n];
    let mut stack: Vec<(usize, usize)> = vec![(0, 0)];
    seen[0] = true;
    while let Some((b, next)) = stack.pop() {
        let target = func.blocks[b].end.each_target().nth(next);
        if let Some(t) = target {
            stack.push((b, next + 1));
            let to = t.block.0 as usize;
            if !seen[to] {
                seen[to] = true;
                stack.push((to, 0));
            }
        } else {
            order.push(b);
        }
    }
    order.reverse();
    order
}

/// Where each value is defined. Fails when a value is defined twice, is out of range,
/// or is never defined.
fn definitions(func: &Func) -> Result<Vec<Def>, String> {
    let n = func.kinds.len();
    let mut defs: Vec<Option<Def>> = vec![None; n];
    let mut define = |v: Val, def: Def| -> Result<(), String> {
        let slot = defs
            .get_mut(v.0 as usize)
            .ok_or_else(|| format!("{v} has no kind"))?;
        if slot.is_some() {
            return Err(format!("{v} is defined more than once"));
        }
        *slot = Some(def);
        Ok(())
    };
    for &p in &func.params {
        define(p, Def { block: 0, at: 0 })?;
    }
    for (bi, b) in func.blocks.iter().enumerate() {
        for &p in &b.params {
            define(p, Def { block: bi, at: 0 })?;
        }
        for (ii, inst) in b.insts.iter().enumerate() {
            if let Some(d) = inst.dst {
                define(
                    d,
                    Def {
                        block: bi,
                        at: ii + 1,
                    },
                )?;
            }
        }
    }
    defs.into_iter()
        .enumerate()
        .map(|(i, d)| d.ok_or_else(|| format!("v{i} is never defined")))
        .collect()
}

/// The blocks that jump to each block. Fails when a jump names a block that does not
/// exist.
fn predecessors(func: &Func) -> Result<Vec<Vec<usize>>, String> {
    let n = func.blocks.len();
    let mut preds = vec![Vec::new(); n];
    for (bi, b) in func.blocks.iter().enumerate() {
        for t in b.end.each_target() {
            let to = t.block.0 as usize;
            if to >= n {
                return Err(format!("b{bi} jumps to b{to}, which does not exist"));
            }
            preds[to].push(bi);
        }
    }
    Ok(preds)
}

/// The immediate dominator of each block, by the method of Cooper, Harvey, and Kennedy.
/// Fails when a block names a body of a function value that `Func::inlined` does not
/// hold, when a body is inside one that is not earlier, or when a block of a body
/// returns.
fn check_inlined(func: &Func) -> Result<(), String> {
    for (k, i) in func.inlined.iter().enumerate() {
        if i.outer as usize > k {
            return Err(format!("inlined body {} is inside body {}", k + 1, i.outer));
        }
    }
    for (bi, b) in func.blocks.iter().enumerate() {
        if b.inlined as usize > func.inlined.len() {
            return Err(format!(
                "b{bi} is in inlined body {}, which is not there",
                b.inlined
            ));
        }
        if b.inlined != 0 && matches!(b.end, End::Return(_)) {
            return Err(format!(
                "b{bi} returns from inside inlined body {}",
                b.inlined
            ));
        }
    }
    Ok(())
}

/// Fails when a block is not reached from the entry.
fn dominators(func: &Func, preds: &[Vec<usize>], order: &[usize]) -> Result<Vec<usize>, String> {
    let n = func.blocks.len();
    let mut seen = vec![false; n];
    for &b in order {
        seen[b] = true;
    }
    if let Some(b) = seen.iter().position(|s| !s) {
        return Err(format!("b{b} is not reached from the entry"));
    }
    let mut rank = vec![0; n];
    for (i, &b) in order.iter().enumerate() {
        rank[b] = i;
    }
    let mut idom: Vec<Option<usize>> = vec![None; n];
    idom[0] = Some(0);
    let mut changed = true;
    while changed {
        changed = false;
        for &b in order.iter().skip(1) {
            let mut new: Option<usize> = None;
            for &p in &preds[b] {
                if idom[p].is_none() {
                    continue;
                }
                new = Some(match new {
                    None => p,
                    Some(mut x) => {
                        let mut y = p;
                        while x != y {
                            while rank[x] > rank[y] {
                                x = idom[x].expect("set for every processed block");
                            }
                            while rank[y] > rank[x] {
                                y = idom[y].expect("set for every processed block");
                            }
                        }
                        x
                    }
                });
            }
            if new.is_some() && idom[b] != new {
                idom[b] = new;
                changed = true;
            }
        }
    }
    Ok(idom
        .into_iter()
        .map(|d| d.expect("every block is reached"))
        .collect())
}

/// Whether block `a` dominates block `b`.
fn dominates(idom: &[usize], a: usize, mut b: usize) -> bool {
    loop {
        if a == b {
            return true;
        }
        if b == 0 {
            return false;
        }
        b = idom[b];
    }
}

/// Checks that the use of `v` at position `at` of block `block` is reached only through
/// its definition.
fn check_reached(
    defs: &[Def],
    idom: &[usize],
    v: Val,
    block: usize,
    at: usize,
) -> Result<(), String> {
    let def = defs
        .get(v.0 as usize)
        .ok_or_else(|| format!("{v} has no kind"))?;
    let ok = if def.block == block {
        def.at < at
    } else {
        dominates(idom, def.block, block)
    };
    if !ok {
        return Err(format!(
            "{v} is used where its definition does not always come first"
        ));
    }
    Ok(())
}

fn check_target(func: &Func, t: &Target) -> Result<(), String> {
    let params = &func.block(t.block).params;
    if params.len() != t.args.len() {
        return Err(format!(
            "the jump to b{} passes {} arguments for {} parameters",
            t.block.0,
            t.args.len(),
            params.len()
        ));
    }
    for (&a, &p) in t.args.iter().zip(params) {
        if func.kind(a) != func.kind(p) {
            return Err(format!(
                "the jump to b{} passes {a} of kind {} for {p} of kind {}",
                t.block.0,
                func.kind(a),
                func.kind(p)
            ));
        }
    }
    Ok(())
}

/// Checks one instruction's kinds and whether it defines a value.
fn check_inst(func: &Func, dst: Option<Val>, op: &Op) -> Result<(), String> {
    let kind = |v: Val| func.kind(v);
    let expect = |v: Val, k: Kind| {
        if kind(v) == k {
            Ok(())
        } else {
            Err(format!("{v} is {}, but {k} is needed", kind(v)))
        }
    };
    // The kind of the result, or `None` for an instruction without one.
    let result = match op {
        Op::Const(c) => Some(match (c, dst.map(kind)) {
            (Const::Int(_), Some(Kind::Int(k))) => Kind::Int(k),
            (Const::Int(_), _) => return Err("an integer constant needs an integer value".into()),
            (Const::F64(_), _) => Kind::F64,
            (Const::Bool(_), _) => Kind::Bool,
            (Const::Unit, _) => Kind::Unit,
        }),
        Op::IntArith { kind: k, a, b, .. } => {
            expect(*a, Kind::Int(*k))?;
            expect(*b, Kind::Int(*k))?;
            Some(Kind::Int(*k))
        }
        Op::IntNeg { kind: k, a } => {
            if !matches!(k, IntKind::I32 | IntKind::I64) {
                return Err(format!("negation of {}, which has no sign", k.name()));
            }
            expect(*a, Kind::Int(*k))?;
            Some(Kind::Int(*k))
        }
        Op::F64Arith { a, b, .. } => {
            expect(*a, Kind::F64)?;
            expect(*b, Kind::F64)?;
            Some(Kind::F64)
        }
        Op::F64Neg { a } => {
            expect(*a, Kind::F64)?;
            Some(Kind::F64)
        }
        Op::Compare { kind: k, rel, a, b } => {
            if *k == Kind::Value {
                return Err(
                    "owned values are compared with `CompareText` or `CompareValue`".into(),
                );
            }
            if matches!(k, Kind::Bool | Kind::Unit) && !matches!(rel, Rel::Eq | Rel::Ne) {
                return Err(format!("{k} values are not ordered"));
            }
            expect(*a, *k)?;
            expect(*b, *k)?;
            Some(Kind::Bool)
        }
        Op::Not { a } => {
            expect(*a, Kind::Bool)?;
            Some(Kind::Bool)
        }
        // The callee's signature is checked when a run decides which functions
        // qualify, and a function value's when lowering makes the call; this function
        // holds only its own kinds.
        Op::Call { .. } | Op::CallExtern { .. } | Op::CallLambda { .. } => match dst {
            Some(d) => Some(kind(d)),
            None => return Err("a call defines no value".into()),
        },
        Op::ConstValue(i) => {
            if *i as usize >= func.values.len() {
                return Err(format!("there is no constant value {i}"));
            }
            Some(Kind::Value)
        }
        Op::Dup { a } => {
            expect(*a, Kind::Value)?;
            Some(Kind::Value)
        }
        Op::Drop { a } => {
            expect(*a, Kind::Value)?;
            None
        }
        Op::Box { a } => {
            if kind(*a) == Kind::Value {
                return Err(format!("{a} is boxed, but it is an owned value already"));
            }
            Some(Kind::Value)
        }
        Op::Unbox { a, kind: k } => {
            if *k == Kind::Value {
                return Err("an unbox gives an owned value".into());
            }
            expect(*a, Kind::Value)?;
            Some(*k)
        }
        Op::MakeList { items } => {
            for &v in items {
                expect(v, Kind::Value)?;
            }
            Some(Kind::Value)
        }
        Op::Index { list, index } => {
            expect(*list, Kind::Value)?;
            expect(*index, Kind::Int(IntKind::I64))?;
            Some(Kind::Value)
        }
        Op::ListLen { list } => {
            expect(*list, Kind::Value)?;
            Some(Kind::Int(IntKind::I64))
        }
        Op::ListGet { list, index } => {
            expect(*list, Kind::Value)?;
            expect(*index, Kind::Int(IntKind::I64))?;
            match dst.map(kind) {
                Some(k) if k.is_flat() => Some(k),
                Some(k) => return Err(format!("a flat list holds no {k}")),
                None => return Err("a list read defines no value".into()),
            }
        }
        Op::ListSet { list, index, value } => {
            expect(*list, Kind::Value)?;
            expect(*index, Kind::Int(IntKind::I64))?;
            if !kind(*value).is_flat() && kind(*value) != Kind::Value {
                return Err(format!("a list holds no {}", kind(*value)));
            }
            Some(Kind::Value)
        }
        Op::ListPush { list, value } => {
            expect(*list, Kind::Value)?;
            if !kind(*value).is_flat() && kind(*value) != Kind::Value {
                return Err(format!("a list holds no {}", kind(*value)));
            }
            Some(Kind::Value)
        }
        Op::Concat { a, b } => {
            expect(*a, Kind::Value)?;
            expect(*b, Kind::Value)?;
            Some(Kind::Value)
        }
        Op::CompareText { a, b, .. } => {
            expect(*a, Kind::Value)?;
            expect(*b, Kind::Value)?;
            Some(Kind::Bool)
        }
        Op::CompareValue { rel, a, b } => {
            if !matches!(rel, Rel::Eq | Rel::Ne) {
                return Err("owned values other than text are not ordered".into());
            }
            expect(*a, Kind::Value)?;
            expect(*b, Kind::Value)?;
            Some(Kind::Bool)
        }
        Op::MakeRecord { fields: values } | Op::MakeVariant { values, .. } => {
            for &v in values {
                expect(v, Kind::Value)?;
            }
            Some(Kind::Value)
        }
        Op::Field { record: a, .. } | Op::TakeField { record: a, .. } | Op::Payload { a, .. } => {
            expect(*a, Kind::Value)?;
            Some(Kind::Value)
        }
        Op::FieldNumber { record: a, .. } | Op::PayloadNumber { a, .. } => {
            expect(*a, Kind::Value)?;
            match dst.map(kind) {
                Some(Kind::Value) => {
                    return Err("a number read of a field or case defines an owned value".into());
                }
                Some(k) => Some(k),
                None => return Err("a number read of a field or case defines no value".into()),
            }
        }
        Op::UpdateRecord {
            base,
            values,
            positions,
        } => {
            if values.len() != positions.len() {
                return Err(format!(
                    "a record update writes {} values at {} positions",
                    values.len(),
                    positions.len()
                ));
            }
            // A value of any kind: a number, `Bool`, or `Unit` is boxed into its field.
            expect(*base, Kind::Value)?;
            Some(Kind::Value)
        }
        Op::TagIs { a, .. } => {
            expect(*a, Kind::Value)?;
            Some(Kind::Bool)
        }
        Op::ErrMade { a } | Op::ErrPassed { a } => {
            expect(*a, Kind::Value)?;
            None
        }
        Op::CallBuiltin { builtin, args } => {
            check_builtin(*builtin, args, &expect)?;
            Some(builtin.ret())
        }
        Op::FuncRef(_) => Some(Kind::Value),
        // The index names a function value of the definition, which the owner's form
        // holds; lowering makes the two together.
        Op::MakeClosure { captures, .. } => {
            for &v in captures {
                expect(v, Kind::Value)?;
            }
            Some(Kind::Value)
        }
        Op::CallValue { f, args } => {
            expect(*f, Kind::Value)?;
            for &v in args {
                expect(v, Kind::Value)?;
            }
            Some(Kind::Value)
        }
        Op::ListTakeAt { list, index } => {
            expect(*list, Kind::Value)?;
            expect(*index, Kind::Int(IntKind::I64))?;
            Some(Kind::Value)
        }
        Op::ListPutAt { list, index, value } => {
            expect(*list, Kind::Value)?;
            expect(*index, Kind::Int(IntKind::I64))?;
            expect(*value, Kind::Value)?;
            Some(Kind::Value)
        }
        Op::MapTakeAt {
            map: a,
            key: b,
            default: c,
        }
        | Op::MapPutAt {
            map: a,
            key: b,
            value: c,
        } => {
            for v in [*a, *b, *c] {
                expect(v, Kind::Value)?;
            }
            Some(Kind::Value)
        }
        Op::Step | Op::Enter | Op::Leave => None,
        Op::Check { cond, .. } => {
            expect(*cond, Kind::Bool)?;
            None
        }
    };
    match (dst, result) {
        (Some(d), Some(k)) if kind(d) == k => Ok(()),
        (Some(d), Some(k)) => Err(format!("{d} is {}, but the result is {k}", kind(d))),
        (None, None) => Ok(()),
        (Some(d), None) => Err(format!("{d} is defined by an instruction without a result")),
        (None, Some(_)) => Err("the instruction's result has no value".into()),
    }
}

fn check_builtin(
    builtin: Builtin,
    args: &[Val],
    expect: &dyn Fn(Val, Kind) -> Result<(), String>,
) -> Result<(), String> {
    match args {
        [a] => expect(*a, builtin.param()),
        _ => Err(format!(
            "`{}` takes one argument, not {}",
            builtin.name(),
            args.len()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::Arith;
    use crate::span::Span;
    use crate::tir::{Block, BlockId, Inst};

    const I64: Kind = Kind::Int(IntKind::I64);

    fn inst(dst: Option<u32>, op: Op) -> Inst {
        Inst {
            dst: dst.map(Val),
            op,
            span: Span::default(),
        }
    }

    fn block(params: &[u32], insts: Vec<Inst>, end: End) -> Block {
        Block {
            params: params.iter().map(|&p| Val(p)).collect(),
            insts,
            end,
            inlined: 0,
        }
    }

    fn func(params: &[u32], ret: Kind, kinds: Vec<Kind>, blocks: Vec<Block>) -> Func {
        Func {
            symbol: 0,
            name: "t.f".into(),
            params: params.iter().map(|&p| Val(p)).collect(),
            ret,
            kinds,
            blocks,
            callees: Vec::new(),
            externs: Vec::new(),
            values: Vec::new(),
            text: "function f() -> I64 {}".into(),
            lambdas: Vec::new(),
            inlined: Vec::new(),
        }
    }

    fn jump(block: u32, args: Vec<Val>) -> End {
        End::Jump(Target {
            block: BlockId(block),
            args,
        })
    }

    fn branch(cond: u32, then: (u32, Vec<Val>), els: (u32, Vec<Val>)) -> End {
        End::Branch {
            cond: Val(cond),
            then: Target {
                block: BlockId(then.0),
                args: then.1,
            },
            els: Target {
                block: BlockId(els.0),
                args: els.1,
            },
        }
    }

    /// `f(v0) = if v0 < 2 { v0 } else { v0 + 1 }`, joined in a block with one parameter.
    fn good() -> Func {
        func(
            &[0],
            I64,
            vec![I64, I64, Kind::Bool, I64, I64, I64],
            vec![
                block(
                    &[],
                    vec![
                        inst(Some(1), Op::Const(Const::Int(2))),
                        inst(
                            Some(2),
                            Op::Compare {
                                kind: I64,
                                rel: Rel::Lt,
                                a: Val(0),
                                b: Val(1),
                            },
                        ),
                    ],
                    branch(2, (1, vec![]), (2, vec![])),
                ),
                block(&[], vec![], jump(3, vec![Val(0)])),
                block(
                    &[],
                    vec![
                        inst(Some(3), Op::Const(Const::Int(1))),
                        inst(
                            Some(4),
                            Op::IntArith {
                                kind: IntKind::I64,
                                op: Arith::Add,
                                a: Val(0),
                                b: Val(3),
                            },
                        ),
                    ],
                    jump(3, vec![Val(4)]),
                ),
                block(&[5], vec![], End::Return(Val(5))),
            ],
        )
    }

    fn fails(f: &Func, part: &str) {
        let e = verify(f).expect_err("the function breaks a rule");
        assert!(e.contains(part), "{e}");
    }

    #[test]
    fn a_well_formed_function_passes() {
        assert_eq!(verify(&good()), Ok(()));
    }

    #[test]
    fn a_value_defined_twice_fails() {
        let mut f = good();
        f.blocks[2].insts[0].dst = Some(Val(1));
        fails(&f, "v1 is defined more than once");
    }

    #[test]
    fn a_value_never_defined_fails() {
        let mut f = good();
        f.kinds.push(I64);
        fails(&f, "v6 is never defined");
    }

    #[test]
    fn a_value_without_a_kind_fails() {
        let mut f = good();
        f.blocks[3].end = End::Return(Val(9));
        fails(&f, "v9 has no kind");
    }

    #[test]
    fn a_use_on_a_path_without_its_definition_fails() {
        let mut f = good();
        // v4 is defined in b2, which does not come before b1.
        f.blocks[1].end = jump(3, vec![Val(4)]);
        fails(
            &f,
            "v4 is used where its definition does not always come first",
        );
    }

    #[test]
    fn a_use_before_its_definition_in_the_same_block_fails() {
        let mut f = good();
        f.blocks[2].insts.swap(0, 1);
        fails(
            &f,
            "v3 is used where its definition does not always come first",
        );
    }

    #[test]
    fn an_instruction_with_operands_of_the_wrong_kind_fails() {
        let mut f = good();
        f.blocks[2].insts[1].op = Op::IntArith {
            kind: IntKind::I64,
            op: Arith::Add,
            a: Val(0),
            b: Val(2),
        };
        fails(&f, "v2 is Bool, but I64 is needed");
    }

    #[test]
    fn a_result_of_the_wrong_kind_fails() {
        let mut f = good();
        f.kinds[2] = I64;
        fails(&f, "v2 is I64, but the result is Bool");
    }

    #[test]
    fn an_ordered_compare_of_bools_fails() {
        let mut f = good();
        f.blocks[0].insts[1].op = Op::Compare {
            kind: Kind::Bool,
            rel: Rel::Lt,
            a: Val(2),
            b: Val(2),
        };
        fails(&f, "Bool values are not ordered");
    }

    #[test]
    fn negation_of_an_unsigned_kind_fails() {
        let mut f = good();
        f.kinds[4] = Kind::Int(IntKind::U8);
        f.blocks[2].insts[1].op = Op::IntNeg {
            kind: IntKind::U8,
            a: Val(0),
        };
        fails(&f, "negation of U8, which has no sign");
    }

    #[test]
    fn a_step_with_a_result_fails() {
        let mut f = good();
        f.blocks[2].insts[0].op = Op::Step;
        fails(&f, "v3 is defined by an instruction without a result");
    }

    #[test]
    fn a_builtin_with_the_wrong_argument_fails() {
        let mut f = good();
        f.kinds[4] = Kind::F64;
        f.blocks[2].insts[1].op = Op::CallBuiltin {
            builtin: Builtin::F64Sqrt,
            args: vec![Val(0)],
        };
        fails(&f, "v0 is I64, but F64 is needed");
    }

    #[test]
    fn a_jump_with_the_wrong_number_of_arguments_fails() {
        let mut f = good();
        f.blocks[1].end = jump(3, vec![]);
        fails(&f, "passes 0 arguments for 1 parameters");
    }

    #[test]
    fn a_jump_with_an_argument_of_the_wrong_kind_fails() {
        let mut f = good();
        f.blocks[1].end = jump(3, vec![Val(2)]);
        fails(&f, "passes v2 of kind Bool for v5 of kind I64");
    }

    #[test]
    fn a_jump_to_a_missing_block_fails() {
        let mut f = good();
        f.blocks[1].end = jump(7, vec![Val(0)]);
        fails(&f, "b1 jumps to b7, which does not exist");
    }

    #[test]
    fn a_jump_to_the_entry_fails() {
        let mut f = good();
        f.blocks[1].end = jump(0, vec![]);
        fails(&f, "a jump goes to the entry block");
    }

    #[test]
    fn an_entry_block_with_parameters_fails() {
        let mut f = good();
        f.blocks[0].params.push(Val(6));
        f.kinds.push(I64);
        fails(&f, "the entry block has parameters");
    }

    #[test]
    fn a_block_not_reached_from_the_entry_fails() {
        let mut f = good();
        f.blocks.push(block(&[], vec![], End::Return(Val(0))));
        fails(&f, "b4 is not reached from the entry");
    }

    #[test]
    fn a_block_of_an_inlined_body_that_returns_or_is_not_there_fails() {
        let mut f = good();
        let last = f.blocks.len() - 1;
        assert!(matches!(f.blocks[last].end, End::Return(_)));
        f.blocks[last].inlined = 1;
        fails(
            &f,
            &format!("b{last} is in inlined body 1, which is not there"),
        );
        f.inlined.push(crate::tir::Inlined {
            call: Span::default(),
            outer: 0,
        });
        fails(&f, &format!("b{last} returns from inside inlined body 1"));
        f.blocks[last].inlined = 0;
        f.inlined[0].outer = 1;
        fails(&f, "inlined body 1 is inside body 1");
    }

    #[test]
    fn a_return_of_the_wrong_kind_fails() {
        let mut f = good();
        f.blocks[3].end = End::Return(Val(2));
        fails(&f, "returns v2 of kind Bool, but the function returns I64");
    }

    #[test]
    fn a_branch_on_a_number_fails() {
        let mut f = good();
        f.blocks[0].end = branch(1, (1, vec![]), (2, vec![]));
        fails(&f, "branches on v1, which is I64");
    }

    #[test]
    fn a_check_of_a_number_fails() {
        let mut f = good();
        f.blocks[2].insts.push(inst(
            None,
            Op::Check {
                cond: Val(3),
                message: "no".into(),
            },
        ));
        fails(&f, "v3 is I64, but Bool is needed");
    }

    #[test]
    fn a_function_without_blocks_fails() {
        let mut f = good();
        f.blocks.clear();
        fails(&f, "the function has no blocks");
    }

    #[test]
    fn the_printed_form_shows_blocks_parameters_and_positions() {
        let f = good();
        assert_eq!(
            f.to_string(),
            "func t.f(v0: I64) -> I64
b0:
  v1 = const 2                  ; 1:1
  v2 = lt.I64 v0, v1            ; 1:1
  branch v2, b1(), b2()
b1:
  jump b3(v0)
b2:
  v3 = const 1                  ; 1:1
  v4 = add.I64 v0, v3           ; 1:1
  jump b3(v4)
b3(v5: I64):
  return v5
"
        );
    }

    const VALUE: Kind = Kind::Value;

    /// `f(v0: Value, v1: Bool) -> I64`: reads the length of `v0`, then gives `v0` up on
    /// each side of a branch, once through a second reference.
    fn owning() -> Func {
        func(
            &[0, 1],
            I64,
            vec![VALUE, Kind::Bool, I64, VALUE, I64],
            vec![
                block(
                    &[],
                    vec![inst(Some(2), Op::ListLen { list: Val(0) })],
                    branch(1, (1, vec![]), (2, vec![])),
                ),
                block(
                    &[],
                    vec![
                        inst(Some(3), Op::Dup { a: Val(0) }),
                        inst(None, Op::Drop { a: Val(3) }),
                        inst(None, Op::Drop { a: Val(0) }),
                    ],
                    jump(3, vec![Val(2)]),
                ),
                block(
                    &[],
                    vec![inst(None, Op::Drop { a: Val(0) })],
                    jump(3, vec![Val(2)]),
                ),
                block(&[4], vec![], End::Return(Val(4))),
            ],
        )
    }

    #[test]
    fn a_function_that_gives_up_each_owned_value_once_passes() {
        assert_eq!(verify(&owning()), Ok(()));
    }

    #[test]
    fn an_owned_value_that_is_never_given_up_fails() {
        let mut f = owning();
        f.blocks[1].insts.pop();
        f.blocks[2].insts.pop();
        fails(
            &f,
            "in `t.f`, v0 is never given up, on the path b0 -> b2 -> b3",
        );
    }

    #[test]
    fn an_owned_value_given_up_twice_fails() {
        let mut f = owning();
        f.blocks[1].insts.push(inst(None, Op::Drop { a: Val(0) }));
        fails(
            &f,
            "in `t.f`, v0 is used after it is given up, at b1, instruction 3, on the path b0 -> b1",
        );
    }

    #[test]
    fn a_use_after_a_take_fails() {
        let mut f = owning();
        f.kinds.push(I64);
        f.blocks[2]
            .insts
            .push(inst(Some(5), Op::ListLen { list: Val(0) }));
        fails(
            &f,
            "in `t.f`, v0 is used after it is given up, at b2, instruction 1, on the path b0 -> b2",
        );
    }

    #[test]
    fn an_owned_value_given_up_on_one_path_to_a_join_only_fails() {
        let mut f = owning();
        f.blocks[2].insts.pop();
        fails(
            &f,
            "in `t.f`, v0 is owned on the jump from b2 to b3 but not on the jump from b1, on the path b0 -> b1",
        );
    }

    #[test]
    fn a_jump_that_does_not_pass_an_owned_block_parameter_on_fails() {
        // b1 owns its parameter v1 and jumps to b2 without passing it or giving it up.
        let f = func(
            &[0],
            Kind::Unit,
            vec![VALUE, VALUE, Kind::Unit],
            vec![
                block(&[], vec![], jump(1, vec![Val(0)])),
                block(
                    &[1],
                    vec![inst(Some(2), Op::Const(Const::Unit))],
                    jump(2, vec![]),
                ),
                block(&[], vec![], End::Return(Val(2))),
            ],
        );
        fails(
            &f,
            "in `t.f`, v1 is never given up, on the path b0 -> b1 -> b2",
        );
    }

    #[test]
    fn a_jump_that_passes_an_owned_value_twice_fails() {
        let f = func(
            &[0],
            Kind::Unit,
            vec![VALUE, VALUE, VALUE, Kind::Unit],
            vec![
                block(&[], vec![], jump(1, vec![Val(0), Val(0)])),
                block(
                    &[1, 2],
                    vec![
                        inst(None, Op::Drop { a: Val(1) }),
                        inst(None, Op::Drop { a: Val(2) }),
                        inst(Some(3), Op::Const(Const::Unit)),
                    ],
                    End::Return(Val(3)),
                ),
            ],
        );
        fails(
            &f,
            "in `t.f`, v0 is used after it is given up, at the end of b0, on the path b0",
        );
    }

    #[test]
    fn a_number_compare_of_owned_values_fails() {
        let mut f = owning();
        f.kinds[2] = Kind::Bool;
        f.blocks[0].insts[0].op = Op::Compare {
            kind: VALUE,
            rel: Rel::Eq,
            a: Val(0),
            b: Val(0),
        };
        fails(&f, "owned values are compared with `CompareText`");
    }

    /// `f(v0: Value, v1: Value) -> Value`: makes a record of `v0` and `v1`, reads the
    /// tag of the case `v0`, and on its tag 1 reads its first value; else it stops.
    fn shaped() -> Func {
        func(
            &[0, 1],
            VALUE,
            vec![VALUE, VALUE, VALUE, Kind::Bool, VALUE, VALUE],
            vec![
                block(
                    &[],
                    vec![
                        inst(Some(5), Op::Dup { a: Val(0) }),
                        inst(
                            Some(2),
                            Op::MakeRecord {
                                fields: vec![Val(5), Val(1)],
                            },
                        ),
                        inst(Some(3), Op::TagIs { a: Val(0), tag: 1 }),
                    ],
                    branch(3, (1, vec![]), (2, vec![])),
                ),
                block(
                    &[],
                    vec![
                        inst(
                            Some(4),
                            Op::Payload {
                                a: Val(0),
                                index: 0,
                            },
                        ),
                        inst(None, Op::Drop { a: Val(0) }),
                        inst(None, Op::Drop { a: Val(2) }),
                    ],
                    End::Return(Val(4)),
                ),
                block(
                    &[],
                    vec![],
                    End::Stop {
                        message: "no `match` arm matched".into(),
                        span: Span::default(),
                    },
                ),
            ],
        )
    }

    #[test]
    fn a_function_with_records_cases_and_a_stop_passes() {
        assert_eq!(verify(&shaped()), Ok(()));
    }

    #[test]
    fn a_record_field_used_after_the_record_took_it_fails() {
        let mut f = shaped();
        // v1 is taken by the record, then read again.
        f.kinds.push(Kind::Bool);
        f.blocks[0].insts.push(inst(
            Some(6),
            Op::CompareValue {
                rel: Rel::Eq,
                a: Val(1),
                b: Val(2),
            },
        ));
        fails(
            &f,
            "in `t.f`, v1 is used after it is given up, at b0, instruction 3, on the path b0",
        );
    }

    #[test]
    fn a_payload_that_is_never_given_up_fails() {
        let mut f = shaped();
        f.kinds.push(VALUE);
        f.blocks[1].insts.insert(
            1,
            inst(
                Some(6),
                Op::Payload {
                    a: Val(0),
                    index: 0,
                },
            ),
        );
        fails(&f, "in `t.f`, v6 is never given up, on the path b0 -> b1");
    }

    #[test]
    fn a_value_dropped_before_a_stop_and_dropped_again_fails() {
        let mut f = shaped();
        f.blocks[2].insts = vec![
            inst(None, Op::Drop { a: Val(2) }),
            inst(None, Op::Drop { a: Val(2) }),
        ];
        fails(
            &f,
            "in `t.f`, v2 is used after it is given up, at b2, instruction 1, on the path b0 -> b2",
        );
    }

    #[test]
    fn a_stop_reached_with_different_owned_values_passes_but_a_block_that_reads_them_fails() {
        // b2 stops; one jump to it owns v0 and v2, the other v0 alone.
        let mut f = shaped();
        f.kinds.push(Kind::Bool);
        f.blocks[1]
            .insts
            .insert(0, inst(Some(6), Op::TagIs { a: Val(0), tag: 0 }));
        let ret = std::mem::replace(&mut f.blocks[1].end, branch(6, (3, vec![]), (2, vec![])));
        let rest = f.blocks[1].insts.split_off(1);
        f.blocks[1].insts.push(inst(None, Op::Drop { a: Val(2) }));
        f.blocks.push(block(&[], rest, ret));
        // b3 drops v2 again; take it out of `rest`.
        f.blocks[3].insts.retain(|i| i.op != Op::Drop { a: Val(2) });
        assert_eq!(verify(&f), Ok(()));
        f.blocks[2].insts.push(inst(None, Op::Drop { a: Val(0) }));
        fails(
            &f,
            "v2 is owned on the jump from b0 to b2 but not on the jump from b1",
        );
    }

    /// `f(v0: Value, v1: I64) -> Value`: makes a function value that holds `v0`, calls
    /// it with the boxed `v1`, and returns the result.
    fn calling() -> Func {
        func(
            &[0, 1],
            VALUE,
            vec![VALUE, I64, VALUE, VALUE, VALUE],
            vec![block(
                &[],
                vec![
                    inst(
                        Some(2),
                        Op::MakeClosure {
                            index: 0,
                            captures: vec![Val(0)],
                        },
                    ),
                    inst(Some(3), Op::Box { a: Val(1) }),
                    inst(
                        Some(4),
                        Op::CallValue {
                            f: Val(2),
                            args: vec![Val(3)],
                        },
                    ),
                ],
                End::Return(Val(4)),
            )],
        )
    }

    #[test]
    fn a_function_that_makes_and_calls_a_function_value_passes() {
        assert_eq!(verify(&calling()), Ok(()));
    }

    #[test]
    fn a_capture_used_after_the_function_value_took_it_fails() {
        let mut f = calling();
        f.blocks[0].insts.push(inst(None, Op::Drop { a: Val(0) }));
        fails(
            &f,
            "in `t.f`, v0 is used after it is given up, at b0, instruction 3, on the path b0",
        );
    }

    #[test]
    fn a_function_value_used_after_its_call_took_it_fails() {
        let mut f = calling();
        f.kinds.push(VALUE);
        f.blocks[0].insts.push(inst(Some(5), Op::Dup { a: Val(2) }));
        fails(
            &f,
            "in `t.f`, v2 is used after it is given up, at b0, instruction 3, on the path b0",
        );
    }

    #[test]
    fn a_call_of_a_number_as_a_function_value_fails() {
        let mut f = calling();
        f.blocks[0].insts[2].op = Op::CallValue {
            f: Val(1),
            args: vec![Val(3)],
        };
        fails(&f, "v1 is I64, but Value is needed");
    }

    #[test]
    fn the_printed_form_shows_function_values_and_their_calls() {
        assert_eq!(
            calling().to_string(),
            "func t.f(v0: Value, v1: I64) -> Value
b0:
  v2 = closure 0 [v0]           ; 1:1
  v3 = box v1                   ; 1:1
  v4 = call_value v2(v3)        ; 1:1
  return v4
"
        );
    }

    /// `f(v0: Value, v1: I64, v2: Value) -> Value`: `list_update(v0, v1, v2)` on a list
    /// no other place holds.
    fn updating() -> Func {
        func(
            &[0, 1, 2],
            VALUE,
            vec![VALUE, I64, VALUE, VALUE, VALUE, VALUE],
            vec![block(
                &[],
                vec![
                    inst(
                        Some(3),
                        Op::ListTakeAt {
                            list: Val(0),
                            index: Val(1),
                        },
                    ),
                    inst(
                        Some(4),
                        Op::CallValue {
                            f: Val(2),
                            args: vec![Val(3)],
                        },
                    ),
                    inst(
                        Some(5),
                        Op::ListPutAt {
                            list: Val(0),
                            index: Val(1),
                            value: Val(4),
                        },
                    ),
                ],
                End::Return(Val(5)),
            )],
        )
    }

    #[test]
    fn a_list_update_that_puts_the_new_element_back_passes() {
        assert_eq!(verify(&updating()), Ok(()));
        assert_eq!(
            updating().to_string(),
            "func t.f(v0: Value, v1: I64, v2: Value) -> Value
b0:
  v3 = list_take_at v0, v1      ; 1:1
  v4 = call_value v2(v3)        ; 1:1
  v5 = list_put_at v0, v1, v4   ; 1:1
  return v5
"
        );
    }

    #[test]
    fn a_list_read_after_the_put_took_it_fails() {
        let mut f = updating();
        f.kinds.push(I64);
        f.blocks[0]
            .insts
            .push(inst(Some(6), Op::ListLen { list: Val(0) }));
        fails(
            &f,
            "in `t.f`, v0 is used after it is given up, at b0, instruction 3, on the path b0",
        );
    }

    #[test]
    fn an_ordered_compare_of_owned_values_fails() {
        let mut f = shaped();
        f.blocks[0].insts[2].op = Op::CompareValue {
            rel: Rel::Lt,
            a: Val(0),
            b: Val(2),
        };
        fails(&f, "owned values other than text are not ordered");
    }

    #[test]
    fn the_printed_form_shows_records_cases_and_stops() {
        assert_eq!(
            shaped().to_string(),
            "func t.f(v0: Value, v1: Value) -> Value
b0:
  v5 = dup v0                   ; 1:1
  v2 = record [v5, v1]          ; 1:1
  v3 = tag_is v0, 1             ; 1:1
  branch v3, b1(), b2()
b1:
  v4 = payload v0, 0            ; 1:1
  drop v0                       ; 1:1
  drop v2                       ; 1:1
  return v4
b2:
  stop \"no `match` arm matched\" ; 1:1
"
        );
    }

    #[test]
    fn the_printed_form_shows_ownership() {
        assert_eq!(
            owning().to_string(),
            "func t.f(v0: Value, v1: Bool) -> I64
b0:
  v2 = len v0                   ; 1:1
  branch v1, b1(), b2()
b1:
  v3 = dup v0                   ; 1:1
  drop v3                       ; 1:1
  drop v0                       ; 1:1
  jump b3(v2)
b2:
  drop v0                       ; 1:1
  jump b3(v2)
b3(v4: I64):
  return v4
"
        );
    }
}

//! Inserts `Dup` and `Drop` so that a function follows the ownership rule (see the
//! module notes in `mod.rs`). Lowering builds a function without them and runs this
//! last, before `verify`.
//!
//! The rule is applied with the live values of each block (`live`):
//!
//! - An operand that takes a value that is used again later gets a `Dup` before the
//!   instruction, and the copy is taken. The last use of a value takes it without one,
//!   so a list passed on at its last use has one reference and changes in place.
//! - A value whose last use borrows it is dropped after that use. A value that is never
//!   used is dropped where it is defined, or at the start of its block for a parameter.
//! - A value that is live at the end of a block but not at the start of a successor is
//!   dropped on the way there. A jump argument that the successor also reads gets a
//!   `Dup`. When a branch's side needs either, the side gets a new block for them.
//! - Nothing is dropped on the way to a block that only stops the program
//!   (`End::Stop`): the stop drops the frame's owned values.
//! - A `Dup` of a value that is not used after it, which the rules above follow with a
//!   `Drop` of the value, is no copy: the value moves to the uses of the copy, and both
//!   go (`moves`). Lowering writes such a `Dup` for `list_update` and `map_update`, so
//!   the list or map their take writes in place has no other name.
//! - A borrowed value (`Op::Borrow`) is neither copied nor dropped: the frame owns no
//!   reference to it. Each use of it counts as a borrow of its root, in the live values
//!   too (`liveness_with_roots`), so the rules above give up the root only after the
//!   borrowed value's last use. `borrow` made it only where that adds no `Dup`.
//! - A parameter the function borrows (`Func::borrows`) is neither copied nor dropped
//!   either: its caller owns it. A value borrowed from it has no root the frame owns.
//! - An argument at a position a call borrows (`Op::Call::borrows`, and
//!   `Op::CallExtern::borrows` for a built-in) is a borrow of the value, so the caller
//!   still owns it after the call and gives it up later.

use super::live::liveness_with_roots;
use super::{Block, BlockId, End, Func, Inst, Kind, Op, Target, Use, Val, Values};
use crate::span::Span;

/// Inserts `Dup` and `Drop` into `func`.
pub fn insert(func: &mut Func) {
    if !func.holds_owned() {
        return;
    }
    let roots = func.roots();
    let live = liveness_with_roots(func, &roots);
    let lent = lent_params(func);
    let original = func.blocks.len();
    for b in 0..original {
        let live_out = &live.live_out[b];
        let entry_params = if b == 0 {
            func.params.clone()
        } else {
            Vec::new()
        };
        let block = std::mem::replace(
            &mut func.blocks[b],
            Block {
                params: Vec::new(),
                insts: Vec::new(),
                end: End::Return(Val(0)),
                inlined: 0,
            },
        );
        let rebuilt = rewrite_block(func, block, &entry_params, live_out, &roots, &lent);
        func.blocks[b] = rebuilt;
        rewrite_edges(func, b, &live, &roots, &lent);
    }
    moves(func);
}

/// The parameters `func` borrows, by `Val`.
fn lent_params(func: &Func) -> Vec<bool> {
    let mut lent = vec![false; func.kinds.len()];
    for p in func.borrowed_params() {
        lent[p.0 as usize] = true;
    }
    lent
}

/// Whether `v` is a value the frame owns: an owned value that is neither borrowed from
/// another (`roots`) nor a parameter the function borrows (`lent`).
fn owned(func: &Func, v: Val, roots: &[Option<Val>], lent: &[bool]) -> bool {
    func.kind(v) == Kind::Value && roots[v.0 as usize].is_none() && !lent[v.0 as usize]
}

/// Removes each `d = dup a` that is followed at once by `drop a`: `a` is not used after
/// the copy, so the uses of `d` use `a` itself, and the reference the pair adds and gives
/// up is never made. Then numbers the values again without the ones removed (`compact`).
fn moves(func: &mut Func) {
    let mut moved: Vec<Option<Val>> = vec![None; func.kinds.len()];
    let mut any = false;
    for b in &mut func.blocks {
        let mut i = 0;
        while i + 1 < b.insts.len() {
            match (&b.insts[i].op, b.insts[i].dst, &b.insts[i + 1].op) {
                (Op::Dup { a }, Some(d), Op::Drop { a: dropped }) if a == dropped => {
                    moved[d.0 as usize] = Some(*a);
                    b.insts.drain(i..i + 2);
                    any = true;
                }
                _ => i += 1,
            }
        }
    }
    if !any {
        return;
    }
    // A copy of a copy that moved moves to the first value.
    let to = |mut v: Val| {
        while let Some(a) = moved[v.0 as usize] {
            v = a;
        }
        v
    };
    for b in &mut func.blocks {
        for inst in &mut b.insts {
            inst.op.each_operand_mut(|v| *v = to(*v));
        }
        b.end.each_operand_mut(|v| *v = to(*v));
    }
    compact(func);
}

/// Numbers the values of `func` again, in their order, without the values that nothing
/// defines. Gives the new number of each value, by its number before.
pub(crate) fn compact(func: &mut Func) -> Vec<Option<Val>> {
    let n = func.kinds.len();
    let mut defined = vec![false; n];
    for &p in &func.params {
        defined[p.0 as usize] = true;
    }
    for b in &func.blocks {
        for &p in &b.params {
            defined[p.0 as usize] = true;
        }
        for d in b.insts.iter().filter_map(|i| i.dst) {
            defined[d.0 as usize] = true;
        }
    }
    let mut number = vec![None; n];
    let mut kinds = Vec::with_capacity(n);
    for (i, &k) in func.kinds.iter().enumerate() {
        if defined[i] {
            number[i] = Some(Val(kinds.len() as u32));
            kinds.push(k);
        }
    }
    func.kinds = kinds;
    let new = |v: &mut Val| *v = number[v.0 as usize].expect("a value that is read is defined");
    func.params.iter_mut().for_each(new);
    for b in &mut func.blocks {
        b.params.iter_mut().for_each(new);
        for inst in &mut b.insts {
            if let Some(d) = &mut inst.dst {
                new(d);
            }
            inst.op.each_operand_mut(new);
        }
        b.end.each_operand_mut(new);
    }
    number
}

/// Rewrites the instructions of one block: copies before taking uses of values used
/// again, and drops after last borrows and unused definitions.
fn rewrite_block(
    func: &mut Func,
    block: Block,
    entry_params: &[Val],
    live_out: &Values,
    roots: &[Option<Val>],
    lent: &[bool],
) -> Block {
    let owned = |func: &Func, v: Val| owned(func, v, roots, lent);
    // The values read after the current point, starting with the end's. Only owned
    // values are asked for.
    let mut after = live_out.clone();
    block.end.each_operand(|v, _| after.insert(v));
    let mut out: Vec<Inst> = Vec::with_capacity(block.insts.len());
    let mut distinct: Vec<Val> = Vec::new();
    let mut operands: Vec<(Val, Use)> = Vec::new();
    for mut inst in block.insts.into_iter().rev() {
        let mut post = Vec::new();
        if let Some(d) = inst.dst.filter(|&d| owned(func, d)) {
            if !after.contains(d) {
                post.push(drop(d, inst.span));
            }
            after.remove(d);
        }
        operands.clear();
        inst.op.each_operand(|v, how| {
            if owned(func, v) {
                operands.push((v, how));
            } else if let Some(r) = roots[v.0 as usize].filter(|&r| owned(func, r)) {
                operands.push((r, Use::Borrow));
            }
        });
        let mut pre = Vec::new();
        distinct.clear();
        distinct.extend(operands.iter().map(|&(v, _)| v));
        distinct.sort_unstable();
        distinct.dedup();
        for &v in &distinct {
            let count = |how: Use| operands.iter().filter(|&&o| o == (v, how)).count();
            let takes = count(Use::Take);
            let borrows = count(Use::Borrow) + count(Use::Write);
            let later = after.contains(v);
            if takes == 0 {
                if !later {
                    post.push(drop(v, inst.span));
                }
            } else {
                let copies = if later || borrows > 0 {
                    takes
                } else {
                    takes - 1
                };
                for _ in 0..copies {
                    let copy = new_val(func);
                    pre.push(Inst {
                        dst: Some(copy),
                        op: Op::Dup { a: v },
                        span: inst.span,
                    });
                    replace_take(&mut inst.op, v, copy);
                }
                if !later && borrows > 0 {
                    post.push(drop(v, inst.span));
                }
            }
            after.insert(v);
        }
        // `out` is built backward.
        out.extend(post.into_iter().rev());
        out.push(inst);
        out.extend(pre.into_iter().rev());
    }
    let start = out.last().map_or(Span::default(), |i| i.span);
    for &p in block.params.iter().chain(entry_params).rev() {
        if owned(func, p) && !after.contains(p) {
            out.push(drop(p, start));
        }
    }
    out.reverse();
    Block {
        params: block.params,
        insts: out,
        end: block.end,
        inlined: block.inlined,
    }
}

/// Puts the copies and drops of each jump out of block `b` on that jump: at the end of
/// the block for a `Jump`, and in a new block for a side of a `Branch`.
fn rewrite_edges(
    func: &mut Func,
    b: usize,
    live: &super::Liveness,
    roots: &[Option<Val>],
    lent: &[bool],
) {
    let owned = |func: &Func, v: Val| owned(func, v, roots, lent);
    // The owned values live out of the block or read by its end, in order.
    let held: Vec<Val> = {
        let block = &func.blocks[b];
        let mut held: Vec<Val> = live.live_out[b]
            .iter()
            .filter(|&v| owned(func, v))
            .collect();
        block.end.each_operand(|v, _| {
            if owned(func, v) {
                held.push(v);
            }
        });
        held.sort_unstable();
        held.dedup();
        held
    };
    let span = func.blocks[b]
        .insts
        .last()
        .map_or(Span::default(), |i| i.span);
    let targets: Vec<Target> = func.blocks[b].end.targets().into_iter().cloned().collect();
    let is_branch = matches!(func.blocks[b].end, End::Branch { .. } | End::Entry { .. });
    for (side, t) in targets.into_iter().enumerate() {
        let to = t.block.0 as usize;
        let target = &func.blocks[to];
        if matches!(target.end, End::Stop { .. }) && target.insts.is_empty() {
            continue;
        }
        let mut actions = Vec::new();
        let mut args = t.args.clone();
        for (i, &a) in t.args.iter().enumerate() {
            if !owned(func, a) {
                continue;
            }
            // A copy when the successor reads the value too, or a later argument takes
            // it.
            let again = live.live_in[to].contains(a) || t.args[i + 1..].contains(&a);
            if again {
                let copy = new_val(func);
                actions.push(Inst {
                    dst: Some(copy),
                    op: Op::Dup { a },
                    span,
                });
                args[i] = copy;
            }
        }
        for &v in &held {
            if !live.live_in[to].contains(v) && !t.args.contains(&v) {
                actions.push(drop(v, span));
            }
        }
        if actions.is_empty() {
            continue;
        }
        let target = Target {
            block: t.block,
            args,
        };
        if !is_branch {
            func.blocks[b].insts.extend(actions);
            func.blocks[b].end = End::Jump(target);
            continue;
        }
        // The drops on an edge stop nothing; they are in the body the edge leaves.
        let inlined = func.context_at_end(&func.blocks[b]);
        func.blocks.push(Block {
            params: Vec::new(),
            insts: actions,
            end: End::Jump(target),
            inlined,
        });
        let edge = Target {
            block: BlockId(func.blocks.len() as u32 - 1),
            args: Vec::new(),
        };
        match &mut func.blocks[b].end {
            End::Branch { then: first, .. } | End::Entry { checked: first, .. } if side == 0 => {
                *first = edge;
            }
            End::Branch { els: second, .. } | End::Entry { proved: second, .. } => *second = edge,
            _ => unreachable!("only a branch and an entry have two sides"),
        }
    }
}

fn drop(v: Val, span: Span) -> Inst {
    Inst {
        dst: None,
        op: Op::Drop { a: v },
        span,
    }
}

fn new_val(func: &mut Func) -> Val {
    func.kinds.push(Kind::Value);
    Val(func.kinds.len() as u32 - 1)
}

/// Replaces the first operand of `op` that takes `v` with `copy`.
fn replace_take(op: &mut Op, v: Val, copy: Val) {
    let slot = match op {
        Op::Drop { a } | Op::Unbox { a, .. } => Some(a),
        Op::Call { args, borrows, .. }
        | Op::CallLambda { args, borrows, .. }
        | Op::CallExtern { args, borrows, .. } => {
            let b = *borrows;
            (args.iter_mut().enumerate())
                .find(|(i, a)| **a == v && !b.has(*i))
                .map(|(_, a)| a)
        }
        Op::CallBuiltin { args, .. }
        | Op::Spawn { args, .. }
        | Op::MakeList { items: args }
        | Op::MakeRecord { fields: args }
        | Op::MakeVariant { values: args, .. } => args.iter_mut().find(|a| **a == v),
        Op::UpdateRecord { base, values, .. } => std::iter::once(base)
            .chain(values.iter_mut())
            .find(|a| **a == v),
        Op::MakeClosure { captures, .. } => captures.iter_mut().find(|a| **a == v),
        Op::CallValue { f, args, .. } => {
            std::iter::once(f).chain(args.iter_mut()).find(|a| **a == v)
        }
        Op::ElementUpdate { list, .. } => Some(list).filter(|a| **a == v),
        Op::ListPutAt { list, value, .. } => [list, value].into_iter().find(|a| **a == v),
        Op::Channel {
            value: Some(value), ..
        } => Some(value).filter(|a| **a == v),
        Op::Select { arms, .. } => arms.iter_mut().find_map(|arm| match arm {
            super::SelectArm::Send { value, .. } if *value == v => Some(value),
            _ => None,
        }),
        Op::ListSet { list, value, .. } | Op::ListPush { list, value } => {
            [list, value].into_iter().find(|a| **a == v)
        }
        Op::BytesPush { bytes, .. } => Some(bytes).filter(|a| **a == v),
        Op::MapTakeAt { default, .. } => Some(default),
        Op::MapPutAt { map, key, value } => [map, key, value].into_iter().find(|a| **a == v),
        _ => None,
    };
    match slot {
        Some(a) if *a == v => *a = copy,
        _ => unreachable!("{op:?} does not take {v}"),
    }
}

//! Checks that a function in the typed form is well formed. Lowering runs it on every
//! function it builds; a failure is a bug in the compiler, not in the program.

use super::dominance::Dominance;
use super::live::Values;
use super::{
    Block, Builtin, Const, End, Func, Kind, Op, Part, SelectArm, SelectLast, Target, Use, Val,
};
use crate::check::IntKind;
use crate::compile::{Arith, ChannelOp, Rel};
use crate::vm;
use std::cell::Cell;
use std::collections::HashMap;

/// Who verifies the form that a pass over a private copy made. Several passes change one
/// function, and `verify` of the last form covers what each of them did.
#[derive(Clone, Copy)]
pub(crate) struct Checks<'a> {
    audited: bool,
    /// Set by a pass that leaves its form to the caller. `None` when the pass verifies it.
    left: Option<&'a Cell<bool>>,
}

impl<'a> Checks<'a> {
    /// Each pass verifies what it made, in a form that is `audited` or not.
    pub(crate) fn each(audited: bool) -> Self {
        Self {
            audited,
            left: None,
        }
    }

    /// The caller verifies the last form when `left` is set.
    #[cfg(all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    ))]
    pub(crate) fn last(audited: bool, left: &'a Cell<bool>) -> Self {
        Self {
            audited,
            left: Some(left),
        }
    }

    /// Whether the pass may give `f` to its caller. A debug build verifies every form, so
    /// that the tests find the pass that made a wrong one.
    pub(crate) fn accept(self, f: &Func) -> bool {
        if let Some(left) = self.left
            && !cfg!(debug_assertions)
        {
            left.set(true);
            return true;
        }
        let verified = verify(f, self.audited);
        debug_assert!(verified.is_ok(), "{verified:?}\n{f}");
        verified.is_ok()
    }
}

/// Where a value is defined: its block, and 0 for a parameter or `i + 1` for the
/// instruction at index `i`.
#[derive(Clone, Copy)]
struct Def {
    block: usize,
    at: usize,
}

/// Each `Received` reads what the `Receive` before it in the block kept, with only `Dup`
/// and `Drop` between them, which receive nothing.
fn check_received(b: &Block) -> Result<(), String> {
    let mut kept = false;
    // The same for each `Selected` and the `Select` before it.
    let mut selected = false;
    for (ii, inst) in b.insts.iter().enumerate() {
        match inst.op {
            Op::Receive { .. } => (kept, selected) = (true, false),
            Op::Select { .. } => (kept, selected) = (false, true),
            Op::Received if !kept => {
                return Err(format!(
                    "instruction {ii}: `received` without a `receive.value` before it"
                ));
            }
            Op::Selected if !selected => {
                return Err(format!(
                    "instruction {ii}: `selected` without a `select` before it"
                ));
            }
            Op::Received => kept = false,
            Op::Selected => selected = false,
            Op::Dup { .. } | Op::Drop { .. } => {}
            _ => (kept, selected) = (false, false),
        }
    }
    Ok(())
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
/// - the ownership rule (`ownership`);
/// - the borrow rule (`borrows`), which a parameter the function borrows follows too: it
///   is valid in the whole function, and used only as a borrowed value may be;
/// - every parameter the function borrows, and every argument a call passes borrowed, is
///   an owned value, and no argument of a call takes or writes the owned value that an
///   argument the call passes borrowed is, or is borrowed from (`check_call_roots`): the
///   callee reads that argument until it returns;
/// - an entry end passes no argument, and a `proved` check is only where every mode
///   may leave it out (`proved_checks`), for a form that is `audited` or not.
///
/// Every block ends by construction: `Block::end` is not optional.
pub fn verify(func: &Func, audited: bool) -> Result<(), String> {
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
    let dominance = Dominance::new(func, &preds)?;
    if let Some(i) = (0..64).find(|&i| {
        func.borrows.has(i)
            && func
                .params
                .get(i)
                .is_none_or(|&p| func.kind(p) != Kind::Value)
    }) {
        return Err(format!(
            "the function borrows parameter {i}, which is not an owned value"
        ));
    }
    let roots = func.roots();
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
            check_call_roots(func, &roots, &operands).map_err(at)?;
            for &(v, _) in &operands {
                check_reached(&defs, &dominance, v, bi, ii + 1).map_err(at)?;
            }
        }
        check_received(b).map_err(here)?;
        operands.clear();
        b.end.each_operand(|v, how| operands.push((v, how)));
        for &(v, _) in &operands {
            check_reached(&defs, &dominance, v, bi, b.insts.len() + 1).map_err(here)?;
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
            End::Entry { .. } if bi != 0 => {
                return Err(here("an entry end outside the first block".into()));
            }
            // The two sides start with the function's parameters and nothing else: the
            // interpreter and machine code go to a side with no move.
            End::Entry { checked, proved }
                if !checked.args.is_empty() || !proved.args.is_empty() =>
            {
                return Err(here("an entry end passes an argument".into()));
            }
            // Machine code writes the first block of such a function once for each
            // side, after a prologue of its own.
            End::Entry { .. } if b.insts.iter().any(|i| !matches!(i.op, Op::Drop { .. })) => {
                return Err(here(
                    "the first block of a function with an entry end holds an instruction that is not a drop".into(),
                ));
            }
            _ => {}
        }
        for t in b.end.each_target() {
            check_target(func, t).map_err(here)?;
        }
    }
    proved_checks(func, audited)?;
    let borrowed = func.borrowed();
    ownership(func, &dominance.order, &borrowed)?;
    borrows(func, &dominance, &borrowed, roots)
}

/// Checks the flag of each `Check` (plan 097). A `proved` check is one the modes may
/// leave out, so it passes only where every mode agrees on what that means:
///
/// - in a form that is audited. Any other form had its proved checks removed
///   (`prove::drop_checks`); one left over would stop the interpreter's translation
///   and be a check that machine code runs.
/// - as an `ensures`, or as a `requires` on the side of `End::Entry` that only a
///   proved call enters. A `requires` that a call from anywhere else runs (the
///   `checked` side and what it reaches, or a form with no entry end, such as a
///   function value's) is the one check such a call has.
fn proved_checks(func: &Func, audited: bool) -> Result<(), String> {
    // The blocks a call that is not proved runs.
    let mut checked = vec![false; func.blocks.len()];
    let mut todo = vec![match &func.blocks[0].end {
        End::Entry { checked, .. } => checked.block.0 as usize,
        _ => 0,
    }];
    while let Some(b) = todo.pop() {
        if std::mem::replace(&mut checked[b], true) {
            continue;
        }
        todo.extend(func.blocks[b].end.each_target().map(|t| t.block.0 as usize));
    }
    for (bi, b) in func.blocks.iter().enumerate() {
        for (ii, inst) in b.insts.iter().enumerate() {
            let Op::Check {
                message,
                proved: true,
                ..
            } = &inst.op
            else {
                continue;
            };
            let at = |what: &str| Err(format!("b{bi}, instruction {ii}: {what}"));
            if !audited {
                return at("a proved check in a form that is not audited");
            }
            if message.starts_with("`requires ") {
                if checked[bi] {
                    return at("a proved `requires` check that a call that is not proved runs");
                }
            } else if !message.starts_with("`ensures ") {
                return at("a proved check that is not a `requires` or an `ensures`");
            }
        }
    }
    Ok(())
}

/// Checks the ownership rule of the typed form (`Op::operands`, `End::operands`): every
/// owned value, on every path from its definition, is given up exactly once, and is not
/// used after that. A block's owned values must be the same on every path into it, so
/// a value given up on one path to a join only is an error. A block that holds only a
/// `Stop` accepts any set: the program stops there, and the frame's owned values are
/// dropped with it. Each error names the function, the value, and a path from the
/// entry.
///
/// A function that passes is then checked by `held_are_live`: a value a path holds is
/// read again on some path from there.
fn ownership(func: &Func, order: &[usize], borrowed: &Values) -> Result<(), String> {
    let owned = |v: Val| func.kind(v) == Kind::Value && !borrowed.contains(v);
    let n = func.blocks.len();
    let values = func.kinds.len();
    let mut operands = Vec::new();
    // The owned values at the start of each block, before its parameters, and the
    // block that first jumped there with them, for the path in errors.
    let mut at_start: Vec<Option<Values>> = vec![None; n];
    let mut came_from: Vec<Option<usize>> = vec![None; n];
    let mut entry = Values::with_room(values);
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
    let give = |held: &mut Values, v: Val, how: Use, at: At| {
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
            let returns = matches!(block.end, End::Return(_));
            let how = if returns { Use::Take } else { Use::Borrow };
            if let Err(e) = give(&mut held, *v, how, at) {
                return fail(e, &came_from, b);
            }
            if let Some(v) = held.iter().next().filter(|_| returns) {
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
    held_are_live(func, &owned, &at_start)
}

/// Checks that every owned value a path holds is live (plan 102): at each position
/// where `ownership` found the value held, some path from there reads it. `at_start` is
/// the owned values at the start of each block, before its parameters.
///
/// Machine code relies on this. Owned values share frame slots by their live ranges
/// (`native::regs::owned_slots`), so a value that is held where it is dead may have its
/// slot written by another value, with no drop of the first. `own` gives a value up at
/// its last use, and the rule of `ownership` alone does not say so: a value held and
/// never read again in a loop that never returns passed it, since no `Return` is reached
/// with the value held.
///
/// A value stops being live after its last read in a block, when it is not live out of
/// the block (`liveness`), so the check is made at the start of each block, for every
/// value held there, and after each instruction, for its result and for the operands it
/// read and did not take. A block that only stops is reached with any set, as in
/// `ownership`: nothing is defined between the jump there and the stop, which drops
/// the frame's slots.
fn held_are_live(
    func: &Func,
    owned: &dyn Fn(Val) -> bool,
    at_start: &[Option<Values>],
) -> Result<(), String> {
    if !func.holds_owned() {
        return Ok(());
    }
    // Where a `Return` can be reached, `ownership` has checked this already: a value
    // held there is given up before that `Return`, and giving it up reads it. So the
    // check is needed only in a function with a block, other than one that only stops,
    // from which no `Return` is reached: a loop that never ends, or instructions that
    // lead only to stops. Most functions have none, and skip the live values.
    let only_stops = |b: &Block| matches!(b.end, End::Stop { .. }) && b.insts.is_empty();
    let mut returns: Vec<bool> = (func.blocks.iter())
        .map(|b| matches!(b.end, End::Return(_)))
        .collect();
    loop {
        let mut changed = false;
        for (b, block) in func.blocks.iter().enumerate().rev() {
            if !returns[b] && block.end.each_target().any(|t| returns[t.block.0 as usize]) {
                returns[b] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    if (func.blocks.iter().zip(&returns)).all(|(b, &reached)| reached || only_stops(b)) {
        return Ok(());
    }
    let live = super::liveness(func);
    // By `Val`: the last position of the block being checked that reads the value, an
    // instruction's index or the count of instructions for the block's end, and the
    // block that position is in, counted from 1.
    let mut last = vec![0usize; func.kinds.len()];
    let mut seen = vec![0usize; func.kinds.len()];
    let fail = |v: Val, at: String| {
        Err(format!(
            "in `{}`, {v} is held {at} and never read again",
            func.name
        ))
    };
    let mut operands = Vec::new();
    for (b, block) in func.blocks.iter().enumerate() {
        let Some(mut held) = at_start[b].clone() else {
            continue;
        };
        if only_stops(block) {
            continue;
        }
        let end = block.insts.len();
        for (ii, inst) in block.insts.iter().enumerate() {
            inst.op.each_operand(|v, _| {
                (seen[v.0 as usize], last[v.0 as usize]) = (b + 1, ii);
            });
        }
        let mut at_end = |v: Val| (seen[v.0 as usize], last[v.0 as usize]) = (b + 1, end);
        block.end.each_operand(|v, _| at_end(v));
        for t in block.end.each_target() {
            t.args.iter().for_each(|&a| at_end(a));
        }
        // Whether `v` is read after position `after` of the block, or at any position of
        // it for `None`.
        let read_after = |v: Val, after: Option<usize>| {
            let i = v.0 as usize;
            seen[i] == b + 1 && after.is_none_or(|p| last[i] > p) || live.live_out[b].contains(v)
        };
        for &p in block.params.iter().filter(|&&p| owned(p)) {
            held.insert(p);
        }
        if let Some(v) = held.iter().find(|&v| !read_after(v, None)) {
            return fail(v, format!("at the start of b{b}"));
        }
        for (ii, inst) in block.insts.iter().enumerate() {
            operands.clear();
            inst.op.each_operand(|v, how| operands.push((v, how)));
            let kept = (operands.iter())
                .filter(|&&(v, how)| owned(v) && how != Use::Take)
                .map(|&(v, _)| v);
            let result = inst.dst.filter(|&d| owned(d));
            if let Some(v) = kept.chain(result).find(|&v| !read_after(v, Some(ii))) {
                return fail(v, format!("after b{b}, instruction {ii}"));
            }
        }
    }
    Ok(())
}

/// Checks the borrow rule of the typed form (see `mod.rs`): a borrowed value is used only
/// by an instruction of `Op::reads_borrowed`, never by a block end, and at each use it is
/// valid: on every path from its `Borrow` to the use, its root is neither taken nor
/// written in place (`Use::Write`). A `Borrow` of a borrowed holder needs the holder
/// valid there; one of an owned holder needs it owned, which `ownership` checks.
///
/// The valid values at the start of each block are those valid at the end of every path
/// into it, found by repeating the blocks in reverse postorder until no set that a block
/// read before it changed does. Only a jump back changes one, so the uses in a function
/// with no loop are checked in the first pass: the sets of a block are then complete before
/// the pass reads it. The sets only shrink, from all values at an unvisited block, so this
/// ends.
///
/// `borrowed` is `Func::borrowed` and `root` is `Func::roots`.
fn borrows(
    func: &Func,
    dominance: &Dominance,
    borrowed: &Values,
    mut root: Vec<Option<Val>>,
) -> Result<(), String> {
    if borrowed.iter().next().is_none() {
        return Ok(());
    }
    let n = func.blocks.len();
    let values = func.kinds.len();
    // The addresses of map entries, each with the map it was found in. A take or a write of
    // the map ends the address as it ends a borrowed value.
    let mut entries = HashMap::new();
    // The number of entries of each map that `EntryAt` reads, as `entries`.
    let mut sizes = HashMap::new();
    for inst in func.blocks.iter().flat_map(|b| &b.insts) {
        let Some(d) = inst.dst else { continue };
        let map = match &inst.op {
            Op::CallExtern {
                builtin:
                    Some(
                        vm::Builtin::MapFind
                        | vm::Builtin::MapFindNear
                        | vm::Builtin::SplitFind
                        | vm::Builtin::MapFirst,
                    ),
                args,
                ..
            } => args[0],
            &Op::EntryAt { map, .. } => map,
            Op::CallExtern {
                builtin: Some(vm::Builtin::MapSize),
                args,
                ..
            } => {
                sizes.insert(d, args[0]);
                continue;
            }
            _ => continue,
        };
        entries.insert(d, map);
        root[d.0 as usize] = Some(root[map.0 as usize].unwrap_or(map));
    }
    let mut valid_in: Vec<Option<Values>> = vec![None; n];
    // A parameter the function borrows is valid from the entry on: its caller keeps it.
    let mut entry = Values::with_room(values);
    for p in func.borrowed_params() {
        entry.insert(p);
    }
    valid_in[0] = Some(entry);
    let mut operands = Vec::new();
    // By root: the values that end with it.
    let mut held_by = vec![Vec::new(); values];
    for b in borrowed.iter().chain(entries.keys().copied()) {
        if let Some(r) = root[b.0 as usize] {
            held_by[r.0 as usize].push(b);
        }
    }
    // Ends the values whose root `v` is, when `how` takes or writes it.
    let end_root = |valid: &mut Values, v: Val, how: Use| {
        if how != Use::Borrow && !borrowed.contains(v) {
            held_by[v.0 as usize].iter().for_each(|&b| valid.remove(b));
        }
    };
    // `check` is false while the sets are found, and true for the pass that checks the
    // uses against them.
    let mut pass = |check: bool, valid_in: &mut Vec<Option<Values>>| -> Result<bool, String> {
        let mut changed = false;
        for &b in &dominance.order {
            let block = &func.blocks[b];
            let Some(mut valid) = valid_in[b].clone() else {
                continue;
            };
            for (ii, inst) in block.insts.iter().enumerate() {
                operands.clear();
                inst.op.each_operand(|v, how| operands.push((v, how)));
                for &(v, how) in &operands {
                    if !check || !borrowed.contains(v) {
                        continue;
                    }
                    let at = At::Inst(b, ii);
                    // A copy of a borrowed value has a reference of its own.
                    let reads = inst.op.reads_borrowed() || matches!(inst.op, Op::Dup { .. });
                    if how != Use::Borrow || !reads {
                        return Err(format!(
                            "in `{}`, borrowed value {v} is used by an instruction that may keep or change it, at {at}",
                            func.name
                        ));
                    }
                    if !valid.contains(v) {
                        let r =
                            root[v.0 as usize].expect("a borrowed value that can end has a root");
                        return Err(format!(
                            "in `{}`, borrowed value {v} is used after its root {r} is given up or written, at {at}",
                            func.name
                        ));
                    }
                }
                let read = match inst.op {
                    Op::Borrow {
                        holder,
                        part: Part::Entry(entry),
                    } => Some((holder, entry)),
                    Op::EntryNumber { map, entry } | Op::EntrySet { map, entry, .. } => {
                        Some((map, entry))
                    }
                    // The address of the first entry must be that of `map` now, and so
                    // must the number of entries.
                    Op::EntryAt {
                        map, first, size, ..
                    } => {
                        if check && sizes.get(&size) != Some(&map) {
                            return Err(format!(
                                "in `{}`, {size} is not the size of {map}, at {}",
                                func.name,
                                At::Inst(b, ii)
                            ));
                        }
                        Some((map, first))
                    }
                    _ => None,
                };
                if let Some((holder, entry)) = read
                    && check
                    && (entries.get(&entry) != Some(&holder) || !valid.contains(entry))
                {
                    return Err(format!(
                        "in `{}`, {entry} is not the address of an entry that {holder} still has, at {}",
                        func.name,
                        At::Inst(b, ii)
                    ));
                }
                for &(v, how) in &operands {
                    end_root(&mut valid, v, how);
                }
                if let Some(d) =
                    (inst.dst).filter(|&d| borrowed.contains(d) || entries.contains_key(&d))
                {
                    valid.insert(d);
                }
            }
            if check {
                let mut used = None;
                block.end.each_operand(|v, _| {
                    if borrowed.contains(v) {
                        used = used.or(Some(v));
                    }
                });
                if let Some(v) = used {
                    return Err(format!(
                        "in `{}`, borrowed value {v} is passed on by {}",
                        func.name,
                        At::End(b)
                    ));
                }
            }
            for t in block.end.each_target() {
                let mut out = valid.clone();
                for &a in &t.args {
                    end_root(&mut out, a, Use::Take);
                }
                let to = t.block.0 as usize;
                match &mut valid_in[to] {
                    None => valid_in[to] = Some(out),
                    Some(before) => {
                        let shrunk = before.keep_common(&out);
                        changed |= shrunk && dominance.rank(to) <= dominance.rank(b);
                    }
                }
            }
        }
        Ok(changed)
    };
    while dominance.loops && pass(false, &mut valid_in)? {}
    pass(true, &mut valid_in).map(|_| ())
}

/// Checks the arguments of a call, `operands`: each argument at a position it borrows is
/// an owned value, and no argument at a position it takes is that value, or the root it is
/// borrowed from. Such a call would give the callee a reference it may give up while it
/// still reads the borrowed argument. A borrowed parameter of `func` has no root here,
/// and `borrows` rejects any take of it.
fn check_call_roots(
    func: &Func,
    roots: &[Option<Val>],
    operands: &[(Val, Use)],
) -> Result<(), String> {
    // Only a call has an operand that it borrows among operands it takes.
    if !operands.iter().any(|&(_, how)| how == Use::Take) {
        return Ok(());
    }
    for &(a, how) in operands {
        if how != Use::Borrow || func.kind(a) != Kind::Value {
            continue;
        }
        let r = roots[a.0 as usize].unwrap_or(a);
        if let Some(&(t, _)) = operands
            .iter()
            .find(|&&(t, how)| how != Use::Borrow && t == r)
        {
            return Err(format!(
                "a call passes {a} borrowed and takes {t}, which it is borrowed from"
            ));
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

/// Fails when a block names a body that `Func::inlined` does not hold, when a body is
/// inside one that is not earlier, when an `Enter` or a `Leave` is not at an edge of the
/// body it names, when a jump goes to a block that starts in another body than the one the
/// jump is in, or when a body returns from the function.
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
    }
    let mut ends = Vec::with_capacity(func.blocks.len());
    for (bi, b) in func.blocks.iter().enumerate() {
        let mut at = b.inlined;
        for inst in &b.insts {
            let wrong = match inst.op {
                Op::Enter(k) => (func.inlined.get((k as usize).wrapping_sub(1)))
                    .is_none_or(|i| i.outer != at || i.call != inst.span),
                Op::Leave(k) => k == 0 || k != at,
                _ => false,
            };
            if wrong {
                return Err(format!("b{bi} has an `{:?}` in inlined body {at}", inst.op));
            }
            at = func.context_after(at, &inst.op);
        }
        if at != 0 && matches!(b.end, End::Return(_)) {
            return Err(format!("b{bi} returns from inside inlined body {at}"));
        }
        ends.push(at);
    }
    for (bi, (b, at)) in func.blocks.iter().zip(ends).enumerate() {
        for t in b.end.each_target() {
            // `predecessors` fails for a block that is not there.
            let to = func.blocks.get(t.block.0 as usize);
            if let Some(to) = to.filter(|to| to.inlined != at) {
                return Err(format!(
                    "b{bi} goes from inlined body {at} to b{}, which starts in {}",
                    t.block.0, to.inlined
                ));
            }
        }
    }
    Ok(())
}

/// Checks that the use of `v` at position `at` of block `block` is reached only through
/// its definition.
fn check_reached(
    defs: &[Def],
    dominance: &Dominance,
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
        dominance.dominates(def.block, block)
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
        Op::IntArith {
            kind: k,
            op,
            a,
            b,
            proved,
        } => {
            // A flag only where there is a check to leave out (plan 097).
            let divides = matches!(op, Arith::Div | Arith::Rem);
            if proved.bounded_remainder && (*op != Arith::Rem || k.signed() || !proved.zero) {
                return Err("invalid unsigned remainder bound".into());
            }
            if proved.zero && !divides {
                return Err("a proved divisor on an instruction that does not divide".into());
            }
            if proved.overflow && divides && !k.signed() {
                return Err(format!(
                    "a proved overflow on a division of {}, which cannot overflow",
                    k.name()
                ));
            }
            expect(*a, Kind::Int(*k))?;
            expect(*b, Kind::Int(*k))?;
            Some(Kind::Int(*k))
        }
        Op::IntBit {
            kind: k,
            op,
            a,
            b,
            proved,
        } => {
            expect(*a, Kind::Int(*k))?;
            let count = match op {
                crate::compile::BitOp::Shl | crate::compile::BitOp::Shr => IntKind::I64,
                _ if *proved => {
                    return Err("a proved count on a bit operator that is not a shift".into());
                }
                _ => *k,
            };
            expect(*b, Kind::Int(count))?;
            Some(Kind::Int(*k))
        }
        Op::IntNot { kind: k, a } => {
            expect(*a, Kind::Int(*k))?;
            Some(Kind::Int(*k))
        }
        Op::IntNeg { kind: k, a, .. } => {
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
        Op::Call { args, borrows, .. }
        | Op::CallLambda { args, borrows, .. }
        | Op::CallExtern { args, borrows, .. }
            if (0..64)
                .any(|i| borrows.has(i) && args.get(i).is_none_or(|&a| kind(a) != Kind::Value)) =>
        {
            return Err("a call passes borrowed an argument that is not an owned value".into());
        }
        Op::Call { .. } | Op::CallExtern { .. } | Op::CallLambda { .. } => match dst {
            Some(d) => Some(kind(d)),
            None => return Err("a call defines no value".into()),
        },
        // The callee's kinds are checked as a call's are.
        Op::Spawn { .. } => Some(Kind::Value),
        Op::Wait { task } => {
            expect(*task, Kind::Value)?;
            match dst {
                Some(d) => Some(kind(d)),
                None => return Err("a wait defines no value".into()),
            }
        }
        Op::MakeChannel { capacity } => {
            expect(*capacity, Kind::Int(IntKind::I64))?;
            Some(Kind::Value)
        }
        Op::Channel { op, chan, value } => {
            expect(*chan, Kind::Value)?;
            match (op, value) {
                (ChannelOp::Send, Some(v)) => {
                    expect(*v, Kind::Value)?;
                    Some(Kind::Unit)
                }
                (ChannelOp::Close, None) => Some(Kind::Unit),
                (ChannelOp::Receive, None) => Some(Kind::Value),
                _ => {
                    return Err(format!(
                        "a channel instruction {op:?} with the wrong operands"
                    ));
                }
            }
        }
        Op::Receive { chan } => {
            expect(*chan, Kind::Value)?;
            Some(Kind::Value)
        }
        // Its place after a `Receive` is checked for the whole block (`check_received`).
        Op::Received => Some(Kind::Bool),
        Op::Select { arms, last, at } => {
            for arm in arms.iter() {
                match *arm {
                    SelectArm::Receive { chan } => expect(chan, Kind::Value)?,
                    SelectArm::Send { chan, value } => {
                        expect(chan, Kind::Value)?;
                        expect(value, Kind::Value)?;
                    }
                    SelectArm::Wait { task } => expect(task, Kind::Value)?,
                    SelectArm::NetAccept { sock } => expect(sock, Kind::Value)?,
                    SelectArm::NetRead { sock, max } | SelectArm::UdpRecv { sock, max } => {
                        expect(sock, Kind::Value)?;
                        expect(max, Kind::Value)?;
                    }
                }
            }
            if let SelectLast::After(ms) = last {
                expect(*ms, Kind::Int(IntKind::I64))?;
            }
            let spans = arms.len() + usize::from(*last != SelectLast::None);
            if at.len() != spans {
                return Err(format!(
                    "a select of {spans} arm(s) with {} span(s)",
                    at.len()
                ));
            }
            Some(Kind::Value)
        }
        // Its place after a `Select` is checked for the whole block (`check_received`).
        Op::Selected => Some(Kind::Int(IntKind::I64)),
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
        Op::BytesGet { bytes, index } => {
            expect(*bytes, Kind::Value)?;
            expect(*index, Kind::Int(IntKind::I64))?;
            Some(Kind::Int(IntKind::U8))
        }
        Op::BytesRead {
            bytes, at, width, ..
        } => {
            expect(*bytes, Kind::Value)?;
            expect(*at, Kind::Int(IntKind::I64))?;
            Some(match width {
                crate::vm::Width::U16 => Kind::Int(IntKind::I64),
                crate::vm::Width::U32 => Kind::Int(IntKind::U32),
                crate::vm::Width::U64 => Kind::Int(IntKind::U64),
            })
        }
        Op::BytesPush { bytes, byte } => {
            expect(*bytes, Kind::Value)?;
            expect(*byte, Kind::Int(IntKind::U8))?;
            Some(Kind::Value)
        }
        Op::ListLen { list: a } | Op::BytesLen { bytes: a } => {
            expect(*a, Kind::Value)?;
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
        Op::Borrow { holder, part } => {
            expect(*holder, Kind::Value)?;
            if let Part::Element(index) | Part::Entry(index) = part {
                expect(*index, Kind::Int(IntKind::I64))?;
            }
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
        Op::DivideBy {
            a,
            inverse,
            shift,
            remainder,
            ..
        } => {
            let k = match kind(*a) {
                Kind::Int(k) if k != IntKind::U64 => Kind::Int(k),
                other => return Err(format!("a {other} is divided by an inverse")),
            };
            expect(*inverse, Kind::Int(IntKind::I64))?;
            if let Some(d) = remainder {
                expect(*d, k)?;
            }
            if *shift > 62 {
                return Err(format!("an inverse shifts by {shift}"));
            }
            Some(k)
        }
        Op::EntryAt {
            map,
            first,
            index,
            size,
        } => {
            expect(*map, Kind::Value)?;
            for v in [first, index, size] {
                expect(*v, Kind::Int(IntKind::I64))?;
            }
            Some(Kind::Int(IntKind::I64))
        }
        Op::EntryNumber { map, entry } => {
            expect(*map, Kind::Value)?;
            expect(*entry, Kind::Int(IntKind::I64))?;
            match dst.map(kind) {
                Some(k) if k.is_flat() => Some(k),
                _ => return Err("a number read of an entry defines no number".into()),
            }
        }
        Op::EntrySet {
            map,
            entry,
            values,
            record,
        } => {
            expect(*map, Kind::Value)?;
            expect(*entry, Kind::Int(IntKind::I64))?;
            if values.is_empty() || (!record && values.len() != 1) {
                return Err(format!("an entry is written with {} values", values.len()));
            }
            for &v in values {
                if !kind(v).is_flat() {
                    return Err(format!("a {} is written into an entry", kind(v)));
                }
            }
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
        Op::CallValue { f, args, .. } => {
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
        Op::ElementUpdate {
            list,
            index,
            values,
            positions,
        } => {
            expect(*list, Kind::Value)?;
            expect(*index, Kind::Int(IntKind::I64))?;
            if values.len() != positions.len() {
                return Err(format!(
                    "an element update writes {} values at {} positions",
                    values.len(),
                    positions.len()
                ));
            }
            if let Some(v) = values.iter().find(|&&v| kind(v) == Kind::Value) {
                return Err(format!("an element update writes the owned value {v}"));
            }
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
        Op::Step | Op::Enter(_) | Op::Leave(_) => None,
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
    let params = builtin.params();
    if args.len() != params.len() {
        return Err(format!(
            "`{}` takes {} arguments, not {}",
            builtin.name(),
            params.len(),
            args.len()
        ));
    }
    for (a, k) in args.iter().zip(params) {
        expect(*a, *k)?;
    }
    Ok(())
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
            borrows: crate::tir::Borrows::NONE,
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
                                proved: crate::tir::Proved::NONE,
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
        let e = verify(f, false).expect_err("the function breaks a rule");
        assert!(e.contains(part), "{e}");
    }

    #[test]
    fn a_well_formed_function_passes() {
        assert_eq!(verify(&good(), false), Ok(()));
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

    /// A debug build verifies the form at once, and stops at a wrong one.
    #[cfg(all(
        not(debug_assertions),
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    ))]
    #[test]
    fn a_form_left_to_the_caller_is_noted_and_a_pass_that_verifies_refuses_a_wrong_one() {
        let mut wrong = good();
        wrong.blocks[2].insts.swap(0, 1);
        let left = Cell::new(false);
        assert!(Checks::each(false).accept(&good()));
        assert!(!Checks::each(false).accept(&wrong));
        assert!(!left.get());
        assert!(Checks::last(false, &left).accept(&wrong));
        assert!(left.get());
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
            proved: crate::tir::Proved::NONE,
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
            proved: false,
            kind: IntKind::U8,
            a: Val(0),
        };
        fails(&f, "negation of U8, which has no sign");
    }

    #[test]
    fn a_flag_of_a_proved_site_passes_only_where_a_check_can_be_left_out() {
        use crate::tir::Proved;
        let add = |proved: Proved| Op::IntArith {
            proved,
            kind: IntKind::I64,
            op: Arith::Add,
            a: Val(0),
            b: Val(3),
        };
        // A sum whose overflow is proved.
        let mut f = good();
        f.blocks[2].insts[1].op = add(Proved {
            overflow: true,
            zero: false,
            bounded_remainder: false,
        });
        assert_eq!(verify(&f, false), Ok(()));
        // A sum has no divisor.
        f.blocks[2].insts[1].op = add(Proved {
            overflow: false,
            zero: true,
            bounded_remainder: false,
        });
        fails(
            &f,
            "a proved divisor on an instruction that does not divide",
        );
        // An unsigned quotient always fits, so no site proves it.
        let mut f = good();
        f.kinds = vec![Kind::Int(IntKind::U64); 6];
        let divide = Op::IntArith {
            proved: Proved {
                overflow: true,
                zero: true,
                bounded_remainder: false,
            },
            kind: IntKind::U64,
            op: Arith::Div,
            a: Val(0),
            b: Val(3),
        };
        let refused = check_inst(&f, Some(Val(4)), &divide).unwrap_err();
        assert_eq!(
            refused,
            "a proved overflow on a division of U64, which cannot overflow"
        );
        // `&` has no count to prove.
        let mut f = good();
        f.blocks[2].insts[1].op = Op::IntBit {
            proved: true,
            kind: IntKind::I64,
            op: crate::compile::BitOp::And,
            a: Val(0),
            b: Val(3),
        };
        fails(&f, "a proved count on a bit operator that is not a shift");
    }

    #[test]
    fn an_entry_end_passes_only_as_the_end_of_a_first_block_that_holds_drops() {
        let entry = |checked: u32, proved: u32| End::Entry {
            checked: Target {
                block: BlockId(checked),
                args: vec![],
            },
            proved: Target {
                block: BlockId(proved),
                args: vec![],
            },
        };
        // The first block of `good` computes a compare.
        let mut f = good();
        f.blocks[0].end = entry(1, 2);
        fails(
            &f,
            "the first block of a function with an entry end holds an instruction that is not a drop",
        );
        let mut f = good();
        f.blocks[1].end = entry(3, 3);
        fails(&f, "an entry end outside the first block");
    }

    fn check(cond: u32, message: &str, proved: bool) -> Inst {
        inst(
            None,
            Op::Check {
                cond: Val(cond),
                message: message.into(),
                proved,
            },
        )
    }

    /// `f(v0)` with `requires v0 > 0`, written on both sides of an entry end: b1 for
    /// every call that is not proved, b2 for a proved one.
    fn with_entry() -> Func {
        let side = |zero: u32, cond: u32, proved: bool| {
            block(
                &[],
                vec![
                    inst(Some(zero), Op::Const(Const::Int(0))),
                    inst(
                        Some(cond),
                        Op::Compare {
                            kind: I64,
                            rel: Rel::Lt,
                            a: Val(zero),
                            b: Val(0),
                        },
                    ),
                    check(cond, "`requires x > 0` failed", proved),
                ],
                jump(3, vec![]),
            )
        };
        func(
            &[0],
            I64,
            vec![I64, I64, Kind::Bool, I64, Kind::Bool],
            vec![
                block(
                    &[],
                    vec![],
                    End::Entry {
                        checked: Target {
                            block: BlockId(1),
                            args: vec![],
                        },
                        proved: Target {
                            block: BlockId(2),
                            args: vec![],
                        },
                    },
                ),
                side(1, 2, false),
                side(3, 4, true),
                block(&[], vec![], End::Return(Val(0))),
            ],
        )
    }

    fn fails_audited(f: &Func, part: &str) {
        let e = verify(f, true).expect_err("the function breaks a rule");
        assert!(e.contains(part), "{e}");
    }

    #[test]
    fn a_proved_check_passes_only_in_a_form_that_is_audited() {
        let f = with_entry();
        assert_eq!(verify(&f, true), Ok(()));
        fails(
            &f,
            "b2, instruction 2: a proved check in a form that is not audited",
        );
        // An `ensures` too.
        let mut f = good();
        f.blocks[0]
            .insts
            .push(check(2, "`ensures result < 2` failed", true));
        assert_eq!(verify(&f, true), Ok(()));
        fails(&f, "a proved check in a form that is not audited");
    }

    #[test]
    fn a_proved_requires_check_on_the_side_of_calls_that_are_not_proved_fails() {
        let mut f = with_entry();
        f.blocks[1].insts[2] = check(2, "`requires x > 0` failed", true);
        fails_audited(
            &f,
            "b1, instruction 2: a proved `requires` check that a call that is not proved runs",
        );
        // Past the two sides, every call runs the block.
        let mut f = with_entry();
        f.kinds.push(Kind::Bool);
        f.blocks[3].insts = vec![
            inst(Some(5), Op::Const(Const::Bool(true))),
            check(5, "`requires x > 0` failed", true),
        ];
        fails_audited(
            &f,
            "b3, instruction 1: a proved `requires` check that a call that is not proved runs",
        );
        // A form with no entry end has one way in, for every call.
        let mut f = good();
        f.blocks[0]
            .insts
            .push(check(2, "`requires x < 2` failed", true));
        fails_audited(
            &f,
            "a proved `requires` check that a call that is not proved runs",
        );
    }

    #[test]
    fn a_proved_check_that_is_no_contract_fails() {
        let mut f = good();
        f.blocks[0].insts.push(check(2, "something else", true));
        fails_audited(
            &f,
            "a proved check that is not a `requires` or an `ensures`",
        );
    }

    #[test]
    fn an_entry_end_that_passes_an_argument_fails() {
        for side in 0..2 {
            let mut f = with_entry();
            let End::Entry { checked, proved } = &mut f.blocks[0].end else {
                unreachable!("`with_entry` starts with an entry end");
            };
            [checked, proved][side].args.push(Val(0));
            fails_audited(&f, "b0: an entry end passes an argument");
        }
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
            func: None,
        });
        fails(&f, &format!("b{last} returns from inside inlined body 1"));
        f.blocks[last].inlined = 0;
        f.inlined[0].outer = 1;
        fails(&f, "inlined body 1 is inside body 1");
    }

    #[test]
    fn an_edge_of_a_body_that_is_not_where_the_body_is_fails() {
        let edge = |op| inst(None, op);
        let with = |at: usize, insts: Vec<Inst>| {
            let mut f = good();
            f.inlined.push(crate::tir::Inlined {
                call: Span::default(),
                outer: 0,
                func: None,
            });
            f.blocks[at].insts.splice(0..0, insts);
            f
        };
        let last = good().blocks.len() - 1;
        let both = vec![edge(Op::Enter(1)), edge(Op::Leave(1))];
        assert_eq!(verify(&with(last, both), false), Ok(()));
        fails(&with(last, vec![edge(Op::Enter(2))]), "in inlined body 0");
        fails(&with(last, vec![edge(Op::Leave(1))]), "in inlined body 0");
        fails(
            &with(last, vec![edge(Op::Enter(1))]),
            "returns from inside inlined body 1",
        );
        fails(
            &with(0, vec![edge(Op::Enter(1))]),
            "b0 goes from inlined body 1",
        );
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
                proved: false,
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
        assert_eq!(verify(&owning(), false), Ok(()));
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
        assert_eq!(verify(&shaped(), false), Ok(()));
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
        assert_eq!(verify(&f, false), Ok(()));
        f.blocks[2].insts.push(inst(None, Op::Drop { a: Val(0) }));
        fails(
            &f,
            "v2 is owned on the jump from b0 to b2 but not on the jump from b1",
        );
    }

    /// `f(v0: Value) -> Unit` with values of `kinds` after `v0`: b0 jumps to b1, which
    /// jumps to itself for ever, so no `Return` is reached and the rule that a value is
    /// given up before one says nothing.
    fn never_returns(kinds: &[Kind], first: Vec<Inst>, body: Vec<Inst>) -> Func {
        let mut all = vec![VALUE];
        all.extend_from_slice(kinds);
        func(
            &[0],
            Kind::Unit,
            all,
            vec![
                block(&[], first, jump(1, vec![])),
                block(&[], body, jump(1, vec![])),
            ],
        )
    }

    #[test]
    fn a_value_held_and_never_read_again_in_a_loop_that_never_returns_fails() {
        let len = || inst(Some(1), Op::ListLen { list: Val(0) });
        let give_up = || inst(None, Op::Drop { a: Val(0) });
        let step = || inst(None, Op::Step);
        // Read in every pass: live wherever it is held.
        let f = never_returns(&[I64], vec![], vec![len(), step()]);
        assert_eq!(verify(&f, false), Ok(()));
        // Given up before the loop.
        let f = never_returns(&[I64], vec![len(), give_up()], vec![step()]);
        assert_eq!(verify(&f, false), Ok(()));
        // Held through the loop, which never reads it.
        fails(
            &never_returns(&[I64], vec![len()], vec![step()]),
            "in `t.f`, v0 is held after b0, instruction 0 and never read again",
        );
        fails(
            &never_returns(&[], vec![], vec![step()]),
            "in `t.f`, v0 is held at the start of b0 and never read again",
        );
        // A result that nothing reads, held through the loop.
        let boxed = inst(Some(2), Op::Box { a: Val(1) });
        fails(
            &never_returns(&[I64, VALUE], vec![len(), give_up(), boxed], vec![step()]),
            "in `t.f`, v2 is held after b0, instruction 2 and never read again",
        );
    }

    #[test]
    fn a_value_held_at_a_block_that_only_stops_passes_and_at_one_that_does_more_fails() {
        // b2 of `shaped` only stops, and is reached with v0 and v2 held.
        let mut f = shaped();
        assert_eq!(verify(&f, false), Ok(()));
        f.blocks[2].insts.push(inst(None, Op::Step));
        fails(&f, "is held at the start of b2 and never read again");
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
                            lent: false,
                        },
                    ),
                ],
                End::Return(Val(4)),
            )],
        )
    }

    #[test]
    fn a_function_that_makes_and_calls_a_function_value_passes() {
        assert_eq!(verify(&calling(), false), Ok(()));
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
            lent: false,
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
                            lent: false,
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
        assert_eq!(verify(&updating(), false), Ok(()));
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

    /// `f(list, i, c)`: borrows `a = list[i]` and `q = a.1`, reads `q` on both sides of a
    /// branch and after the join, then gives up the list.
    fn borrowing() -> Func {
        let field = |d: u32, record: u32| {
            inst(
                Some(d),
                Op::FieldNumber {
                    record: Val(record),
                    index: 0,
                },
            )
        };
        func(
            &[0, 1, 2],
            I64,
            vec![
                VALUE,
                I64,
                Kind::Bool,
                VALUE,
                VALUE,
                I64,
                I64,
                I64,
                I64,
                I64,
                I64,
            ],
            vec![
                block(
                    &[],
                    vec![
                        inst(
                            Some(3),
                            Op::Borrow {
                                holder: Val(0),
                                part: Part::Element(Val(1)),
                            },
                        ),
                        inst(
                            Some(4),
                            Op::Borrow {
                                holder: Val(3),
                                part: Part::Field(1),
                            },
                        ),
                        field(5, 4),
                    ],
                    branch(2, (1, vec![]), (2, vec![])),
                ),
                block(&[], vec![field(6, 3)], jump(3, vec![Val(6)])),
                block(&[], vec![field(7, 4)], jump(3, vec![Val(7)])),
                block(
                    &[8],
                    vec![
                        field(9, 4),
                        inst(None, Op::Drop { a: Val(0) }),
                        inst(
                            Some(10),
                            Op::IntArith {
                                proved: crate::tir::Proved::NONE,
                                kind: IntKind::I64,
                                op: Arith::Add,
                                a: Val(8),
                                b: Val(9),
                            },
                        ),
                    ],
                    End::Return(Val(10)),
                ),
            ],
        )
    }

    /// Adds `insts` to block `b` of `f` at `at`, with a value of kind `kind` for each new
    /// result.
    fn insert(f: &mut Func, b: usize, at: usize, insts: Vec<Inst>, kinds: &[Kind]) {
        f.kinds.extend_from_slice(kinds);
        let block = &mut f.blocks[b].insts;
        for (k, i) in insts.into_iter().enumerate() {
            block.insert(at + k, i);
        }
    }

    #[test]
    fn a_function_that_reads_borrowed_values_while_the_root_is_held_passes() {
        assert_eq!(verify(&borrowing(), false), Ok(()));
    }

    #[test]
    fn the_printed_form_shows_borrowed_reads() {
        let text = borrowing().to_string();
        assert!(text.contains("v3 = borrow index v0, v1"), "{text}");
        assert!(text.contains("v4 = borrow field v3, 1"), "{text}");
    }

    #[test]
    fn a_borrowed_value_used_after_its_root_is_dropped_fails() {
        let mut f = borrowing();
        // The drop of the list moves before the last read.
        let drop = f.blocks[3].insts.remove(1);
        f.blocks[3].insts.insert(0, drop);
        fails(&f, "v4 is used after its root v0 is given up or written");
    }

    #[test]
    fn a_borrowed_value_used_after_its_root_is_taken_fails() {
        let mut f = borrowing();
        // The list goes into a new list, which is given up; the drop of the list goes.
        f.blocks[3].insts.remove(1);
        let insts = vec![
            inst(
                Some(11),
                Op::MakeList {
                    items: vec![Val(0)],
                },
            ),
            inst(None, Op::Drop { a: Val(11) }),
        ];
        insert(&mut f, 3, 0, insts, &[VALUE]);
        fails(&f, "v4 is used after its root v0 is given up or written");
    }

    #[test]
    fn a_borrowed_value_used_after_its_root_is_written_in_place_fails() {
        for write in [
            Op::ListTakeAt {
                list: Val(0),
                index: Val(1),
            },
            Op::TakeField {
                record: Val(0),
                index: 0,
            },
        ] {
            let mut f = borrowing();
            let insts = vec![inst(Some(11), write), inst(None, Op::Drop { a: Val(11) })];
            insert(&mut f, 3, 0, insts, &[VALUE]);
            fails(&f, "v4 is used after its root v0 is given up or written");
        }
    }

    #[test]
    fn a_borrowed_value_whose_root_is_written_on_one_side_of_a_branch_fails_after_the_join() {
        let mut f = borrowing();
        let insts = vec![
            inst(
                Some(11),
                Op::ListTakeAt {
                    list: Val(0),
                    index: Val(1),
                },
            ),
            inst(None, Op::Drop { a: Val(11) }),
        ];
        insert(&mut f, 1, 1, insts, &[VALUE]);
        fails(
            &f,
            "v4 is used after its root v0 is given up or written, at b3",
        );
    }

    /// A loop that reads the borrowed `a = list[i]` at its start and writes the list on
    /// its jump back, so the second pass reads `a` after the write.
    #[test]
    fn a_borrowed_value_whose_root_is_written_on_the_jump_back_of_a_loop_fails() {
        let f = func(
            &[0, 1, 2],
            I64,
            vec![VALUE, I64, Kind::Bool, VALUE, I64, VALUE],
            vec![
                block(
                    &[],
                    vec![inst(
                        Some(3),
                        Op::Borrow {
                            holder: Val(0),
                            part: Part::Element(Val(1)),
                        },
                    )],
                    jump(1, vec![]),
                ),
                block(
                    &[],
                    vec![inst(
                        Some(4),
                        Op::FieldNumber {
                            record: Val(3),
                            index: 0,
                        },
                    )],
                    branch(2, (2, vec![]), (3, vec![])),
                ),
                block(
                    &[],
                    vec![
                        inst(
                            Some(5),
                            Op::ListTakeAt {
                                list: Val(0),
                                index: Val(1),
                            },
                        ),
                        inst(None, Op::Drop { a: Val(5) }),
                    ],
                    jump(1, vec![]),
                ),
                block(
                    &[],
                    vec![inst(None, Op::Drop { a: Val(0) })],
                    End::Return(Val(4)),
                ),
            ],
        );
        fails(
            &f,
            "v3 is used after its root v0 is given up or written, at b1",
        );
        // Without the write the loop passes.
        let mut g = f.clone();
        g.blocks[2].insts.clear();
        g.kinds.pop();
        assert_eq!(verify(&g, false), Ok(()));
    }

    #[test]
    fn a_chain_of_borrowed_values_whose_first_holder_is_taken_fails() {
        let mut f = borrowing();
        // `a` is not read again, but `q`, read through it, is: the list is still its root.
        f.blocks[1].insts[0] = inst(
            Some(6),
            Op::FieldNumber {
                record: Val(4),
                index: 0,
            },
        );
        assert_eq!(verify(&f, false), Ok(()));
        f.blocks[3].insts.remove(1);
        let insts = vec![
            inst(
                Some(11),
                Op::MakeList {
                    items: vec![Val(0)],
                },
            ),
            inst(None, Op::Drop { a: Val(11) }),
        ];
        insert(&mut f, 0, 2, insts, &[VALUE]);
        fails(
            &f,
            "v4 is used after its root v0 is given up or written, at b0",
        );
    }

    #[test]
    fn a_borrowed_value_that_is_kept_or_passed_on_fails_and_one_that_is_copied_does_not() {
        // Stored in a list, which takes it.
        let mut f = borrowing();
        let insts = vec![
            inst(
                Some(11),
                Op::MakeList {
                    items: vec![Val(4)],
                },
            ),
            inst(None, Op::Drop { a: Val(11) }),
        ];
        insert(&mut f, 3, 0, insts.clone(), &[VALUE]);
        fails(
            &f,
            "borrowed value v4 is used by an instruction that may keep or change it",
        );
        // Copied: the copy has a reference of its own.
        let mut f = borrowing();
        let insts = vec![
            inst(Some(11), Op::Dup { a: Val(4) }),
            inst(None, Op::Drop { a: Val(11) }),
        ];
        insert(&mut f, 3, 0, insts, &[VALUE]);
        assert_eq!(verify(&f, false), Ok(()));
        // Given up.
        let mut f = borrowing();
        insert(&mut f, 3, 0, vec![inst(None, Op::Drop { a: Val(4) })], &[]);
        fails(
            &f,
            "borrowed value v4 is used by an instruction that may keep or change it",
        );
        // Returned.
        let f = func(
            &[0, 1],
            VALUE,
            vec![VALUE, I64, VALUE],
            vec![block(
                &[],
                vec![
                    inst(
                        Some(2),
                        Op::Borrow {
                            holder: Val(0),
                            part: Part::Payload(0),
                        },
                    ),
                    inst(None, Op::Drop { a: Val(0) }),
                ],
                End::Return(Val(2)),
            )],
        );
        fails(&f, "borrowed value v2 is passed on by the end of b0");
    }

    /// `f(&v0, v1) -> I64`: borrows `v0`, reads its field, passes the field and `v0` on
    /// borrowed, and takes `v1` and gives it up. `insts` come before the return.
    fn lending(insts: Vec<Inst>, end: End, kinds: Vec<Kind>) -> Func {
        let mut f = func(&[0, 1], I64, kinds, vec![block(&[], insts, end)]);
        f.borrows = crate::tir::Borrows::NONE.with(0);
        f
    }

    fn call(args: &[u32], borrows: &[usize]) -> Op {
        Op::Call {
            proved: false,
            func: 0,
            args: args.iter().map(|&a| Val(a)).collect(),
            borrows: (borrows.iter()).fold(crate::tir::Borrows::NONE, |b, &i| b.with(i)),
        }
    }

    /// Reads a field of the borrowed parameter `v0`, passes `v0` and the field on borrowed,
    /// and drops `v1`.
    fn lending_good() -> Func {
        lending(
            vec![
                inst(
                    Some(2),
                    Op::Borrow {
                        holder: Val(0),
                        part: Part::Field(0),
                    },
                ),
                inst(Some(3), call(&[0, 2], &[0, 1])),
                inst(None, Op::Drop { a: Val(1) }),
            ],
            End::Return(Val(3)),
            vec![VALUE, VALUE, VALUE, I64],
        )
    }

    #[test]
    fn a_function_that_only_reads_and_lends_its_borrowed_parameter_passes() {
        assert_eq!(verify(&lending_good(), false), Ok(()));
    }

    #[test]
    fn a_borrowed_parameter_that_is_returned_stored_passed_where_it_is_taken_or_dropped_fails() {
        let kinds = vec![VALUE, VALUE, VALUE];
        let given_up = |op: Op| {
            lending(
                vec![inst(Some(2), op), inst(None, Op::Drop { a: Val(1) })],
                End::Return(Val(2)),
                kinds.clone(),
            )
        };
        let mut returned = lending(
            vec![inst(None, Op::Drop { a: Val(1) })],
            End::Return(Val(0)),
            vec![VALUE, VALUE],
        );
        returned.ret = VALUE;
        fails(&returned, "borrowed value v0 is passed on by the end of b0");
        let mut stored = given_up(Op::MakeList {
            items: vec![Val(0)],
        });
        stored.ret = VALUE;
        fails(
            &stored,
            "v0 is used by an instruction that may keep or change it",
        );
        let mut passed = given_up(call(&[0], &[]));
        passed.ret = VALUE;
        fails(
            &passed,
            "v0 is used by an instruction that may keep or change it",
        );
        let dropped = lending(
            vec![
                inst(None, Op::Drop { a: Val(0) }),
                inst(None, Op::Drop { a: Val(1) }),
                inst(Some(2), Op::Const(Const::Int(1))),
            ],
            End::Return(Val(2)),
            vec![VALUE, VALUE, I64],
        );
        fails(
            &dropped,
            "v0 is used by an instruction that may keep or change it",
        );
        // A borrowed parameter that is not an owned value.
        let mut number = good();
        number.borrows = crate::tir::Borrows::NONE.with(0);
        fails(&number, "borrows parameter 0, which is not an owned value");
    }

    #[test]
    fn a_call_that_lends_a_value_and_takes_it_or_its_root_fails() {
        // `v1` passed borrowed and taken by the same call.
        let both = lending(
            vec![inst(Some(2), call(&[1, 1], &[0]))],
            End::Return(Val(2)),
            vec![VALUE, VALUE, I64],
        );
        fails(&both, "a call passes v1 borrowed and takes v1");
        // `v2`, borrowed from `v1`, passed borrowed by a call that takes `v1` at an
        // earlier position.
        let root = lending(
            vec![
                inst(
                    Some(2),
                    Op::Borrow {
                        holder: Val(1),
                        part: Part::Field(0),
                    },
                ),
                inst(Some(3), call(&[1, 2], &[1])),
            ],
            End::Return(Val(3)),
            vec![VALUE, VALUE, VALUE, I64],
        );
        fails(
            &root,
            "a call passes v2 borrowed and takes v1, which it is borrowed from",
        );
        // A call that passes a number borrowed.
        let mut number = lending_good();
        number.kinds[3] = I64;
        number.blocks[0].insts[1] = inst(Some(3), call(&[0, 3], &[1]));
        fails(
            &number,
            "a call passes borrowed an argument that is not an owned value",
        );
        // An owned argument given up before the call that lends it.
        let gone = lending(
            vec![
                inst(None, Op::Drop { a: Val(1) }),
                inst(Some(2), call(&[1], &[0])),
            ],
            End::Return(Val(2)),
            vec![VALUE, VALUE, I64],
        );
        fails(&gone, "v1 is used after it is given up");
    }
}

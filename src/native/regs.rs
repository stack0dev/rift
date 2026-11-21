//! Where each value of a function in the typed form lives in its machine code, and the
//! moves that pass several values at once, as a jump to a block with parameters does.
//!
//! Values get registers by one linear pass in block order. Each value's interval runs
//! from its first to its last position where it is defined, used, or live
//! (`tir::liveness`). A value whose interval holds a call gets a callee-saved register,
//! which the call keeps; any other value gets a caller-saved register. A value gets a
//! frame slot when no register of its sort is free. An owned value never gets a
//! register: it lives in a 16-byte slot of its own (`Loc::Owned`), and the code moves it
//! with loads and stores and calls into the runtime. A borrowed value (`Op::Borrow`, or a
//! parameter the function borrows) gets a 16-byte slot of another kind
//! (`Loc::Borrowed`), which a stop does not drop. When every use of a borrowed value
//! reads it through its payload word, or through its payload and tag words
//! (`borrowed_needs`), it also gets one or two general registers by the same rules as a
//! number (`Assignment::held`), and the code keeps it there: its slot is written only in
//! a debug build, for the checks, and by a slow path that passes the slot to the runtime.
//! When no register is free, it is read from its slot, as a number without a register
//! is.
//!
//! Two rules of plan 099 change this. In the pass, a number that a jump passes to a block
//! parameter takes the parameter's register when the parameter is dead from the number's
//! definition on (the comment in `assign`). After the pass, a constant used in a loop is
//! moved to a register that no value holds across the loop, when there is one, and is
//! built once before the loop (`keep_constants`).

use std::collections::HashMap;

use super::arm64::{Asm, D, SP, X};
use super::consts::Uses;
use crate::tir::{Const, Func, Kind, Liveness, Op, Val, liveness};

/// Where a value lives: a general register, a floating-point register, a frame slot,
/// counted in 8-byte words from `sp`, the owned slot of an owned value, counted in owned
/// slots, or the borrowed slot of a borrowed value, counted in borrowed slots
/// (`typed::Frame` gives the places of both).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Loc {
    X(u8),
    D(u8),
    Slot(u32),
    Owned(u32),
    Borrowed(u32),
}

/// Where the values of one function live.
#[derive(Clone, Debug, PartialEq)]
pub struct Assignment {
    /// By `Val`. `None` for a `Unit` value, which needs no place: it is always 0.
    pub locs: Vec<Option<Loc>>,
    /// The frame slots the function uses.
    pub slots: u32,
    /// The owned slots the function uses.
    pub owned: u32,
    /// The borrowed slots the function uses.
    pub borrowed: u32,
    /// The callee-saved registers the function uses, which its prologue saves, in
    /// pairs: an even number of each sort.
    pub saved_x: Vec<u8>,
    pub saved_d: Vec<u8>,
    /// By `Val`: the registers of a borrowed value the code keeps in registers. Its
    /// `Loc::Borrowed` slot stays in `locs`.
    pub held: Vec<Option<Held>>,
    /// By `Val`: whether the value is a constant kept in a register across a loop
    /// (`keep_constants`). The code does not write it where its `Op::Const` is.
    pub kept: Vec<bool>,
    /// The constants kept across loops: the block whose end builds each one, after the
    /// moves of its jump to the loop, and one of the values that are the constant. The
    /// others of the same loop share its register.
    pub builds: Vec<(u32, Val)>,
}

/// A loop of a function, for the constants kept in registers across it. A loop is found
/// from the block order alone: `header` is a block that a block at or after it jumps
/// to, and `last` is the last such block, so the loop's blocks are `header..=last`. It
/// counts only when one edge enters that range from outside, and that edge is the
/// unconditional jump that ends block `before` and goes to `header`: every path to a
/// block of the range then passes the end of `before`, where the constants are built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Loop {
    header: usize,
    last: usize,
    before: usize,
}

/// The loops of `func` (`Loop`), the widest first.
fn loops(func: &Func) -> Vec<Loop> {
    let n = func.blocks.len();
    let mut last: Vec<Option<usize>> = vec![None; n];
    for (s, b) in func.blocks.iter().enumerate() {
        for t in b.end.each_target() {
            let h = t.block.0 as usize;
            if h <= s {
                last[h] = Some(last[h].map_or(s, |l| l.max(s)));
            }
        }
    }
    let mut out = Vec::new();
    for (header, last) in last.into_iter().enumerate() {
        let Some(last) = last else { continue };
        let inside = |b: usize| (header..=last).contains(&b);
        let mut before = None;
        let mut single = true;
        for (s, b) in func.blocks.iter().enumerate() {
            if inside(s) {
                continue;
            }
            for t in b.end.each_target() {
                let to = t.block.0 as usize;
                if !inside(to) {
                    continue;
                }
                let jump = matches!(b.end, crate::tir::End::Jump(_));
                if to != header || before.is_some() || !jump {
                    single = false;
                }
                before = Some(s);
            }
        }
        if let (true, Some(before)) = (single, before) {
            out.push(Loop {
                header,
                last,
                before,
            });
        }
    }
    out.sort_by_key(|l| (std::cmp::Reverse(l.last - l.header), l.header));
    out
}

/// What `keep_constants` reads of the first pass of `assign`.
struct Scan<'a> {
    /// The first and last position of each value, by `Val`.
    lo: &'a [u32],
    hi: &'a [u32],
    /// The position of each block's start and end, by block.
    starts: &'a [u32],
    ends: &'a [u32],
    call_positions: &'a [u32],
}

/// Keeps constants in registers across loops (plan 099). A constant some use reads
/// from a register (`Uses::needed`), whose definition and uses are all in a loop, is
/// built once at the end of the loop's `before` block when a register of its sort holds
/// no value from there to the end of the loop's last block; else it stays as the first
/// pass left it, built where it is written. So no other value changes its place.
///
/// The register is safe by the rules of every value: a loop that holds a call takes a
/// callee-saved register, which the prologue saves, a callee keeps, and the epilogue
/// restores on a return and on a stop alike; a loop without a call takes a caller-saved
/// one, which nothing else writes (`calls`). Constants of the same bits in the same loop
/// share one register. The widest loop that has a free register is taken, and constants
/// in more loops are placed first.
#[allow(clippy::too_many_arguments)]
fn keep_constants(
    func: &Func,
    uses: &Uses,
    scan: &Scan,
    locs: &mut [Option<Loc>],
    held: &mut Vec<(Loc, u32, u32, usize)>,
    used_x: &mut Vec<u8>,
    used_d: &mut Vec<u8>,
) -> (Vec<bool>, Vec<(u32, Val)>) {
    let n = func.kinds.len();
    let mut kept = vec![false; n];
    let mut builds = Vec::new();
    let loops = loops(func);
    if loops.is_empty() {
        return (kept, builds);
    }
    // The constants: the value, whether it is an `F64`, and its bits.
    let mut constants: Vec<(usize, bool, u64, usize)> = Vec::new();
    for inst in func.blocks.iter().flat_map(|b| &b.insts) {
        let (Op::Const(c), Some(d)) = (&inst.op, inst.dst) else {
            continue;
        };
        let i = d.0 as usize;
        let (float, bits) = match *c {
            Const::Int(k) => (false, k as u64),
            Const::Bool(b) => (false, b as u64),
            Const::F64(f) => (true, f.to_bits()),
            Const::Unit => continue,
        };
        // Only a constant in a register: the first pass gave it one.
        if !uses.needed[i] || !matches!(locs[i], Some(Loc::X(_) | Loc::D(_))) {
            continue;
        }
        let depth = (loops.iter()).filter(|l| within(scan, l, i)).count();
        if depth > 0 {
            constants.push((i, float, bits, depth));
        }
    }
    constants.sort_by_key(|&(i, _, _, depth)| (std::cmp::Reverse(depth), i));
    // The constant that holds a register for a loop, by loop, sort, and bits.
    let mut groups: HashMap<(usize, bool, u64), usize> = HashMap::new();
    for (i, float, bits, _) in constants {
        for (li, l) in loops.iter().enumerate() {
            if !within(scan, l, i) {
                continue;
            }
            if let Some(&first) = groups.get(&(li, float, bits)) {
                held.retain(|h| h.3 != i);
                locs[i] = locs[first];
                kept[i] = true;
                break;
            }
            let (from, to) = (scan.ends[l.before], scan.ends[l.last]);
            let crossing = (scan.call_positions.iter()).any(|&c| from < c && c < to);
            let pool: &[u8] = match (float, crossing) {
                (false, false) => &CALLER_X,
                (false, true) => &CALLEE_X,
                (true, false) => &CALLER_D,
                (true, true) => &CALLEE_D,
            };
            let reg = |r: u8| if float { Loc::D(r) } else { Loc::X(r) };
            // A value read last by the jump of `before` is read before the constant is
            // built; any other value that lives in the range needs its register.
            let free = pool.iter().map(|&r| reg(r)).find(|&r| {
                !(held.iter()).any(|&(at, lo, hi, v)| at == r && v != i && hi > from && lo <= to)
            });
            let Some(r) = free else { continue };
            held.retain(|h| h.3 != i);
            held.push((r, from, to, i));
            match r {
                Loc::X(x) if CALLEE_X.contains(&x) && !used_x.contains(&x) => used_x.push(x),
                Loc::D(d) if CALLEE_D.contains(&d) && !used_d.contains(&d) => used_d.push(d),
                _ => {}
            }
            locs[i] = Some(r);
            kept[i] = true;
            groups.insert((li, float, bits), i);
            builds.push((l.before as u32, Val(i as u32)));
            break;
        }
    }
    (kept, builds)
}

/// Whether every position of value `i` is in loop `l`.
fn within(scan: &Scan, l: &Loop, i: usize) -> bool {
    scan.starts[l.header] <= scan.lo[i] && scan.hi[i] <= scan.ends[l.last]
}

/// The registers of a borrowed value kept in registers: its payload word, and its tag
/// word when a use reads it (`TagIs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held {
    pub payload: u8,
    pub tag: Option<u8>,
}

/// The caller-saved general registers that hold numbers and the words of borrowed
/// values. `x12` to `x15` are the scratch registers of `num.rs` and of the inline
/// instructions, `x16` and `x17` carry moves and calls, `x18` is never used, and `x19` to
/// `x22` hold the run's state.
const CALLER_X: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
/// The callee-saved general registers that hold values.
const CALLEE_X: [u8; 6] = [23, 24, 25, 26, 27, 28];
/// The caller-saved floating-point registers that hold values. `d0` to `d2` are the
/// scratch registers of `num.rs`.
const CALLER_D: [u8; 21] = [
    3, 4, 5, 6, 7, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31,
];
/// The callee-saved floating-point registers that hold values. The calling convention
/// keeps their low 64 bits, which is all a value uses.
const CALLEE_D: [u8; 8] = [8, 9, 10, 11, 12, 13, 14, 15];

/// Whether `op` calls another function, which may change every caller-saved register.
/// `Dup` and `Drop` call the runtime for a value that holds a pointer, `ListGet`,
/// `ListSet`, `ListPush`, `Index`, `ListTakeAt`, `ListPutAt`, and a `Borrow` of an element
/// for a list their inline code does not apply to, and `Field` and `Payload` for a map or
/// function value. A `Borrow` of a field or a case value is inline.
/// `TagIs`, a case with no values, `FieldNumber`, `PayloadNumber`, and `ListLen` are
/// inline; in a debug build `ListLen` calls a check, and the others call checks that
/// keep every register (`debug_check` in `typed.rs`). Every instruction on function
/// values and tasks, and the take and put instructions of `map_update`, call the
/// runtime, and `Spawn` calls the task's function.
fn calls(op: &Op) -> bool {
    if let Op::ListLen { .. } = op {
        return cfg!(debug_assertions);
    }
    if let Op::MakeVariant { values, .. } = op {
        return !values.is_empty();
    }
    matches!(
        op,
        Op::Call { .. }
            | Op::CallLambda { .. }
            | Op::CallBuiltin {
                builtin: crate::tir::Builtin::IntOfF64,
                ..
            }
            | Op::F64Arith {
                op: crate::compile::Arith::Rem,
                ..
            }
            | Op::CallExtern { .. }
            | Op::ConstValue(_)
            | Op::Dup { .. }
            | Op::Drop { .. }
            | Op::MakeList { .. }
            | Op::Index { .. }
            | Op::ListGet { .. }
            | Op::ListSet { .. }
            | Op::ListPush { .. }
            | Op::Concat { .. }
            | Op::CompareText { .. }
            | Op::CompareValue { .. }
            | Op::MakeRecord { .. }
            | Op::Field { .. }
            | Op::TakeField { .. }
            | Op::UpdateRecord { .. }
            | Op::Payload { .. }
            | Op::Borrow {
                part: crate::tir::Part::Element(_),
                ..
            }
            | Op::ErrMade { .. }
            | Op::ErrPassed { .. }
            | Op::FuncRef(_)
            | Op::MakeClosure { .. }
            | Op::CallValue { .. }
            | Op::ListTakeAt { .. }
            | Op::ListPutAt { .. }
            | Op::MapTakeAt { .. }
            | Op::MapPutAt { .. }
            | Op::Spawn { .. }
            | Op::Wait { .. }
            | Op::MakeChannel { .. }
            | Op::Channel { .. }
            | Op::Receive { .. }
            | Op::Select { .. }
    )
}

/// What the uses of a borrowed value read of it, from least to most.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Need {
    /// The payload word: the address of the list, the record, or the case that the uses
    /// read through.
    Payload,
    /// The payload word and the tag word.
    Tag,
    /// The 16-byte slot: a use passes the slot's address to a callee or to the runtime.
    Slot,
}

/// By `Val`, what the uses of each borrowed value read of it, and `None` for every other
/// value. `FieldNumber`, `PayloadNumber`, `ListLen`, `ListGet`, `Index`, and a `Borrow`
/// from it read its payload word; the slow paths of the list instructions, which pass the
/// list's slot to the runtime, write the slot first, with the tag word of a list. `TagIs`
/// reads the tag word too. Every other use (an argument of a call, `Field`, `Payload`,
/// `Concat`, and the comparisons) reads its slot.
pub fn borrowed_needs(func: &Func) -> Vec<Option<Need>> {
    let mut needs: Vec<Option<Need>> = vec![None; func.kinds.len()];
    let borrowed = func.borrowed();
    if borrowed.iter().next().is_none() {
        return needs;
    }
    for v in borrowed.iter() {
        needs[v.0 as usize] = Some(Need::Payload);
    }
    for inst in func.blocks.iter().flat_map(|b| &b.insts) {
        inst.op.each_operand(|v, _| {
            let Some(need) = &mut needs[v.0 as usize] else {
                return;
            };
            let here = match &inst.op {
                Op::FieldNumber { .. }
                | Op::PayloadNumber { .. }
                | Op::ListLen { .. }
                | Op::ListGet { .. }
                | Op::BytesGet { .. }
                | Op::Index { .. }
                | Op::Borrow { .. } => Need::Payload,
                Op::TagIs { .. } => Need::Tag,
                _ => Need::Slot,
            };
            *need = (*need).max(here);
        });
    }
    needs
}

/// Gives the values of `func` registers, and frame slots where none is free.
pub fn assign(func: &Func) -> Assignment {
    let n = func.kinds.len();
    let live = liveness(func);
    // The positions: each block's start, each instruction, and each block's end, in
    // block order. A value's interval covers every position where it is defined, used,
    // or live.
    let mut lo = vec![u32::MAX; n];
    let mut hi = vec![0u32; n];
    let mut touch = |v: crate::tir::Val, p: u32| {
        let i = v.0 as usize;
        lo[i] = lo[i].min(p);
        hi[i] = hi[i].max(p);
    };
    let mut call_positions = Vec::new();
    // Which values an instruction defines, rather than a parameter.
    let mut by_inst = vec![false; n];
    // Where an instruction defines each value: the block and the instruction's index.
    let mut defined_at = vec![(0usize, 0usize); n];
    let mut p = 0u32;
    for &v in &func.params {
        touch(v, 0);
    }
    let mut starts = Vec::with_capacity(func.blocks.len());
    let mut ends = Vec::with_capacity(func.blocks.len());
    for (bi, b) in func.blocks.iter().enumerate() {
        starts.push(p);
        for v in live.live_in[bi].iter() {
            touch(v, p);
        }
        for &v in &b.params {
            touch(v, p);
        }
        for (k, inst) in b.insts.iter().enumerate() {
            p += 1;
            inst.op.each_operand(|v, _| touch(v, p));
            if let Some(d) = inst.dst {
                touch(d, p);
                by_inst[d.0 as usize] = true;
                defined_at[d.0 as usize] = (bi, k);
            }
            if calls(&inst.op) {
                call_positions.push(p);
            }
        }
        p += 1;
        ends.push(p);
        b.end.each_operand(|v, _| touch(v, p));
        for v in live.live_out[bi].iter() {
            touch(v, p);
        }
        p += 1;
    }
    // A call at `c` changes the caller-saved registers of a value live before and
    // after it. A value defined by the call, or last used by it, is not.
    let crosses = |i: usize| {
        let after = call_positions.partition_point(|&c| c <= lo[i]);
        call_positions.get(after).is_some_and(|&c| c < hi[i])
    };
    let mut locs: Vec<Option<Loc>> = vec![None; n];
    let (mut owned, mut borrowed) = (0, 0);
    let needs = borrowed_needs(func);
    for (i, &k) in func.kinds.iter().enumerate() {
        if k == Kind::Value && needs[i].is_some() {
            locs[i] = Some(Loc::Borrowed(borrowed));
            borrowed += 1;
        } else if k == Kind::Value {
            locs[i] = Some(Loc::Owned(owned));
            owned += 1;
        }
    }
    // The registers a value takes: one for a number, `Bool`, or `F64`, and one or two for
    // a borrowed value that its uses read through its words.
    let words = |i: usize| match (func.kinds[i], needs[i]) {
        (Kind::Unit, _) | (Kind::Value, None | Some(Need::Slot)) => 0,
        (Kind::Value, Some(Need::Tag)) => 2,
        _ => 1,
    };
    let mut order: Vec<usize> = (0..n)
        .filter(|&i| words(i) > 0 && lo[i] != u32::MAX)
        .collect();
    order.sort_by_key(|&i| (lo[i], i));
    let mut slots = 0;
    let mut held: Vec<Option<Held>> = vec![None; n];
    // The registers held, each with the value whose interval holds it.
    let mut active: Vec<(usize, Loc)> = Vec::new();
    // Every register given, with the interval and the value it is given for.
    let mut given: Vec<(Loc, u32, u32, usize)> = Vec::new();
    let mut used_x = Vec::new();
    let mut used_d = Vec::new();
    let passed_to = passed_to(func, &live, &by_inst);
    for i in order {
        // An instruction reads its operands before it writes its result, so a value
        // whose interval ends at the instruction that defines this one gives up its
        // register. Parameters are written together by the moves of a jump or of the
        // entry, so a parameter that is never read keeps its register from the others.
        active.retain(|&(a, _)| hi[a] > lo[i] || (hi[a] == lo[i] && !by_inst[i]));
        // Fewer moves at a jump back (plan 099): a number that a jump passes to block
        // parameter `q`, which already has register `r`, takes `r` too when `q` is dead
        // from the number's definition on, the number is not live into the block of `q`
        // (`passed_to` leaves such a number out), and no other value holds `r`. `q` has
        // one definition, the moves of the jumps to its block, so it can be read again
        // only after a jump to that block, and the number is dead there: `q` is dead
        // wherever the number lives, and the move that passes the number to `q` moves
        // nothing. A number that is live into the block of `q`, because it is defined
        // in a block that comes later in the order and read in that block or after it,
        // would be written over by a jump there that passes another value. The interval of `q` still covers the
        // number's, since intervals have no holes, which is why the first free
        // register of the pool below is never `r`. `r` must be callee-saved when the
        // number lives across a call.
        if passed_to[i] != NOT_PASSED
            && let q = passed_to[i] as usize
            && let Some(r @ (Loc::X(_) | Loc::D(_))) = locs[q]
        {
            let callee_saved = match r {
                Loc::X(x) => CALLEE_X.contains(&x),
                Loc::D(d) => CALLEE_D.contains(&d),
                _ => false,
            };
            let others = active.iter().any(|&(a, at)| at == r && a != q);
            let dead = || dead_after(func, &live, Val(q as u32), defined_at[i]);
            if (callee_saved || !crosses(i)) && !others && dead() {
                locs[i] = Some(r);
                active.push((i, r));
                given.push((r, lo[i], hi[i], i));
                continue;
            }
        }
        let float = func.kinds[i] == Kind::F64;
        let pool: &[u8] = match (float, crosses(i)) {
            (false, false) => &CALLER_X,
            (false, true) => &CALLEE_X,
            (true, false) => &CALLER_D,
            (true, true) => &CALLEE_D,
        };
        let reg = |r: u8| if float { Loc::D(r) } else { Loc::X(r) };
        // The first free registers of the pool, as many as the value takes.
        let (mut free, mut found, want) = ([Loc::X(0); 2], 0, words(i));
        for l in pool.iter().map(|&r| reg(r)) {
            if found == want {
                break;
            }
            if !active.iter().any(|&(_, t)| t == l) {
                free[found] = l;
                found += 1;
            }
        }
        let free = &free[..found];
        if found < want {
            // A borrowed value without registers is read from its own slot.
            if func.kinds[i] != Kind::Value {
                locs[i] = Some(Loc::Slot(slots));
                slots += 1;
            }
            continue;
        }
        for &l in free {
            match l {
                Loc::X(r) if CALLEE_X.contains(&r) && !used_x.contains(&r) => used_x.push(r),
                Loc::D(r) if CALLEE_D.contains(&r) && !used_d.contains(&r) => used_d.push(r),
                _ => {}
            }
            active.push((i, l));
            given.push((l, lo[i], hi[i], i));
        }
        let x = |l: Loc| match l {
            Loc::X(r) => r,
            other => unreachable!("a borrowed value's word in {other:?}"),
        };
        if func.kinds[i] == Kind::Value {
            held[i] = Some(Held {
                payload: x(free[0]),
                tag: free.get(1).map(|&l| x(l)),
            });
        } else {
            locs[i] = Some(free[0]);
        }
    }
    let scan = Scan {
        lo: &lo,
        hi: &hi,
        starts: &starts,
        ends: &ends,
        call_positions: &call_positions,
    };
    let uses = Uses::of(func);
    let (kept, builds) = keep_constants(
        func,
        &uses,
        &scan,
        &mut locs,
        &mut given,
        &mut used_x,
        &mut used_d,
    );
    Assignment {
        kept,
        builds,
        locs,
        slots,
        owned,
        borrowed,
        saved_x: in_pairs(used_x, &CALLEE_X),
        saved_d: in_pairs(used_d, &CALLEE_D),
        held,
    }
}

/// In `passed_to`: the value is passed to no block parameter.
const NOT_PASSED: u32 = u32::MAX;

/// By `Val`: the block parameter that a jump passes the value to, the first such, for a
/// number that an instruction defines (`by_inst`), a parameter of its kind, and a block
/// the number is not live into; else `NOT_PASSED`. The value takes the parameter's
/// register when it can (`assign`).
#[inline(never)]
fn passed_to(func: &Func, live: &Liveness, by_inst: &[bool]) -> Vec<u32> {
    let mut out = vec![NOT_PASSED; func.kinds.len()];
    for b in &func.blocks {
        for t in b.end.each_target() {
            let params = &func.blocks[t.block.0 as usize].params;
            let live_in = &live.live_in[t.block.0 as usize];
            for (a, q) in t.args.iter().zip(params) {
                let i = a.0 as usize;
                if live_in.contains(*a) {
                    continue;
                }
                let number = !matches!(func.kinds[i], Kind::Value | Kind::Unit);
                if by_inst[i] && number && func.kind(*a) == func.kind(*q) && out[i] == NOT_PASSED {
                    out[i] = q.0;
                }
            }
        }
    }
    out
}

/// Whether value `q` is read on no path from just after instruction `k` of block `bi`:
/// by no later instruction of the block, not by its end, and not after it.
#[inline(never)]
fn dead_after(func: &Func, live: &Liveness, q: Val, (bi, k): (usize, usize)) -> bool {
    let b = &func.blocks[bi];
    let mut read = live.live_out[bi].contains(q);
    b.end.each_operand(|v, _| read |= v == q);
    for inst in &b.insts[k + 1..] {
        inst.op.each_operand(|v, _| read |= v == q);
    }
    !read
}

/// `used`, sorted, with one more register of `pool` when the count is odd, so the
/// prologue saves them in pairs.
fn in_pairs(mut used: Vec<u8>, pool: &[u8]) -> Vec<u8> {
    used.sort_unstable();
    if used.len() % 2 == 1 {
        let extra = pool
            .iter()
            .find(|r| !used.contains(r))
            .expect("the pool has an even number of registers");
        used.push(*extra);
        used.sort_unstable();
    }
    used
}

/// Holds a value while a cycle of moves is broken.
pub const CYCLE: X = X(17);
/// Carries a word from one slot to another.
pub const CARRY: X = X(16);

/// Orders moves that happen at once, each `(from, to)` with a different `to`, so that
/// every move reads its source before another move writes it. A cycle, such as two
/// values that trade places, goes through `CYCLE`.
pub fn order(moves: &[(Loc, Loc)]) -> Vec<(Loc, Loc)> {
    order_through(moves, Loc::X(CYCLE.0))
}

/// `order`, with `copy` as the place that holds a value while a cycle is broken. The
/// order also suits moves that take their value: a place is written only after every
/// move that reads it, so it is empty by then when each place holds one value.
pub fn order_through<P: Copy + Eq + std::fmt::Debug>(moves: &[(P, P)], copy: P) -> Vec<(P, P)> {
    let mut pending: Vec<(P, P)> = moves.iter().copied().filter(|(f, t)| f != t).collect();
    debug_assert!(
        pending
            .iter()
            .enumerate()
            .all(|(i, m)| pending[i + 1..].iter().all(|n| n.1 != m.1)),
        "two moves write the same place: {moves:?}"
    );
    let mut out = Vec::with_capacity(pending.len() + 1);
    while !pending.is_empty() {
        let free = pending
            .iter()
            .position(|m| !pending.iter().any(|n| n.0 == m.1));
        match free {
            Some(i) => out.push(pending.remove(i)),
            None => {
                // Every place still to be written is still to be read: the moves form
                // cycles. Save one such place, and read it from the copy instead.
                let saved = pending[0].1;
                out.push((saved, copy));
                for m in &mut pending {
                    if m.0 == saved {
                        m.0 = copy;
                    }
                }
            }
        }
    }
    out
}

/// Emits one move of a 64-bit word.
pub fn emit(a: &mut Asm, from: Loc, to: Loc) {
    match (from, to) {
        (Loc::X(f), Loc::X(t)) => a.mov(X(t), X(f)),
        (Loc::D(f), Loc::D(t)) => a.fmov(D(t), D(f)),
        (Loc::X(f), Loc::D(t)) => a.fmov_from_x(D(t), X(f)),
        (Loc::D(f), Loc::X(t)) => a.fmov_to_x(X(t), D(f)),
        (Loc::Slot(s), Loc::X(t)) => a.ldr_x(X(t), SP, s),
        (Loc::Slot(s), Loc::D(t)) => a.ldr_d(D(t), SP, s),
        (Loc::X(f), Loc::Slot(s)) => a.str_x(X(f), SP, s),
        (Loc::D(f), Loc::Slot(s)) => a.str_d(D(f), SP, s),
        (Loc::Slot(f), Loc::Slot(t)) => {
            a.ldr_x(CARRY, SP, f);
            a.str_x(CARRY, SP, t);
        }
        (Loc::Owned(_) | Loc::Borrowed(_), _) | (_, Loc::Owned(_) | Loc::Borrowed(_)) => {
            unreachable!("an owned value moves between owned slots, not as a word")
        }
    }
}

/// Emits moves that happen at once.
pub fn emit_all(a: &mut Asm, moves: &[(Loc, Loc)]) {
    for (from, to) in order(moves) {
        emit(a, from, to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Runs `moves` one after another on places that start with their own names, and
    /// returns what each place holds after.
    fn simulate(moves: &[(Loc, Loc)], places: &[Loc]) -> HashMap<Loc, Loc> {
        let mut held: HashMap<Loc, Loc> = places.iter().map(|&p| (p, p)).collect();
        held.insert(Loc::X(CYCLE.0), Loc::X(CYCLE.0));
        for &(from, to) in moves {
            let v = held[&from];
            held.insert(to, v);
        }
        held
    }

    /// Checks that `order` gives every destination its source's first value.
    fn check(places: &[Loc], sources: &[usize]) {
        let moves: Vec<(Loc, Loc)> = sources
            .iter()
            .enumerate()
            .map(|(to, &from)| (places[from], places[to]))
            .collect();
        let ordered = order(&moves);
        let held = simulate(&ordered, places);
        for (to, &from) in sources.iter().enumerate() {
            assert_eq!(held[&places[to]], places[from], "{moves:?} as {ordered:?}");
        }
        // A cycle costs one move more than its length; a move to itself costs nothing.
        let real = moves.iter().filter(|(f, t)| f != t).count();
        assert!(ordered.len() <= real + real / 2, "{moves:?} as {ordered:?}");
    }

    #[test]
    fn every_arrangement_of_three_registers_moves_right() {
        let places = [Loc::X(0), Loc::X(1), Loc::X(2)];
        // Each of the three places takes its value from any of the three, so this
        // covers the swaps, the rotations, and the copies of one value to several.
        for a in 0..3 {
            for b in 0..3 {
                for c in 0..3 {
                    check(&places, &[a, b, c]);
                }
            }
        }
    }

    #[test]
    fn every_arrangement_of_registers_and_slots_moves_right() {
        let places = [Loc::D(3), Loc::Slot(0), Loc::Slot(5), Loc::D(9)];
        for code in 0..4u32.pow(4) {
            let sources: Vec<usize> = (0..4).map(|i| (code / 4u32.pow(i) % 4) as usize).collect();
            check(&places, &sources);
        }
    }

    /// Runs `moves` on places that each hold one owned value, as the code does: a move
    /// takes the value and leaves its source empty. Checks that no move reads an empty
    /// place or writes a full one, and returns what each place holds after.
    fn simulate_taking(moves: &[(u32, u32)], places: u32, copy: u32) -> Vec<Option<u32>> {
        let mut held: Vec<Option<u32>> = (0..places).map(Some).collect();
        held.push(None);
        assert_eq!(copy, places);
        for &(from, to) in moves {
            let v = held[from as usize].take();
            assert!(v.is_some(), "{from} is read after it is taken in {moves:?}");
            assert!(
                held[to as usize].is_none(),
                "{to} is full when written in {moves:?}"
            );
            held[to as usize] = v;
        }
        held
    }

    #[test]
    fn every_arrangement_of_four_owned_slots_moves_and_takes_right() {
        // Each arrangement is a permutation: an owned value goes to one place only.
        let mut perms = vec![vec![]];
        for n in 0..4u32 {
            perms = perms
                .into_iter()
                .flat_map(|p: Vec<u32>| {
                    (0..=n).map(move |i| {
                        let mut q = p.clone();
                        q.insert(i as usize, n);
                        q
                    })
                })
                .collect();
        }
        assert_eq!(perms.len(), 24);
        for sources in perms {
            let moves: Vec<(u32, u32)> = sources
                .iter()
                .enumerate()
                .map(|(to, &from)| (from, to as u32))
                .collect();
            let ordered = order_through(&moves, 4);
            let held = simulate_taking(&ordered, 4, 4);
            for (to, &from) in sources.iter().enumerate() {
                assert_eq!(held[to], Some(from), "{moves:?} as {ordered:?}");
            }
            assert_eq!(held[4], None, "the copy is empty after {ordered:?}");
        }
    }

    #[test]
    fn two_cycles_each_go_through_the_cycle_register() {
        let places = [Loc::X(0), Loc::X(1), Loc::X(2), Loc::X(3)];
        check(&places, &[1, 0, 3, 2]);
        let moves = [
            (Loc::X(1), Loc::X(0)),
            (Loc::X(0), Loc::X(1)),
            (Loc::X(3), Loc::X(2)),
            (Loc::X(2), Loc::X(3)),
        ];
        let ordered = order(&moves);
        assert_eq!(ordered.len(), 6, "{ordered:?}");
    }
}

#[cfg(test)]
mod assign_tests {
    use super::*;
    use crate::store::Workspace;

    fn assigned(src: &str, name: &str) -> (Assignment, Vec<Kind>) {
        let text = format!("module t\n\n{src}");
        let (ws, _) = Workspace::build(vec![("t.rift".into(), text)], 1);
        let id = ws.lookup("t", name).unwrap();
        let f = ws.typed(id).unwrap();
        (assign(f), f.kinds.clone())
    }

    const FIB: &str = "function fib(n: I64) -> I64 {
  if n < 2 {
    return n
  }
  return fib(n - 1) + fib(n - 2)
}
";

    #[test]
    fn fib_keeps_n_and_the_first_result_in_callee_saved_registers() {
        // v0 is `n` and v5 the result of `fib(n - 1)`; see
        // `the_printed_form_of_fib_stays_the_same`.
        let (a, _) = assigned(FIB, "fib");
        assert_eq!(a.locs[0], Some(Loc::X(23)));
        assert_eq!(a.locs[5], Some(Loc::X(24)));
        assert_eq!(a.saved_x, [23, 24]);
        assert!(a.saved_d.is_empty());
        assert_eq!(a.slots, 0);
        for (i, l) in a.locs.iter().enumerate() {
            if i != 0 && i != 5 {
                assert!(
                    matches!(l, Some(Loc::X(r)) if CALLER_X.contains(r)),
                    "v{i}: {l:?}"
                );
            }
        }
    }

    #[test]
    fn values_beyond_the_registers_of_their_sort_get_slots() {
        // Forty integers and forty floats live across a call.
        let mut body = String::new();
        let mut sum = Vec::new();
        for i in 0..40 {
            body.push_str(&format!(
                "  const i{i} = a + {i}\n  const f{i} = x * {i}.5\n"
            ));
            sum.push(format!("f64_of_int(i{i}) + f{i}"));
        }
        let src = format!(
            "function id(a: I64) -> I64 {{\n  return a\n}}\n\n\
             function spill(a: I64, x: F64) -> F64 {{\n{body}  const c = id(a)\n  return f64_of_int(c) + {}\n}}\n",
            sum.join(" + ")
        );
        let (a, kinds) = assigned(&src, "spill");
        let held = |pool: &[u8], float: bool| {
            a.locs
                .iter()
                .flatten()
                .filter(|l| match l {
                    Loc::X(r) => !float && pool.contains(r),
                    Loc::D(r) => float && pool.contains(r),
                    Loc::Slot(_) | Loc::Owned(_) | Loc::Borrowed(_) => false,
                })
                .count()
        };
        assert_eq!(held(&CALLEE_X, false), 6);
        assert_eq!(held(&CALLEE_D, true), 8);
        assert!(a.slots >= 80 - 14, "{}", a.slots);
        assert_eq!(a.saved_x, CALLEE_X);
        assert_eq!(a.saved_d, CALLEE_D);
        // Each register holds values of one sort.
        for (i, l) in a.locs.iter().enumerate() {
            match (kinds[i], l) {
                (Kind::F64, Some(Loc::X(_))) | (Kind::Int(_), Some(Loc::D(_))) => {
                    panic!("v{i} is {:?} in {l:?}", kinds[i])
                }
                _ => {}
            }
        }
    }

    #[test]
    fn parameters_that_are_never_read_keep_registers_of_their_own() {
        let src = "module t

function f(n: I64, unused: I64, m: I64) -> I64 {
  var a = 0
  var b = 1
  var i = 0
  while i < n {
    a = i
    b = b + m
    i = i + 1
  }
  return b
}
";
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
        let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
        let a = assign(f);
        let distinct = |vals: &[crate::tir::Val]| {
            let locs: Vec<_> = vals.iter().filter_map(|v| a.locs[v.0 as usize]).collect();
            locs.iter()
                .enumerate()
                .all(|(i, l)| !locs[i + 1..].contains(l))
        };
        assert!(distinct(&f.params), "{:?}", a.locs);
        for b in &f.blocks {
            assert!(distinct(&b.params), "{:?}", a.locs);
        }
    }

    #[test]
    fn a_borrowed_parameter_read_by_its_tag_and_parts_keeps_both_words_in_registers() {
        // `trees.check(v0: &Value)` tests v0's case and borrows its two values, v4 and v5,
        // which it passes to calls: v0 is kept in two caller-saved registers, since its
        // last use comes before the first call, and v4 and v5 keep their slots.
        let src = std::fs::read_to_string(format!(
            "{}/bench/lang/rift/trees.rift",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let (ws, _) = Workspace::build(vec![("trees.rift".into(), src)], 1);
        let f = ws.typed(ws.lookup("trees", "check").unwrap()).unwrap();
        let a = assign(f);
        let needs = borrowed_needs(f);
        assert_eq!(needs[0], Some(Need::Tag));
        assert_eq!((needs[4], needs[5]), (Some(Need::Slot), Some(Need::Slot)));
        let h = a.held[0].expect("v0 is kept in registers");
        let tag = h.tag.expect("its tag word too");
        assert!(
            CALLER_X.contains(&h.payload) && CALLER_X.contains(&tag),
            "{h:?}"
        );
        assert_eq!((a.held[4], a.held[5]), (None, None));
        assert!(matches!(a.locs[4], Some(Loc::Borrowed(_))));
    }

    #[test]
    fn borrowed_values_beyond_the_registers_are_read_from_their_slots() {
        // Twenty borrowed records live at once, across the borrows that come after them,
        // which count as calls: six get callee-saved registers, and the others none.
        let mut body = String::new();
        let mut sum = Vec::new();
        for i in 0..20 {
            body.push_str(&format!("  const a{i} = ps[{i}]\n"));
            sum.push(format!("a{i}.n"));
        }
        let sum = sum.join(" + ");
        let src = format!(
            "type P = record {{\n  n: I64\n}}\n\n\
             function wide(ps: List<P>) -> I64 {{\n{body}  return {sum} + {sum}\n}}\n"
        );
        let text = format!("module t\n\n{src}");
        let (ws, _) = Workspace::build(vec![("t.rift".into(), text)], 1);
        let f = ws.typed(ws.lookup("t", "wide").unwrap()).unwrap();
        let a = assign(f);
        let borrowed: Vec<usize> = (0..f.kinds.len())
            .filter(|&i| borrowed_needs(f)[i] == Some(Need::Payload))
            .filter(|&i| !f.params.contains(&crate::tir::Val(i as u32)))
            .collect();
        assert_eq!(borrowed.len(), 20);
        let held: Vec<Held> = borrowed.iter().filter_map(|&i| a.held[i]).collect();
        assert!(held.len() >= 6 && held.len() < 20, "{held:?}");
        // Each register holds one value at a time.
        let mut words: Vec<u8> = held.iter().map(|h| h.payload).collect();
        words.sort_unstable();
        words.dedup();
        assert_eq!(words.len(), held.len(), "{held:?}");
        for &i in &borrowed {
            assert!(matches!(a.locs[i], Some(Loc::Borrowed(_))));
        }
    }
}

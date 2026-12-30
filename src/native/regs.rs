//! Where each value of a function in the typed form lives in its machine code, and the
//! moves that pass several values at once, as a jump to a block with parameters does.
//!
//! Values get registers by one linear pass in block order. Each value's interval runs
//! from its first to its last position where it is defined, used, or live
//! (`tir::liveness`). A value whose interval holds a call gets a callee-saved register,
//! which the call keeps; any other value gets a caller-saved register, or a
//! callee-saved one when every caller-saved one is taken (`pools`). When no register is
//! free, the value that is read and written least, counted with the loops around each
//! read and write (`weights`), gives up its register and gets a frame slot, whether that
//! is the new value or one that holds a register. An owned value never gets a
//! register: it lives in a 16-byte slot of its own (`Loc::Owned`), and the code moves it
//! with loads and stores and calls into the runtime. A borrowed value (`Op::Borrow`, or a
//! parameter the function borrows) gets a 16-byte slot of another kind
//! (`Loc::Borrowed`), which a stop does not drop. When every use of a borrowed value
//! reads it through its payload word, or reads that and its case tag
//! (`borrowed_needs`), it also gets one or two general registers by the same rules as a
//! number (`Assignment::held`), and the code keeps it there: its slot is written only in
//! a debug build, for the checks, and by a slow path that passes the slot to the runtime.
//! When no register is free, it is read from its slot, as a number without a register
//! is. A borrowed value that is only passed to calls, which take the address of its 16
//! bytes, and does not live across one, keeps that address in one register instead
//! (`Need::Place`, `Assignment::placed`): the address inside the record, the case, or the
//! list that holds the value, or the one the function got it at. Nothing is copied to its
//! slot then.
//!
//! Two rules of plan 099 change this. In the pass, a number that a jump passes to a block
//! parameter takes the parameter's register when the parameter is dead from the number's
//! definition on (the comment in `assign`). After the pass, a constant used in a loop is
//! moved to a register that no value holds across the loop, when there is one, and is
//! built once before the loop (`keep_constants`).
//!
//! Owned values share slots in groups (plan 101, `owned_slots`): an owned value that a
//! jump passes to a block parameter is in the parameter's group, and the result of an
//! instruction that changes an operand in place (`in_place`) is in that operand's group,
//! each only while no two values of the group are live at one position, written by one
//! jump, or operand and result of one instruction. A group has one slot, so a list that
//! `list_set` changes in a loop stays in one slot for the whole loop and the code moves
//! nothing.
//!
//! A loop keeps the address of the elements and the length of a list in registers
//! (plan 103, `keep_lists`), by the rule of the constants, for each list that
//! `facts::Wish` names.
//!
//! The runtime call of an instruction whose inline code nearly always applies, such as
//! the read of a number in a list, keeps every register (`keeps_registers`), so the
//! instruction is no call here, and a function that reads and writes lists and records
//! in place keeps its values in caller-saved registers.

use std::collections::HashMap;

use super::args;
use super::arm64::{Asm, D, SP, X};
use super::consts::Uses;
use super::facts::{self, Facts, Known, Wish};
use crate::compile::Rel;
use crate::tir::{Block, Const, End, Func, Kind, Liveness, Op, Part, Target, Val, liveness};
use crate::value::Value;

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
    /// The frame slots the function uses: first those for the arguments its calls pass in
    /// memory (`args::most_words_passed`), then those of its values.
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
    /// By `Val`: the register that holds the address of a borrowed value that is only
    /// passed to calls (`Need::Place`). By the borrow rule of `tir` its holder is neither
    /// given up nor written while the value is used, so its 16 bytes stay at the address.
    pub placed: Vec<Option<u8>>,
    /// By `Val`: the length and the word of a short constant that the code writes nowhere
    /// (`Need::Immediate`, `short_text`).
    pub short: Vec<Option<(u32, u64)>>,
    /// By `Val`: whether the value is a constant kept in a register across a loop
    /// (`keep_constants`). The code does not write it where its `Op::Const` is.
    pub kept: Vec<bool>,
    /// The constants kept across loops: the block whose end builds each one, after the
    /// moves of its jump to the loop, and one of the values that are the constant. The
    /// others of the same loop share its register.
    pub builds: Vec<(u32, Val)>,
    /// What machine code knows about the lists in the owned slots and about the borrowed
    /// lists (`facts.rs`).
    pub facts: Facts,
    /// The lists kept in registers across loops (`keep_lists`).
    pub lists: Vec<KeptList>,
}

/// A list that a loop keeps in registers (plan 103, `keep_lists`): the list in the owned
/// slot `slot`, or the borrowed one with that number (`facts::lent_slot`), in the blocks
/// after `header` up to `last`. `base` holds the address of its first element and `len`
/// its length. The code loads them on the way into the loop, after the test at its top,
/// and again after each runtime call that can have written the slot
/// (`typed::FnGen::reloads`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeptList {
    pub header: usize,
    pub last: usize,
    pub slot: u32,
    pub base: Option<u8>,
    pub len: Option<u8>,
}

impl KeptList {
    /// Whether the registers hold the list in block `b`: a block of the loop after
    /// its header, whose instructions at the top run before the registers are loaded.
    pub fn holds(&self, b: usize) -> bool {
        self.header < b && b <= self.last
    }
}

/// Keeps lists in registers across loops (plan 103): for each wish of `wishes`
/// (`facts::Wish`), the widest loop first, a register for the address of the elements
/// and one for the length, each when a register holds no value from the end of the
/// block before the loop to the end of the loop's last block, by the rule of
/// `keep_constants`: callee-saved when the loop holds a call, else of either sort. A
/// loop inside one that already keeps the same word of the same list takes none: the
/// outer loop's register holds it there too. No other value changes its place.
fn keep_lists(
    wishes: &[Wish],
    scan: &Scan,
    held: &mut Vec<(Loc, u32, u32, usize)>,
    used_x: &mut Vec<u8>,
) -> Vec<KeptList> {
    let mut out: Vec<KeptList> = Vec::new();
    for w in wishes {
        let l = w.at;
        let around = |k: &&KeptList| k.slot == w.slot && k.header <= l.header && l.last <= k.last;
        let base = w.base && !out.iter().filter(around).any(|k| k.base.is_some());
        let len = w.len && !out.iter().filter(around).any(|k| k.len.is_some());
        let (from, to) = (scan.ends[l.before], scan.ends[l.last]);
        let crossing = (scan.call_positions.iter()).any(|&c| from < c && c < to);
        let mut take = |wanted: bool| -> Option<u8> {
            if !wanted {
                return None;
            }
            let busy = Busy::of(held, from, to, None);
            let r = pools(false, crossing).find(|&r| !busy.holds(r))?;
            held.push((r, from, to, usize::MAX));
            note_used(r, used_x, &mut Vec::new());
            match r {
                Loc::X(x) => Some(x),
                other => unreachable!("a word of a list in {other:?}"),
            }
        };
        let (base, len) = (take(base), take(len));
        if base.is_some() || len.is_some() {
            out.push(KeptList {
                header: l.header,
                last: l.last,
                slot: w.slot,
                base,
                len,
            });
        }
    }
    out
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

/// The most instructions of a block that a jump back to it writes again
/// (`tested_again`): a loop's condition, such as a length and a comparison.
pub const TESTED_AGAIN: usize = 8;

/// Whether the jump that ends block `bi` and goes back to block `to` is written as the
/// instructions and the branch of `to` again (plan 099, `typed::FnGen::end`): `to` is at
/// or before `bi`, ends in a branch, and has at most `TESTED_AGAIN` instructions.
pub fn tested_again(func: &Func, bi: usize, to: usize) -> bool {
    let header = &func.blocks[to];
    to <= bi && matches!(header.end, End::Branch { .. }) && header.insts.len() <= TESTED_AGAIN
}

/// A loop whose code has one place between the test at its top and its body, which only
/// the first pass goes through (plan 103): the blocks `header..=last`, with `body` the
/// block after `header`.
///
/// It is a `Loop` whose `header` ends in a branch, one side of which goes to `body` and
/// passes nothing; no other jump goes to `body`; and every jump back to `header` is an
/// unconditional jump that the code writes as the header's test again (`tested_again`),
/// with a conditional branch to `body`. So the code of `header` at the top runs once,
/// when the loop is entered from `before`, and what the code generator writes after its
/// branch and before `body` runs once for each time the loop is entered with a first
/// pass, and never for a later pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entered {
    pub header: usize,
    pub last: usize,
    pub body: usize,
    /// The block whose end enters the loop.
    pub before: usize,
}

impl Entered {
    /// Whether block `b` is one of the loop's.
    pub fn holds(&self, b: usize) -> bool {
        (self.header..=self.last).contains(&b)
    }
}

/// The loops of `func` that are `Entered`, the widest first.
pub fn entered(func: &Func) -> Vec<Entered> {
    let block = |t: &Target| t.block.0 as usize;
    loops(func)
        .into_iter()
        .filter_map(|l| {
            let (header, body) = (l.header, l.header + 1);
            let End::Branch { then, els, .. } = &func.blocks[header].end else {
                return None;
            };
            if body > l.last || !tested_again(func, l.last, header) {
                return None;
            }
            let to_body = |t: &Target| block(t) == body;
            if to_body(then) == to_body(els) || !func.blocks[body].params.is_empty() {
                return None;
            }
            for (s, b) in func.blocks.iter().enumerate() {
                for t in b.end.each_target() {
                    let back = block(t) == header && s != l.before;
                    if back && !matches!(b.end, End::Jump(_)) || to_body(t) && s != header {
                        return None;
                    }
                }
            }
            Some(Entered {
                header,
                last: l.last,
                body,
                before: l.before,
            })
        })
        .collect()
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
/// one, which nothing else writes (`calls`), or a callee-saved one when it finds none.
/// Constants of the same bits in the same loop share one register. The widest loop that
/// has a free register is taken, and constants in more loops are placed first.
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
            // A value read last by the jump of `before` is read before the constant is
            // built; any other value that lives in the range needs its register.
            let busy = Busy::of(held, from, to, Some(i));
            let free = pools(float, crossing).find(|&r| !busy.holds(r));
            let Some(r) = free else { continue };
            held.retain(|h| h.3 != i);
            held.push((r, from, to, i));
            note_used(r, used_x, used_d);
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

/// The registers of a borrowed value kept in registers: its payload word, and its case
/// tag when a use reads it (`TagIs`).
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

/// The registers a value may take, in the order they are tried: for a value that lives
/// across a call (`crossing`) the callee-saved ones, and for any other the caller-saved
/// ones, which cost the prologue nothing, and then the callee-saved ones.
fn pools(float: bool, crossing: bool) -> impl Iterator<Item = Loc> {
    let (caller, callee): (&[u8], &[u8]) = match float {
        false => (&CALLER_X, &CALLEE_X),
        true => (&CALLER_D, &CALLEE_D),
    };
    let caller = if crossing { &[] } else { caller };
    let reg = move |&r: &u8| if float { Loc::D(r) } else { Loc::X(r) };
    caller.iter().chain(callee).map(reg)
}

/// The registers that hold a value somewhere in a range of positions, a bit for each.
#[derive(Default)]
struct Busy {
    x: u32,
    d: u32,
}

impl Busy {
    /// The registers of `held` that a value other than `but` holds after `from` and up to
    /// `to`. A value whose interval ends at `from` is read there for the last time.
    fn of(held: &[(Loc, u32, u32, usize)], from: u32, to: u32, but: Option<usize>) -> Busy {
        let mut busy = Busy::default();
        for &(at, lo, hi, v) in held {
            if hi > from && lo <= to && Some(v) != but {
                match at {
                    Loc::X(r) => busy.x |= 1 << r,
                    Loc::D(r) => busy.d |= 1 << r,
                    Loc::Slot(_) | Loc::Owned(_) | Loc::Borrowed(_) => {}
                }
            }
        }
        busy
    }

    fn holds(&self, at: Loc) -> bool {
        match at {
            Loc::X(r) => self.x >> r & 1 == 1,
            Loc::D(r) => self.d >> r & 1 == 1,
            Loc::Slot(_) | Loc::Owned(_) | Loc::Borrowed(_) => false,
        }
    }
}

/// Whether `r` is a callee-saved register.
fn callee_saved(r: Loc) -> bool {
    match r {
        Loc::X(x) => CALLEE_X.contains(&x),
        Loc::D(d) => CALLEE_D.contains(&d),
        _ => false,
    }
}

/// Notes that the function uses `r`, which the prologue saves when it is callee-saved.
fn note_used(r: Loc, used_x: &mut Vec<u8>, used_d: &mut Vec<u8>) {
    match r {
        Loc::X(x) if callee_saved(r) && !used_x.contains(&x) => used_x.push(x),
        Loc::D(d) if callee_saved(r) && !used_d.contains(&d) => used_d.push(d),
        _ => {}
    }
}

/// How often a pass of a loop is taken to run for each time the loop is entered, for
/// `weights`.
const PASSES: u64 = 8;
/// The most loops around a block that `weights` counts.
const MOST_DEPTH: u32 = 6;
/// The least weight of a value for which a callee-saved register that nothing else uses
/// costs no more than a frame slot: the prologue stores the register and the epilogue
/// loads it, as one write and one read of the slot would, and later values can use the
/// register too.
const WORTH_SAVING: u64 = 2;

/// By `Val`, how many times the code reads and writes each value, with each read and
/// write in a loop counted `PASSES` times for each loop around it: what a frame slot
/// costs in place of a register. A constant that no instruction reads from a register
/// (`Uses::needed`) weighs nothing.
fn weights(func: &Func, uses: &Uses) -> Vec<u64> {
    // The loops around each block: a jump back from `from` to `to` closes one that holds
    // the blocks between, and the jumps back to one block close one loop.
    let mut last: Vec<Option<usize>> = vec![None; func.blocks.len()];
    for (from, b) in func.blocks.iter().enumerate() {
        for t in b.end.each_target() {
            let to = t.block.0 as usize;
            if to <= from {
                last[to] = Some(from);
            }
        }
    }
    let mut out = vec![0u64; func.kinds.len()];
    // The ends of the loops that hold the block.
    let mut open: Vec<usize> = Vec::new();
    for (bi, b) in func.blocks.iter().enumerate() {
        open.extend(last[bi]);
        let one = PASSES.pow((open.len() as u32).min(MOST_DEPTH));
        let mut count = |v: Val| out[v.0 as usize] += one;
        for &v in &b.params {
            count(v);
        }
        for inst in &b.insts {
            inst.op.each_operand(|v, _| count(v));
            inst.dst.into_iter().for_each(&mut count);
        }
        b.end.each_operand(|v, _| count(v));
        open.retain(|&end| end > bi);
    }
    for &v in &func.params {
        out[v.0 as usize] += 1;
    }
    for inst in func.blocks.iter().flat_map(|b| &b.insts) {
        if let (Op::Const(_), Some(d)) = (&inst.op, inst.dst)
            && !uses.needed[d.0 as usize]
        {
            out[d.0 as usize] = 0;
        }
    }
    out
}

/// Whether a comparison of texts by `rel` is `==` or `!=`, which machine code makes inline
/// (`FnGen::texts_differ` in `typed.rs`). The others call the runtime.
pub fn equality(rel: Rel) -> bool {
    matches!(rel, Rel::Eq | Rel::Ne)
}

/// The number of bytes of a text of at most 8, and the bytes as the first of a word whose
/// others are 0. `None` for every other value. Machine code compares a text with such a
/// constant by two immediates.
fn short_text(v: &Value) -> Option<(u32, u64)> {
    let Value::Text(t) = v else {
        return None;
    };
    let bytes = t.as_str().as_bytes();
    let mut word = [0; 8];
    word.get_mut(..bytes.len())?.copy_from_slice(bytes);
    Some((bytes.len() as u32, u64::from_le_bytes(word)))
}

/// By `Val`, the `short_text` of each constant.
fn short_texts(func: &Func) -> Vec<Option<(u32, u64)>> {
    let mut out = vec![None; func.kinds.len()];
    for i in func.blocks.iter().flat_map(|b| &b.insts) {
        if let (Op::ConstValue(k), Some(d)) = (&i.op, i.dst) {
            out[d.0 as usize] = short_text(&func.values[*k as usize]);
        }
    }
    out
}

/// Whether `op` calls another function, which may change every caller-saved register.
/// `Dup` and `Drop` call the runtime for a value that holds a pointer, `ListGet`,
/// `ListSet`, `ListPush`, `Index`, `ListTakeAt`, `ListPutAt`, and a `Borrow` of an element
/// for a list their inline code does not apply to, and `Field` and `Payload` for a map or
/// function value. A `Borrow` of a field or a case value is inline.
/// `TagIs`, a case with no values, `FieldNumber`, `PayloadNumber`, and `ListLen` are
/// inline, and `==` and `!=` of texts change the scratch registers alone; in a debug build
/// `ListLen` calls a check, and the others call checks that keep every register
/// (`debug_check` in `typed.rs`). Every instruction on function values and tasks, and the
/// take and put instructions of `map_update`, call the runtime, and `Spawn` calls the
/// task's function.
fn calls(op: &Op) -> bool {
    if let Op::ListLen { .. } | Op::BytesLen { .. } = op {
        return cfg!(debug_assertions);
    }
    if let Op::MakeVariant { values, .. } = op {
        return !values.is_empty();
    }
    if let Op::CompareText { rel, .. } = op {
        return !equality(*rel);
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
            | Op::BytesPush { .. }
            | Op::Concat { .. }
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
            | Op::ElementUpdate { .. }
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

/// Whether `inst` defines or drops a constant that is read in place, by the `needs` of
/// `borrowed_needs`: no other `ConstValue` and no other dropped value is there. Such an
/// instruction calls nothing.
fn of_constant_in_place(inst: &crate::tir::Inst, needs: &[Option<Need>]) -> bool {
    let v = match inst.op {
        Op::ConstValue(_) => inst.dst,
        Op::Drop { a } => Some(a),
        _ => None,
    };
    v.is_some_and(|v| needs[v.0 as usize].is_some())
}

/// Whether the runtime call of `op`, an instruction of `func` with the facts `known`, is
/// made through `typed::kept_call`, which keeps every register, so that the instruction
/// is not a call for the registers:
///
/// - a `ListGet`, a `BytesPush`, and a `ListSet` or a `ListPush` of a number or a `Bool`;
/// - a `Borrow` of an element, a `ListTakeAt`, and an `ElementUpdate`, whose old fields
///   are numbers;
/// - a `ListPutAt` where the element is known to be `Unit`: any other drops the element
///   that was there, which can free it;
/// - an `UpdateRecord` of number fields only, for the same reason;
/// - a `ConstValue` of a text, whose inline code adds the reference unless a thread has a
///   loan of the constant.
///
/// The inline code of each other does its work but for an index outside the list, a shared
/// list or record, a list that is full or empty, and a list of another kind, so the call,
/// which costs about 30 instructions more this way, is rare, and the values live across
/// the instruction need no callee-saved register. `Index` is not one of them: a generic
/// function, such as `list_map`, reads each element of a list of numbers in its call.
pub fn keeps_registers(func: &Func, op: &Op, known: Option<&Known>) -> bool {
    let number = |v: &Val| func.kind(*v) != Kind::Value;
    match op {
        Op::ListGet { .. }
        | Op::BytesPush { .. }
        | Op::ListTakeAt { .. }
        | Op::ElementUpdate { .. }
        | Op::Borrow {
            part: Part::Element(_),
            ..
        } => true,
        Op::ListSet { value, .. } | Op::ListPush { value, .. } => number(value),
        Op::ListPutAt { .. } => known.is_some_and(|k| k.taken),
        Op::UpdateRecord { values, .. } => values.iter().all(number),
        Op::ConstValue(k) => matches!(func.values[*k as usize], Value::Text(_)),
        _ => false,
    }
}

/// What the uses of a borrowed value read of it. A value with uses that need different
/// words needs the greatest, but for `Place`, which goes with no other (`both`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Need {
    /// Nothing: every use compares the text with a constant of at most 8 bytes, this one,
    /// which the comparison has as an immediate (`short_text`).
    Immediate,
    /// Only its address: every use passes the value to a function that borrows it.
    Place,
    /// The payload word: the address of the list, the record, or the case that the uses
    /// read through.
    Payload,
    /// The payload word and the case tag.
    Tag,
    /// The 16-byte slot: a use passes the slot's address to the runtime, or to a callee
    /// while another use reads the value.
    Slot,
}

impl Need {
    /// What a value needs that has uses of both sorts.
    fn both(self, other: Need) -> Need {
        if (self == Need::Place) != (other == Need::Place) {
            return Need::Slot;
        }
        self.max(other)
    }
}

/// By `Val`, what the uses of each borrowed value, and of each constant read in place
/// (`Func::constants_in_place`), read of it, and `None` for every other value.
/// `FieldNumber`, `PayloadNumber`, `ListLen`, `ListGet`, `Index`, and a `Borrow` from it
/// read its payload word; the slow paths of the list instructions, which pass the list's
/// slot to the runtime, write the slot first, with the tag word of a list. `TagIs` reads
/// the case tag too, and `==` and `!=` of texts read the payload word. A call takes the
/// address of the value. Every other use (`Field`, `Payload`, `Concat`, and the other
/// comparisons) reads its slot, and so does a call that a constant is passed to, which has
/// an address nowhere else.
pub fn borrowed_needs(func: &Func) -> Vec<Option<Need>> {
    let mut needs: Vec<Option<Need>> = vec![None; func.kinds.len()];
    let (borrowed, constants) = (func.borrowed(), func.constants_in_place());
    let mut all = borrowed.iter().chain(constants.iter()).peekable();
    if all.peek().is_none() {
        return needs;
    }
    for v in all {
        needs[v.0 as usize] = Some(Need::Payload);
    }
    let short = short_texts(func);
    let mut used = vec![false; needs.len()];
    for inst in func.blocks.iter().flat_map(|b| &b.insts) {
        // The `Drop` of a constant read in place is no code.
        if let Op::Drop { .. } = inst.op {
            continue;
        }
        inst.op.each_operand(|v, _| {
            let Some(need) = &mut needs[v.0 as usize] else {
                return;
            };
            let here = match &inst.op {
                Op::FieldNumber { .. }
                | Op::PayloadNumber { .. }
                | Op::ListLen { .. }
                | Op::BytesLen { .. }
                | Op::ListGet { .. }
                | Op::BytesGet { .. }
                | Op::BytesRead { .. }
                | Op::Index { .. }
                | Op::Borrow { .. } => Need::Payload,
                Op::CompareText { rel, a, b } if equality(*rel) => {
                    let other = if v == *a { *b } else { *a };
                    match short[v.0 as usize].is_some() && !constants.contains(other) {
                        true => Need::Immediate,
                        false => Need::Payload,
                    }
                }
                Op::TagIs { .. } => Need::Tag,
                Op::Call { .. } | Op::CallLambda { .. } if borrowed.contains(v) => Need::Place,
                _ => Need::Slot,
            };
            let first = !std::mem::replace(&mut used[v.0 as usize], true);
            *need = if first { here } else { need.both(here) };
        });
    }
    needs
}

/// Gives the values of `func` registers, and frame slots where none is free.
pub fn assign(func: &Func) -> Assignment {
    let n = func.kinds.len();
    let live = liveness(func);
    let needs = borrowed_needs(func);
    let (owned_slot, owned) = owned_slots(func, &live, &needs);
    let slot_of = |v: Val| match owned_slot[v.0 as usize] {
        NO_SLOT => needs[v.0 as usize].map(|_| facts::lent_slot(v)),
        slot => Some(slot),
    };
    let mut facts = Facts::of(func, &slot_of, &live);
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
            if calls(&inst.op)
                && !of_constant_in_place(inst, &needs)
                && !keeps_registers(func, &inst.op, facts.known(bi, k))
            {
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
    let mut borrowed = 0;
    for (i, &k) in func.kinds.iter().enumerate() {
        if k == Kind::Value && needs[i].is_some() {
            locs[i] = Some(Loc::Borrowed(borrowed));
            borrowed += 1;
        }
    }
    for (i, &slot) in owned_slot.iter().enumerate() {
        if slot != NO_SLOT {
            locs[i] = Some(Loc::Owned(slot));
        }
    }
    // The registers a value takes: one for a number, `Bool`, or `F64`, and one or two for
    // a borrowed value that its uses read through its words or take the address of.
    let words = |i: usize| match (func.kinds[i], needs[i]) {
        (Kind::Unit, _) | (Kind::Value, None | Some(Need::Immediate | Need::Slot)) => 0,
        (Kind::Value, Some(Need::Tag)) => 2,
        _ => 1,
    };
    let mut order: Vec<usize> = (0..n)
        .filter(|&i| words(i) > 0 && lo[i] != u32::MAX)
        .collect();
    order.sort_by_key(|&i| (lo[i], i));
    // The first slots, at the caller's `sp`, are for the arguments that its calls pass in
    // memory (`args.rs`). No value has one.
    let mut slots = args::most_words_passed(func);
    let mut held: Vec<Option<Held>> = vec![None; n];
    let mut placed: Vec<Option<u8>> = vec![None; n];
    // The registers held, each with the value whose interval holds it.
    let mut active: Vec<(usize, Loc)> = Vec::new();
    // Every register given, with the interval and the value it is given for.
    let mut given: Vec<(Loc, u32, u32, usize)> = Vec::new();
    // Which values gave up the registers they were given.
    let mut given_up = vec![false; n];
    let uses = Uses::of(func);
    let weight = weights(func, &uses);
    let mut used_x = Vec::new();
    let mut used_d = Vec::new();
    let passed_to = passed_to(func, &live);
    // The block of each block parameter.
    let mut param_of = vec![NOT_PASSED; n];
    for (bi, b) in func.blocks.iter().enumerate() {
        for v in &b.params {
            param_of[v.0 as usize] = bi as u32;
        }
    }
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
        //
        // The same holds for a number that reaches `q` through the parameters of blocks
        // between, as the result of each side of an `if` in a loop does: `q` is the first
        // parameter on the way that has a register, and the number is live into the block
        // of none of them. A block parameter takes `r` too: it is written at the start of
        // its block, so `q` must be neither live there nor written with it.
        if let Some(q) = first_placed(&live, &passed_to, &param_of, &locs, i)
            && let Some(r @ (Loc::X(_) | Loc::D(_))) = locs[q]
        {
            let others = active.iter().any(|&(a, at)| at == r && a != q);
            let dead = || {
                let q = Val(q as u32);
                match param_of[i] {
                    NOT_PASSED => by_inst[i] && dead_after(func, &live, q, defined_at[i]),
                    b => {
                        !live.live_in[b as usize].contains(q)
                            && !func.blocks[b as usize].params.contains(&q)
                    }
                }
            };
            if (callee_saved(r) || !crosses(i)) && !others && dead() {
                locs[i] = Some(r);
                active.push((i, r));
                given.push((r, lo[i], hi[i], i));
                continue;
            }
        }
        let float = func.kinds[i] == Kind::F64;
        let crossing = crosses(i);
        // An address that lives across a call would come back from the stack and then be
        // read through. The value's own slot, which the callee reads at once, costs less.
        if crossing && needs[i] == Some(Need::Place) {
            continue;
        }
        // The first free registers of the pools, as many as the value takes. A value of
        // little weight takes no callee-saved register that the prologue would save for
        // it alone.
        let (mut free, mut found, want) = ([Loc::X(0); 2], 0, words(i));
        for l in pools(float, crossing) {
            if found == want {
                break;
            }
            let saved_for_it = || {
                let saved = match l {
                    Loc::X(r) => used_x.contains(&r),
                    Loc::D(r) => used_d.contains(&r),
                    _ => false,
                };
                !crossing && callee_saved(l) && !saved && weight[i] < WORTH_SAVING
            };
            if !active.iter().any(|&(_, t)| t == l) && !saved_for_it() {
                free[found] = l;
                found += 1;
            }
        }
        // With no register free for a value of one word, the register whose values weigh
        // least goes to it when they weigh less than it does. They get frame slots, or are
        // read from their own when they are borrowed. More than one value holds a register
        // when a jump passes one to the other in it.
        if found == 0 && want == 1 {
            let held_by = |l: Loc| {
                let of = |&&(_, at): &&(usize, Loc)| at == l;
                (active.iter().filter(of))
                    .map(|&(a, _)| weight[a])
                    .sum::<u64>()
            };
            let least = pools(float, crossing)
                .map(|l| (held_by(l), l))
                .min_by_key(|&(w, _)| w);
            if let Some((w, l)) = least
                && w < weight[i]
                && active.iter().any(|&(_, at)| at == l)
            {
                let out: Vec<usize> = (active.iter().filter(|a| a.1 == l)).map(|a| a.0).collect();
                active.retain(|a| !out.contains(&a.0));
                for a in out {
                    given_up[a] = true;
                    held[a] = None;
                    placed[a] = None;
                    if func.kinds[a] != Kind::Value {
                        locs[a] = Some(Loc::Slot(slots));
                        slots += 1;
                    }
                }
                free[0] = l;
                found = 1;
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
            note_used(l, &mut used_x, &mut used_d);
            active.push((i, l));
            given.push((l, lo[i], hi[i], i));
        }
        let x = |l: Loc| match l {
            Loc::X(r) => r,
            other => unreachable!("a borrowed value's word in {other:?}"),
        };
        if needs[i] == Some(Need::Place) {
            placed[i] = Some(x(free[0]));
        } else if func.kinds[i] == Kind::Value {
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
    given.retain(|&(_, _, _, v)| !given_up[v]);
    let (kept, builds) = keep_constants(
        func,
        &uses,
        &scan,
        &mut locs,
        &mut given,
        &mut used_x,
        &mut used_d,
    );
    let lists = keep_lists(facts.wishes(), &scan, &mut given, &mut used_x);
    for k in &lists {
        facts.keep(k.header);
    }
    let mut short = short_texts(func);
    for (text, need) in short.iter_mut().zip(&needs) {
        if *need != Some(Need::Immediate) {
            *text = None;
        }
    }
    Assignment {
        kept,
        builds,
        facts,
        lists,
        locs,
        slots,
        owned,
        borrowed,
        saved_x: in_pairs(used_x, &CALLEE_X),
        saved_d: in_pairs(used_d, &CALLEE_D),
        held,
        placed,
        short,
    }
}

/// In `owned_slots`: the value is not an owned value.
const NO_SLOT: u32 = u32::MAX;

/// The most owned values of a function whose slots are shared. The sets of `Apart` and of
/// the groups take two bits for each pair of owned values, 4 MB at this count. A function
/// with more owned values keeps a slot for each, as before plan 101; its frame is then
/// over the 32 KB of `typed::Frame::new`, so it runs in the typed interpreter, as it did.
const MOST_GROUPED: usize = 4096;

/// The most owned slots of a function with a loop whose groups keep a slot each. Past it,
/// groups that no move joins share slots too (`owned_slots`), which keeps the frame of a
/// long function small: a frame over about 10 KB, for `MAX_FRAMES` nested calls, is over
/// `typed::STACK_LIMIT`, and then the whole program runs in the typed interpreter. A
/// function with fewer keeps its slots apart, so that the facts about a list in a slot
/// (`facts.rs`) do not end where another value is written there. Only an instruction in a
/// loop relies on a fact, so in a function without one every group that can share does,
/// and the prologue writes `Unit` to fewer slots.
const FEW_SLOTS: usize = 64;

/// Whether a jump of `func` goes back to its own block or to one before it.
fn has_loop(func: &Func) -> bool {
    let goes_back =
        |(bi, b): (usize, &Block)| b.end.each_target().any(|t| t.block.0 as usize <= bi);
    func.blocks.iter().enumerate().any(goes_back)
}

/// The operand that `op` changes in place and gives back as its result: the list of
/// `ListSet`, `ListPush`, `ListPutAt`, and `ElementUpdate`, the record of `UpdateRecord`,
/// and the map of `MapPutAt`. The instruction takes that operand, so nothing reads it
/// again, and the result may live in the operand's slot. The inline code then leaves the
/// slot as it is, and the runtime function of each takes the operand out of the slot
/// before it writes the result there (the comments of `rt_list_set`, `rt_list_push`,
/// `rt_list_put_at`, `rt_update_record`, `rt_update_element`, and `rt_map_put_at` in
/// `typed_rt.rs`).
pub fn in_place(op: &Op) -> Option<Val> {
    match op {
        Op::ListSet { list, .. }
        | Op::ListPush { list, .. }
        | Op::ListPutAt { list, .. }
        | Op::ElementUpdate { list, .. } => Some(*list),
        Op::BytesPush { bytes, .. } => Some(*bytes),
        Op::UpdateRecord { base, .. } => Some(*base),
        Op::MapPutAt { map, .. } => Some(*map),
        _ => None,
    }
}

/// Which owned values may not share a slot, as rows of bits by owned value: bit `j` of
/// row `i` is set when value `i` must be apart from value `j`. A pair is written in one
/// direction only, so a test reads both rows.
struct Apart {
    /// The words of one row.
    words: usize,
    rows: Vec<u64>,
}

impl Apart {
    fn row(&mut self, i: u32) -> &mut [u64] {
        let at = i as usize * self.words;
        &mut self.rows[at..at + self.words]
    }

    fn set(&mut self, i: u32, j: u32) {
        self.row(i)[j as usize / 64] |= 1 << (j % 64);
    }

    /// Whether values `i` and `j` must be apart.
    #[cfg(test)]
    fn has(&self, i: u32, j: u32) -> bool {
        let bit = |i: u32, j: u32| {
            self.rows[i as usize * self.words + j as usize / 64] & (1 << (j % 64)) != 0
        };
        bit(i, j) || bit(j, i)
    }
}

/// The pairs of owned values of `func` that may not share a slot (plan 101), with
/// `index` the place of each owned value among the `count` owned values:
///
/// 1. Two values live at one position. The live values at each instruction come from
///    one backward pass over each block from its live-out set (`tir::liveness` gives the
///    sets at the ends of blocks only). A value is apart from every value that is live
///    just after the instruction that defines it, whether or not anything reads it, and
///    a block parameter from every value live at the start of its block. Every use of a
///    value is reached only through its definition, so of two values live at one
///    position one is live where the other is defined, and these pairs are all of them.
/// 2. Two parameters of one block, which the moves of one jump write at once, and two
///    parameters of the function, which the prologue writes.
/// 3. An operand of an instruction and its result, but for the operand the instruction
///    changes in place (`in_place`). An instruction that takes an operand leaves it dead,
///    so rule 1 alone would let the element of a `ListSet`, a value of an `UpdateRecord`,
///    or an argument of a call share the result's slot. The code and the runtime
///    functions rely on those being different slots: `put_value` and `update_record` in
///    `typed.rs` use the value's slot for the old element after the result is written,
///    a call passes the address of each argument's slot and of the result's, and
///    `typed_rt::SlotPtr` says which addresses of one call may name one slot.
fn apart(func: &Func, live: &Liveness, index: &[u32], count: usize) -> Apart {
    let words = count.div_ceil(64);
    let mut apart = Apart {
        words,
        rows: vec![0; count * words],
    };
    let owned = |v: Val| Some(index[v.0 as usize]).filter(|&i| i != NO_SLOT);
    let set = |now: &mut [u64], i: u32| now[i as usize / 64] |= 1 << (i % 64);
    let clear = |now: &mut [u64], i: u32| now[i as usize / 64] &= !(1 << (i % 64));
    // The owned values live at the position the pass has reached.
    let mut now = vec![0u64; words];
    let mut params = Vec::new();
    for (bi, b) in func.blocks.iter().enumerate() {
        now.fill(0);
        for i in live.live_out[bi].iter().filter_map(owned) {
            set(&mut now, i);
        }
        b.end.each_operand(|v, _| {
            if let Some(i) = owned(v) {
                set(&mut now, i);
            }
        });
        for inst in b.insts.iter().rev() {
            if let Some(d) = inst.dst.and_then(owned) {
                clear(&mut now, d);
                for (to, from) in apart.row(d).iter_mut().zip(&now) {
                    *to |= from;
                }
                let same = in_place(&inst.op);
                inst.op.each_operand(|v, _| {
                    if let Some(i) = owned(v).filter(|_| Some(v) != same) {
                        apart.set(d, i);
                    }
                });
            }
            inst.op.each_operand(|v, _| {
                if let Some(i) = owned(v) {
                    set(&mut now, i);
                }
            });
        }
        params.clear();
        params.extend(b.params.iter().copied().filter_map(owned));
        if bi == 0 {
            params.extend(func.params.iter().copied().filter_map(owned));
        }
        for &p in &params {
            clear(&mut now, p);
        }
        for &p in &params {
            for (to, from) in apart.row(p).iter_mut().zip(&now) {
                *to |= from;
            }
            for &q in &params {
                if q != p {
                    apart.set(p, q);
                }
            }
        }
    }
    apart
}

/// The place of each owned value of `func` among its owned values, by `Val`, `NO_SLOT`
/// for every other value, and their count. An owned value is one of kind `Value` that is
/// not borrowed (`needs`, from `borrowed_needs`).
fn owned_index(func: &Func, needs: &[Option<Need>]) -> (Vec<u32>, usize) {
    let mut index = vec![NO_SLOT; func.kinds.len()];
    let mut count = 0;
    for (i, &k) in func.kinds.iter().enumerate() {
        if k == Kind::Value && needs[i].is_none() {
            index[i] = count as u32;
            count += 1;
        }
    }
    (index, count)
}

/// The pairs of owned values that share a slot when they can, in the order they are
/// tried, each as places among the owned values (`owned_index`): the result of an
/// instruction that changes an operand in place with that operand (`in_place`), and each
/// argument of a jump with the block parameter it is passed to, for every jump to the
/// block. A pair that shares a slot costs no move.
fn slot_pairs(func: &Func, index: &[u32]) -> Vec<(u32, u32)> {
    let owned = |v: Val| Some(index[v.0 as usize]).filter(|&i| i != NO_SLOT);
    let mut pairs = Vec::new();
    for b in &func.blocks {
        for inst in &b.insts {
            let operand = in_place(&inst.op).and_then(owned);
            if let (Some(d), Some(o)) = (inst.dst.and_then(owned), operand) {
                pairs.push((d, o));
            }
        }
        for t in b.end.each_target() {
            let params = &func.blocks[t.block.0 as usize].params;
            for (&a, &q) in t.args.iter().zip(params) {
                if let (Some(a), Some(q)) = (owned(a), owned(q)) {
                    pairs.push((a, q));
                }
            }
        }
    }
    pairs
}

/// The owned slot of each owned value of `func`, by `Val`, `NO_SLOT` for every other
/// value, and the number of owned slots (plan 101).
///
/// Owned values are in groups, and a group has one slot. Each value starts in a group of
/// its own, and each pair of `slot_pairs` joins its two groups when no value of one must
/// be apart from a value of the other (`apart`). So no two values of a group are live at
/// one position, and the slot holds at most one of them at any time: before the next
/// value of the group is written there, the one before it was taken, which leaves `Unit`
/// in the slot, or it is the operand that the instruction changes in place. A stop drops
/// the slot once, with the one value it holds or `Unit`.
///
/// When more than `FEW_SLOTS` groups are left, or the function has no loop, each group in
/// the order of its first value joins the first group before it that it need not be apart
/// from. The rule of a group is the same, so a slot still holds at most one value at any
/// time.
///
/// A jump whose argument and parameter have one slot moves nothing (`order_through`
/// leaves such a move out), and an instruction that changes its operand in place leaves
/// the slot as it is when the result has it too.
#[inline(never)]
fn owned_slots(func: &Func, live: &Liveness, needs: &[Option<Need>]) -> (Vec<u32>, u32) {
    let (mut index, count) = owned_index(func, needs);
    let pairs = slot_pairs(func, &index);
    let few = if has_loop(func) { FEW_SLOTS } else { 1 };
    if pairs.is_empty() && count <= few || count > MOST_GROUPED {
        return (index, count as u32);
    }
    let mut apart = apart(func, live, &index, count);
    let words = apart.words;
    // The values of each group, as a row of bits, at the group's first value.
    let mut members = vec![0u64; count * words];
    for i in 0..count {
        members[i * words + i / 64] |= 1 << (i % 64);
    }
    // By value, an earlier value of its group, or itself for the group's first value.
    let mut group: Vec<u32> = (0..count as u32).collect();
    let first = |group: &[u32], mut i: u32| {
        while group[i as usize] != i {
            i = group[i as usize];
        }
        i
    };
    let meet = |x: &[u64], i: usize, y: &[u64], j: usize| {
        (0..words).any(|k| x[i * words + k] & y[j * words + k] != 0)
    };
    // Joins two groups, given by their first values, unless they must be apart.
    let mut join = |group: &mut [u32], a: u32, b: u32| {
        let (keep, gone) = (a.min(b) as usize, a.max(b) as usize);
        if meet(&apart.rows, keep, &members, gone) || meet(&apart.rows, gone, &members, keep) {
            return false;
        }
        for k in 0..words {
            apart.rows[keep * words + k] |= apart.rows[gone * words + k];
            members[keep * words + k] |= members[gone * words + k];
        }
        group[gone] = keep as u32;
        true
    };
    for (a, b) in pairs {
        let (a, b) = (first(&group, a), first(&group, b));
        if a != b {
            join(&mut group, a, b);
        }
    }
    let firsts: Vec<u32> = (0..count as u32)
        .filter(|&i| group[i as usize] == i)
        .collect();
    if firsts.len() > few {
        let mut kept: Vec<u32> = Vec::new();
        for i in firsts {
            if !kept.iter().any(|&k| join(&mut group, k, i)) {
                kept.push(i);
            }
        }
    }
    // The groups take slots in the order of their first values.
    let mut slot = vec![NO_SLOT; count];
    let mut slots = 0;
    for i in 0..count {
        if group[i] as usize == i {
            slot[i] = slots;
            slots += 1;
        }
    }
    for at in index.iter_mut().filter(|at| **at != NO_SLOT) {
        *at = slot[first(&group, *at) as usize];
    }
    (index, slots)
}

/// In `passed_to`: the value is passed to no block parameter.
const NOT_PASSED: u32 = u32::MAX;

/// By `Val`: the block parameter that a jump passes the value to, the first such, for a
/// number, a parameter of its kind, and a block the number is not live into; else
/// `NOT_PASSED`. The value takes the parameter's register when it can (`assign`).
#[inline(never)]
fn passed_to(func: &Func, live: &Liveness) -> Vec<u32> {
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
                if number && func.kind(*a) == func.kind(*q) && out[i] == NOT_PASSED {
                    out[i] = q.0;
                }
            }
        }
    }
    out
}

/// The most parameters `first_placed` goes through.
const MOST_PASSED: usize = 4;

/// The first parameter with a place that number `i` reaches through jumps, by `passed_to`.
/// `None` when `i` is live into the block of a parameter on the way: a jump there that
/// passes another value would write over it.
fn first_placed(
    live: &Liveness,
    passed_to: &[u32],
    param_of: &[u32],
    locs: &[Option<Loc>],
    i: usize,
) -> Option<usize> {
    let mut q = i;
    for _ in 0..MOST_PASSED {
        q = passed_to[q] as usize;
        if q == NOT_PASSED as usize
            || q == i
            || live.live_in[param_of[q] as usize].contains(Val(i as u32))
        {
            return None;
        }
        if locs[q].is_some() {
            return Some(q);
        }
    }
    None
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
    fn a_function_without_calls_uses_the_callee_saved_registers_before_frame_slots() {
        // Fourteen values that live to the end, each read twice, and nothing that
        // calls: more than the 12 caller-saved registers, and fewer than all 18.
        let values = |n: usize| {
            let mut src = String::from("module t\n\nfunction f(n: I64) -> I64 {\n");
            for k in 0..n {
                src += &format!("  const v{k} = n ^ {}\n", k + 3);
            }
            src += "  var t = 0\n";
            for k in (0..n).rev() {
                src += &format!("  t = (t ^ v{k}) + (n & v{k})\n");
            }
            src + "  return t\n}\n"
        };
        let (a, _) = assigned(&values(14), "f");
        assert_eq!(a.slots, 0, "{:?}", a.locs);
        assert!(!a.saved_x.is_empty());
        let (a, _) = assigned(&values(6), "f");
        assert!(a.saved_x.is_empty(), "{:?}", a.locs);
    }

    #[test]
    fn the_values_of_a_loop_keep_registers_that_values_read_once_give_up() {
        let mut src = String::from("module t\n\nfunction f(n: I64) -> I64 {\n");
        for k in 0..30 {
            src += &format!("  const v{k} = n ^ {}\n", k + 3);
        }
        src +=
            "  var t = 0\n  var i = 0\n  while i < n {\n    t = t ^ (i & n)\n    i = i + 1\n  }\n";
        for k in 0..30 {
            src += &format!("  t = t ^ v{k}\n");
        }
        src += "  return t\n}\n";
        let f = form(&src, "f");
        let a = assign(&f);
        assert!(a.slots >= 30 - 18, "{}", a.slots);
        let header = (f.blocks.iter().enumerate())
            .find(|(bi, _)| {
                f.blocks[*bi..]
                    .iter()
                    .any(|b| b.end.each_target().any(|t| t.block.0 as usize == *bi))
            })
            .expect("the function has a loop");
        for v in &header.1.params {
            assert!(
                matches!(a.locs[v.0 as usize], Some(Loc::X(_))),
                "{v}: {:?}",
                a.locs
            );
        }
        assert!(matches!(a.locs[0], Some(Loc::X(_))), "{:?}", a.locs);
    }

    #[test]
    fn a_number_that_each_side_of_an_if_changes_stays_in_the_register_of_its_loop() {
        let (f, a) = {
            let src = "function f(xs: List<I64>, n: I64) -> I64 {
  var s = 1
  var i = 0
  while i < n {
    if i % 3 == 0 { s = s ^ 5 } else { s = s & 1023 }
    i = i + 1
  }
  return s
}";
            let f = form(src, "f");
            let a = assign(&f);
            (f, a)
        };
        // Every jump inside the loop, the ones to the block after the `if` too, moves
        // nothing.
        let header = (0..f.blocks.len())
            .find(|&b| !f.blocks[b].params.is_empty())
            .unwrap();
        let mut passed = 0;
        for b in &f.blocks[header..] {
            for t in b.end.each_target() {
                for (from, to) in t.args.iter().zip(&f.blocks[t.block.0 as usize].params) {
                    assert_eq!(a.locs[from.0 as usize], a.locs[to.0 as usize], "{f}");
                    passed += 1;
                }
            }
        }
        assert!(passed >= 4, "{f}");
    }

    #[test]
    fn numbers_that_trade_places_through_a_block_between_keep_registers_of_their_own() {
        let f = form(
            "function f(xs: List<I64>, n: I64) -> I64 {
  var a = 1
  var b = 2
  var i = 0
  while i < n {
    const old = a
    if i % 3 == 0 { a = b } else { a = b + 1 }
    b = old
    i = i + 1
  }
  return a * 10 + b
}",
            "f",
        );
        let a = assign(&f);
        for b in &f.blocks {
            for (k, x) in b.params.iter().enumerate() {
                for y in &b.params[..k] {
                    assert_ne!(a.locs[x.0 as usize], a.locs[y.0 as usize], "{f}");
                }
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
    fn a_borrowed_value_is_in_registers_or_is_its_address_by_what_reads_it() {
        // `trees.check(v0: &Value)` tests v0's case and borrows its two values, which it
        // passes to calls: v0 is kept in two caller-saved registers, since its last use
        // comes before the first call. The first value is its address, in a caller-saved
        // register, and the second, which lives across the first call, keeps its slot.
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
        let borrowed = f.borrowed();
        let mut parts = borrowed.iter().filter(|&v| v != Val(0));
        let (first, second) = (parts.next().unwrap(), parts.next().unwrap());
        assert_eq!(parts.next(), None, "{f}");
        let h = a.held[0].expect("v0 is kept in registers");
        let tag = h.tag.expect("its case tag too");
        assert!(
            CALLER_X.contains(&h.payload) && CALLER_X.contains(&tag),
            "{h:?}"
        );
        for part in [first, second].map(|v| v.0 as usize) {
            assert_eq!(needs[part], Some(Need::Place));
            assert_eq!(a.held[part], None);
            assert!(matches!(a.locs[part], Some(Loc::Borrowed(_))));
        }
        let address = a.placed[first.0 as usize].expect("the address of the first value");
        assert!(CALLER_X.contains(&address), "{address}");
        assert_eq!(a.placed[second.0 as usize], None);
    }

    /// The typed form of function `name` of the module body `src`.
    fn form(src: &str, name: &str) -> Func {
        let text = format!("module t\n\n{src}");
        let (ws, _) = Workspace::build(vec![("t.rift".into(), text)], 1);
        ws.typed(ws.lookup("t", name).unwrap()).unwrap().clone()
    }

    /// The owned slot of `v`.
    fn slot(a: &Assignment, v: Val) -> u32 {
        match a.locs[v.0 as usize] {
            Some(Loc::Owned(k)) => k,
            other => panic!("{v} is in {other:?}"),
        }
    }

    /// The first instruction of `f` that `which` accepts: its block, its place in the
    /// block, its result, and the instruction.
    fn find(f: &Func, which: impl Fn(&Op) -> bool) -> (usize, usize, Val, Op) {
        for (bi, b) in f.blocks.iter().enumerate() {
            for (k, inst) in b.insts.iter().enumerate() {
                if which(&inst.op) {
                    let d = inst.dst.expect("the instruction defines a value");
                    return (bi, k, d, inst.op.clone());
                }
            }
        }
        panic!("no such instruction in\n{f}")
    }

    /// The jumps of `f` that pass `arg` to a block parameter, each as the parameter.
    fn passed(f: &Func, arg: Val) -> Vec<Val> {
        let mut out = Vec::new();
        for b in &f.blocks {
            for t in b.end.each_target() {
                let params = &f.blocks[t.block.0 as usize].params;
                out.extend(
                    (t.args.iter().zip(params))
                        .filter(|(a, _)| **a == arg)
                        .map(|(_, &q)| q),
                );
            }
        }
        out
    }

    /// Whether `a` and `b` must be apart by the rules of `apart`.
    fn kept_apart(f: &Func, a: Val, b: Val) -> bool {
        let (index, count) = owned_index(f, &borrowed_needs(f));
        let apart = apart(f, &liveness(f), &index, count);
        apart.has(index[a.0 as usize], index[b.0 as usize])
    }

    const MARK: &str = "function mark(n: I64) -> List<Bool> {
  var xs: List<Bool> = []
  var i = 0
  while i < n {
    xs = list_push<Bool>(xs, false)
    i = i + 1
  }
  i = 0
  while i < n {
    xs = list_set<Bool>(xs, i, true)
    i = i + 1
  }
  return xs
}
";

    /// A function that runs the statements `body` on the list `xs` in a loop that counts
    /// `m` from 0 to `n`, with the numbers `a`, `b`, and `c` live after it.
    fn list_loop(body: &str) -> String {
        format!(
            "function f(xs0: List<I64>, n: I64, a: I64, b: I64, c: I64) -> List<I64> {{
  var xs = xs0
  var t = 0
  var m = 0
  while m < n {{
{body}
    m = m + 1
  }}
  return list_push<I64>(xs, t + a + b + c)
}}
"
        )
    }

    #[test]
    fn a_loop_keeps_the_elements_and_the_length_of_its_list_in_registers() {
        // A loop of sets: the set keeps every register on its slow path, so the loop
        // holds no call, and both registers are caller-saved.
        let (a, _) = assigned(&list_loop("    xs = list_set<I64>(xs, m, 7)"), "f");
        let [k] = a.lists[..] else {
            panic!("{:?}", a.lists);
        };
        let (base, len) = (k.base.unwrap(), k.len.unwrap());
        assert!(base != len && CALLER_X.contains(&base) && CALLER_X.contains(&len));
        // The parameters `n`, `a`, `b`, and `c` are live through the loop: none has
        // either register.
        for loc in &a.locs[1..5] {
            assert!(*loc != Some(Loc::X(base)) && *loc != Some(Loc::X(len)));
        }
        // A loop of pushes keeps the length too, which each push adds one to, both in
        // caller-saved registers, since a push that grows the list keeps every register.
        let pushes = "function f(xs0: List<I64>, n: I64) -> List<I64> {
  var xs = xs0
  var m = 0
  while m < n {
    xs = list_push<I64>(xs, m)
    m = m + 1
  }
  return xs
}
";
        let (a, _) = assigned(pushes, "f");
        let [k] = a.lists[..] else {
            panic!("{:?}", a.lists);
        };
        let (base, len) = (k.base.unwrap(), k.len.unwrap());
        assert!(base != len && CALLER_X.contains(&base) && CALLER_X.contains(&len));
        assert!(a.saved_x.is_empty());
        // A loop that pushes to its list and sets an element keeps both as well.
        let both = pushes.replace(
            "    xs = list_push<I64>(xs, m)",
            "    xs = list_push<I64>(xs, m)\n    xs = list_set<I64>(xs, m, 7)",
        );
        let (a, _) = assigned(&both, "f");
        let [k] = a.lists[..] else {
            panic!("{:?}", a.lists);
        };
        assert!(k.base.is_some() && k.len.is_some());
        // A loop that reads the length only keeps the length. In a debug build the read
        // calls a check, and the six numbers live across it leave no register.
        if cfg!(debug_assertions) {
            return;
        }
        let (a, _) = assigned(&list_loop("    t = t + list_length<I64>(xs)"), "f");
        let [k] = a.lists[..] else {
            panic!("{:?}", a.lists);
        };
        assert!(k.base.is_none() && k.len.is_some());
    }

    #[test]
    fn a_loop_keeps_no_list_that_it_gives_away_or_that_no_register_is_free_for() {
        // Another value takes the list's place in the slot in each pass.
        let (a, _) = assigned(
            &list_loop("    xs = list_set<I64>(xs, m, 7)\n    xs = list_reverse<I64>(xs)"),
            "f",
        );
        assert_eq!(a.lists, []);
        // A comparison reads the list in another way than the list instructions do.
        let (a, _) = assigned(
            &list_loop("    xs = list_set<I64>(xs, m, 7)\n    const same = xs == xs0"),
            "f",
        );
        assert_eq!(a.lists, []);
        // A loop of pushes that reads as many numbers in each pass as there are
        // registers.
        let mut src = String::from(
            "function f(xs0: List<I64>, n: I64) -> List<I64> {\n  var xs = xs0\n  var t = 0\n  var m = 0\n",
        );
        for k in 0..CALLER_X.len() + CALLEE_X.len() {
            src += &format!("  const v{k} = n ^ {}\n", k + 3);
        }
        src += "  while m < n {\n    xs = list_push<I64>(xs, t)\n";
        for k in 0..CALLER_X.len() + CALLEE_X.len() {
            src += &format!("    t = t ^ v{k}\n");
        }
        src += "    m = m + 1\n  }\n  return xs\n}\n";
        let (a, _) = assigned(&src, "f");
        assert_eq!(a.lists, []);
    }

    #[test]
    fn the_loops_of_sieve_keep_one_list_in_registers_and_the_inner_loop_uses_the_outer_loops() {
        let path = format!("{}/bench/lang/rift/sieve.rift", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(&path).unwrap();
        let (ws, _) = Workspace::build(vec![("sieve.rift".into(), text)], 1);
        let f = ws.typed(ws.lookup("sieve", "main").unwrap()).unwrap();
        let a = assign(f);
        // The push loop and the outer loop of the second half keep both words; the inner loop is inside it and takes none.
        let mut lists = a.lists.clone();
        lists.sort_by_key(|k| k.header);
        let [push, outer] = lists[..] else {
            panic!("{lists:?}");
        };
        assert!(push.base.is_some() && push.len.is_some());
        assert!(outer.base.is_some() && outer.len.is_some());
        assert!(push.last < outer.header);
        assert_eq!(push.slot, outer.slot);
        // The read and the set of the second half keep every register on their slow
        // paths, so the outer loop holds no call and its registers are caller-saved.
        assert!(CALLER_X.contains(&outer.base.unwrap()));
        assert!(CALLER_X.contains(&outer.len.unwrap()));
    }

    #[test]
    fn a_list_passed_through_list_set_in_a_loop_has_one_slot() {
        let f = form(MARK, "mark");
        let a = assign(&f);
        for which in [
            (|op: &Op| matches!(op, Op::ListSet { .. })) as fn(&Op) -> bool,
            |op: &Op| matches!(op, Op::ListPush { .. }),
        ] {
            let (_, _, result, op) = find(&f, which);
            let list = in_place(&op).unwrap();
            // The list is the loop's parameter, and the result goes back to it.
            assert!(f.blocks.iter().any(|b| b.params.contains(&list)), "{f}");
            assert_eq!(passed(&f, result), [list], "{f}");
            assert_eq!(slot(&a, list), slot(&a, result), "{f}");
        }
        // The empty list, the two parameters, the two results: one slot for all of them.
        assert_eq!(a.owned, 1, "{f}\n{:?}", a.locs);
    }

    #[test]
    fn two_lists_carried_through_one_loop_have_two_slots() {
        let f = form(
            "function two(n: I64, xs0: List<I64>, ys0: List<I64>) -> I64 {
  var xs = xs0
  var ys = ys0
  var i = 0
  while i < n {
    xs = list_set<I64>(xs, 0, i)
    ys = list_push<I64>(ys, i)
    i = i + 1
  }
  return xs[0] + list_length<I64>(ys)
}
",
            "two",
        );
        let a = assign(&f);
        let (_, _, set, set_op) = find(&f, |op| matches!(op, Op::ListSet { .. }));
        let (_, _, push, push_op) = find(&f, |op| matches!(op, Op::ListPush { .. }));
        let (xs, ys) = (in_place(&set_op).unwrap(), in_place(&push_op).unwrap());
        assert_eq!(slot(&a, xs), slot(&a, set), "{f}");
        assert_eq!(slot(&a, ys), slot(&a, push), "{f}");
        assert_ne!(slot(&a, xs), slot(&a, ys), "{f}");
        assert_eq!(a.owned, 2, "{f}\n{:?}", a.locs);
    }

    #[test]
    fn a_list_read_after_a_copy_of_it_is_changed_keeps_a_slot_of_its_own() {
        let f = form(
            "function keep(n: I64) -> I64 {
  const xs = [n, n]
  const ys = list_set<I64>(xs, 0, 1)
  return xs[0] + ys[0]
}
",
            "keep",
        );
        let a = assign(&f);
        let (_, _, ys, op) = find(&f, |op| matches!(op, Op::ListSet { .. }));
        let copy = in_place(&op).unwrap();
        let (_, _, _, dup) = find(&f, |op| matches!(op, Op::Dup { .. }));
        let Op::Dup { a: xs } = dup else {
            unreachable!()
        };
        // `ListSet` takes the copy, whose slot the result has; `xs` is read after it.
        assert!(kept_apart(&f, xs, ys) && kept_apart(&f, xs, copy), "{f}");
        assert_eq!(slot(&a, copy), slot(&a, ys), "{f}");
        assert_ne!(slot(&a, xs), slot(&a, ys), "{f}");
    }

    const SWAP: &str = "function swap(n: I64, a0: List<I64>, b0: List<I64>) -> List<I64> {
  var a = a0
  var b = b0
  var i = 0
  while i < n {
    const t = a
    a = b
    b = t
    i = i + 1
  }
  return a
}
";

    #[test]
    fn two_lists_that_trade_places_at_a_jump_keep_two_slots_and_move_through_the_cycle_slot() {
        let f = form(SWAP, "swap");
        let a = assign(&f);
        // The jump back passes each of the header's two owned parameters as the other.
        let mut found = false;
        for b in &f.blocks {
            for t in b.end.each_target() {
                let params = &f.blocks[t.block.0 as usize].params;
                let owned = |v: &Val| f.kind(*v) == Kind::Value;
                let moves: Vec<(u32, u32)> = (t.args.iter().zip(params))
                    .filter(|(a, q)| owned(a) && owned(q))
                    .map(|(&x, &q)| (slot(&a, x), slot(&a, q)))
                    .collect();
                let crossed = moves.len() == 2 && moves[0] == (moves[1].1, moves[1].0);
                if !crossed {
                    continue;
                }
                found = true;
                assert_ne!(moves[0].0, moves[0].1, "{f}");
                let cycle = a.owned;
                let ordered = order_through(&moves, cycle);
                assert_eq!(ordered.len(), 3, "{ordered:?}");
                assert!(ordered.iter().any(|m| m.1 == cycle), "{ordered:?}");
                assert!(ordered.iter().any(|m| m.0 == cycle), "{ordered:?}");
            }
        }
        assert!(found, "no jump passes two lists crossed in\n{f}");
        assert_eq!(a.owned, 2, "{f}\n{:?}", a.locs);
    }

    #[test]
    fn the_parameters_of_one_block_and_of_the_function_never_share_a_slot() {
        let sources = [
            (MARK, "mark"),
            (SWAP, "swap"),
            (
                "function pick(a: List<I64>, b: List<I64>, c: Bool) -> List<I64> {
  var x = a
  var y = b
  if c {
    x = list_push<I64>(y, 1)
    y = [2]
  }
  return list_push<I64>(x, list_length<I64>(y))
}
",
                "pick",
            ),
        ];
        for (src, name) in sources {
            let f = form(src, name);
            let a = assign(&f);
            let apart = |vals: &[Val]| {
                let slots: Vec<u32> = (vals.iter())
                    .filter(|v| matches!(a.locs[v.0 as usize], Some(Loc::Owned(_))))
                    .map(|&v| slot(&a, v))
                    .collect();
                (slots.iter().enumerate()).all(|(i, s)| !slots[i + 1..].contains(s))
            };
            assert!(apart(&f.params), "{f}\n{:?}", a.locs);
            for b in &f.blocks {
                assert!(apart(&b.params), "{f}\n{:?}", a.locs);
            }
        }
    }

    const RECORD: &str = "type P = record {
  n: I64
  t: Text
}

";

    #[test]
    fn an_operand_an_instruction_takes_never_shares_the_slot_of_its_result() {
        // The element of `ListSet`, the value of `ListPutAt`, a value of `UpdateRecord`,
        // and an argument of a call are dead after their instruction, and each has a
        // slot apart from the result all the same (rule 3 of `apart`).
        let set = "function f(xs: List<Text>, t: Text) -> List<Text> {
  return list_set<Text>(xs, 0, t + \"!\")
}
";
        let put = "function f(xs: List<Text>) -> List<Text> {
  return list_update<Text>(xs, 0, fn(x: Text) -> Text { return x + \"!\" })
}
";
        let update = format!(
            "{RECORD}function f(p: P, t: Text) -> P {{\n  return P {{ ..p, t: t + \"!\" }}\n}}\n"
        );
        let call = "function g(x: List<I64>) -> List<I64> {
  return list_push<I64>(x, 1)
}

function f(n: I64) -> List<I64> {
  var x: List<I64> = []
  var i = 0
  while i < n {
    x = g(x)
    i = i + 1
  }
  return x
}
";
        // Picks the operand in question out of the instruction that takes it.
        type Pick = fn(&Op) -> Option<Val>;
        let cases: [(&str, Pick); 4] = [
            (set, |op| match op {
                Op::ListSet { value, .. } => Some(*value),
                _ => None,
            }),
            (put, |op| match op {
                Op::ListPutAt { value, .. } => Some(*value),
                _ => None,
            }),
            (&update, |op| match op {
                Op::UpdateRecord { values, .. } => Some(values[0]),
                _ => None,
            }),
            (call, |op| match op {
                Op::Call { args, .. } => Some(args[0]),
                _ => None,
            }),
        ];
        for (src, operand) in cases {
            let f = form(src, "f");
            let a = assign(&f);
            let (bi, k, result, op) = find(&f, |op| operand(op).is_some());
            let taken = operand(&op).unwrap();
            assert_eq!(f.kind(taken), Kind::Value, "{f}");
            assert!(dead_after(&f, &liveness(&f), taken, (bi, k)), "{f}");
            assert!(kept_apart(&f, result, taken), "{f}");
            assert_ne!(slot(&a, result), slot(&a, taken), "{f}");
        }
        // `x = g(x)` in a loop keeps its move: the result is passed to the parameter that
        // the call took.
        let f = form(call, "f");
        let a = assign(&f);
        let (_, _, result, op) = find(&f, |op| matches!(op, Op::Call { .. }));
        let Op::Call { args, .. } = op else {
            unreachable!()
        };
        assert_eq!(passed(&f, result), [args[0]], "{f}");
        assert_ne!(slot(&a, result), slot(&a, args[0]), "{f}");
    }

    #[test]
    fn the_element_of_a_list_set_passed_round_a_loop_as_the_result_keeps_its_own_slot() {
        // The loop carries a list and a text, and sets the text as the list's element.
        // The form is then changed by hand so that the jump back passes the result of
        // `ListSet` to the parameter that was its element, which no checked program does:
        // the parameter is dead from the `ListSet` on and the result is defined there, so
        // the two are never live at once, and only rule 3 of `apart` keeps them apart.
        let mut f = form(
            "function f(n: I64) -> List<Text> {
  var xs: List<Text> = [\"a\"]
  var t = \"b\"
  var i = 0
  while i < n {
    xs = list_set<Text>(xs, 0, t)
    t = \"c\"
    i = i + 1
  }
  return xs
}
",
            "f",
        );
        let (bi, k, result, op) = find(&f, |op| matches!(op, Op::ListSet { .. }));
        let Op::ListSet { list, value, .. } = op else {
            unreachable!()
        };
        let header = (f.blocks.iter())
            .position(|b| b.params.contains(&value))
            .expect("the element is a parameter of the loop's header");
        let places = |v: Val| f.blocks[header].params.iter().position(|&p| p == v);
        let (of_list, of_value) = (places(list).unwrap(), places(value).unwrap());
        let mut changed = 0;
        for b in &mut f.blocks {
            let crate::tir::End::Jump(t) = &mut b.end else {
                continue;
            };
            if t.block.0 as usize == header && t.args[of_list] == result {
                t.args.swap(of_list, of_value);
                changed += 1;
            }
        }
        assert_eq!(changed, 1, "{f}");
        assert_eq!(passed(&f, result), [value], "{f}");
        assert!(dead_after(&f, &liveness(&f), value, (bi, k)), "{f}");
        assert!(kept_apart(&f, result, value), "{f}");
        let a = assign(&f);
        assert_ne!(slot(&a, result), slot(&a, value), "{f}");
        assert_eq!(slot(&a, result), slot(&a, list), "{f}");
    }

    /// Checks, with sets of its own and not the rows of `apart`, that at every position
    /// of `f` no two live owned values have one slot: after each instruction, counting
    /// the value it defines whether or not anything reads it, and at the start of each
    /// block, counting its parameters; and that no instruction's result has the slot of
    /// one of its operands but the one it changes in place. Returns the owned values and
    /// the slots.
    fn check_slots(f: &Func) -> (usize, u32) {
        use std::collections::{HashMap, HashSet};
        let a = assign(f);
        let live = liveness(f);
        let owned = |v: Val| matches!(a.locs[v.0 as usize], Some(Loc::Owned(_)));
        let distinct = |set: &HashSet<Val>, at: &str| {
            let mut held: HashMap<u32, Val> = HashMap::new();
            for &v in set {
                if let Some(other) = held.insert(slot(&a, v), v) {
                    panic!(
                        "{v} and {other} are live {at} in one slot:\n{f}\n{:?}",
                        a.locs
                    );
                }
            }
        };
        for (bi, b) in f.blocks.iter().enumerate() {
            let mut now: HashSet<Val> = live.live_out[bi].iter().filter(|&v| owned(v)).collect();
            b.end.each_operand(|v, _| {
                if owned(v) {
                    now.insert(v);
                }
            });
            distinct(&now, &format!("at the end of b{bi}"));
            for (k, inst) in b.insts.iter().enumerate().rev() {
                if let Some(d) = inst.dst.filter(|&d| owned(d)) {
                    now.insert(d);
                    distinct(&now, &format!("after instruction {k} of b{bi}"));
                    now.remove(&d);
                    let same = in_place(&inst.op);
                    inst.op.each_operand(|v, _| {
                        let shares = owned(v) && slot(&a, v) == slot(&a, d);
                        assert!(
                            !shares || Some(v) == same,
                            "{d} has the slot of its operand {v}:\n{f}\n{:?}",
                            a.locs
                        );
                    });
                }
                inst.op.each_operand(|v, _| {
                    if owned(v) {
                        now.insert(v);
                    }
                });
                distinct(&now, &format!("before instruction {k} of b{bi}"));
            }
            now.extend(b.params.iter().copied().filter(|&p| owned(p)));
            if bi == 0 {
                now.extend(f.params.iter().copied().filter(|&p| owned(p)));
            }
            distinct(&now, &format!("at the start of b{bi}"));
        }
        let values = (0..f.kinds.len()).filter(|&i| owned(Val(i as u32))).count();
        (values, a.owned)
    }

    #[test]
    fn no_two_owned_values_live_at_one_position_share_a_slot_in_any_function() {
        // Every function and function value of the benchmarks, the examples, and the
        // prelude, which each workspace holds.
        let root = env!("CARGO_MANIFEST_DIR");
        let mut programs: Vec<Vec<(String, String)>> = Vec::new();
        let read = |path: &std::path::Path| {
            let name = path.to_string_lossy().into_owned();
            (name, std::fs::read_to_string(path).unwrap())
        };
        for dir in ["bench/lang/rift", "examples"] {
            let mut paths: Vec<_> = std::fs::read_dir(format!("{root}/{dir}"))
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            paths.sort();
            for path in paths {
                if path.is_dir() {
                    let mut files: Vec<_> = std::fs::read_dir(&path)
                        .unwrap()
                        .map(|e| e.unwrap().path())
                        .filter(|p| p.extension().is_some_and(|e| e == "rift"))
                        .map(|p| read(&p))
                        .collect();
                    files.sort();
                    programs.push(files);
                } else if path.extension().is_some_and(|e| e == "rift") {
                    programs.push(vec![read(&path)]);
                }
            }
        }
        assert!(programs.len() > 10);
        // The longest functions of the repository, whose groups share slots.
        let mut ui: Vec<_> = std::fs::read_dir(format!("{root}/packages/rift-ui"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "rift"))
            .map(|p| read(&p))
            .collect();
        ui.sort();
        programs.push(ui);
        let mut most = 0;
        let (mut functions, mut values, mut slots) = (0, 0, 0);
        for files in programs {
            let (ws, _) = Workspace::build(files, 1);
            for id in 0..ws.headers.len() as crate::check::SymbolId {
                let Ok(f) = ws.typed(id) else { continue };
                for f in std::iter::once(f).chain(&f.lambdas) {
                    let (v, s) = check_slots(f);
                    functions += 1;
                    most = most.max(v);
                    values += v;
                    slots += s as usize;
                }
            }
        }
        // The rules do share slots in these programs.
        assert!(
            functions > 300 && slots < values && most > 500,
            "{functions} {values} {slots} {most}"
        );
    }

    /// A function of `arms` cases, each of which makes a list of lists that no jump passes on.
    fn many_cases(arms: usize) -> String {
        let mut text = String::from("module t\n\nfunction f(n: I64) -> I64 {\n  var total = 0\n");
        for i in 0..arms {
            text += &format!("  if n > {i} {{ total += list_length([[n, {i}], [{i}]]) }}\n");
        }
        text + "  return total\n}\n"
    }

    #[test]
    fn values_of_a_long_function_that_are_never_live_at_once_share_slots() {
        let slots = |arms: usize, with_loop: bool| {
            let mut text = many_cases(arms);
            if with_loop {
                let count = "  while total > 9 {\n    total = total - 9\n  }\n  return total\n}\n";
                text = text.replace("  return total\n}\n", count);
            }
            let (ws, _) = Workspace::build(vec![("t.rift".into(), text)], 1);
            check_slots(ws.typed(ws.lookup("t", "f").unwrap()).unwrap())
        };
        // Each case has at least three values. With few of them in a function with a loop,
        // each keeps a slot.
        let (values, few) = slots(10, true);
        assert!((30..=FEW_SLOTS).contains(&values), "{values}");
        assert_eq!(few as usize, values);
        for (arms, with_loop) in [(10, false), (500, false), (500, true)] {
            let (values, shared) = slots(arms, with_loop);
            assert!(values >= 3 * arms && shared <= 4, "{values} {shared}");
        }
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

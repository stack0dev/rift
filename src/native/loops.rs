//! Number loops: finding them in a chunk, the kind of each slot they use, and their
//! arm64 code.
//!
//! A number loop is the code from the target of an unconditional backward `Jump` to
//! that `Jump`, when every instruction in it is a typed number instruction or a jump.
//! A jump to a target inside the range stays in native code; a jump out of it exits.

use std::collections::{BTreeMap, HashMap};

use super::arm64::{Asm, D, Label, X};
use super::mem::{ExecMem, LoopFn};
use super::num::{self, F2, Operands, const_kind};
use super::{Exit, Kind, Slot};
use crate::compile::{Arith, Op, Src};
use crate::value::Value;

/// The most slots one loop uses: a slot's offset must fit in a load instruction.
const MAX_SLOTS: usize = 4096;

/// One compiled loop.
pub struct Loop {
    start: u32,
    /// The slots the loop uses, in the order of the slot array it takes.
    pub slots: Box<[Slot]>,
    entry: LoopFn,
}

impl Loop {
    /// Runs the loop on `slots`, which holds one word per entry of `self.slots`.
    /// `budget` is how many more steps the run may count.
    pub fn run(&self, slots: &mut [u64], budget: u64) -> Exit {
        assert_eq!(slots.len(), self.slots.len(), "one word per slot");
        // SAFETY: `entry` points into the `ExecMem` of the `Loops` that owns this loop,
        // which outlives the borrow of `self`. `compile` generated the code for exactly
        // `self.slots.len()` slots: it reads and writes only `slots[0..len]`, keeps `sp`
        // 16-byte aligned, restores every callee-saved register it uses, calls nothing,
        // and returns an `Exit` in `x0` and `x1`.
        unsafe { (self.entry)(slots.as_mut_ptr(), budget) }
    }
}

/// The native loops of one chunk, in one mapping of executable memory.
pub struct Loops {
    /// Sorted by `start`.
    loops: Vec<Loop>,
    /// Holds the code that `loops` point into. `None` when there are no loops.
    _mem: Option<ExecMem>,
}

impl std::fmt::Debug for Loops {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let starts: Vec<u32> = self.loops.iter().map(|l| l.start).collect();
        f.debug_struct("Loops").field("starts", &starts).finish()
    }
}

impl Loops {
    /// Finds and compiles the number loops of a chunk. A loop that does not qualify,
    /// or that gets no executable memory, is left to the interpreter.
    pub fn build(code: &[Op], consts: &[Value]) -> Loops {
        let mut words = Vec::new();
        let mut found = Vec::new();
        for end in loop_ends(code, consts) {
            let start = backward_target(&code[end], end).expect("a loop ends with a jump back");
            if let Some((slots, code)) = compile(code, consts, start, end) {
                found.push((start, slots, words.len()));
                words.extend(code);
            }
        }
        let Some(mem) = ExecMem::new(&words) else {
            return Loops {
                loops: Vec::new(),
                _mem: None,
            };
        };
        let loops = found
            .into_iter()
            .map(|(start, slots, at)| Loop {
                start: start as u32,
                slots,
                entry: mem.entry(at),
            })
            .collect();
        Loops {
            loops,
            _mem: Some(mem),
        }
    }

    /// The loop that starts at instruction `start`.
    #[inline]
    pub fn at(&self, start: usize) -> Option<&Loop> {
        if self.loops.is_empty() {
            return None;
        }
        self.loops
            .binary_search_by_key(&start, |l| l.start as usize)
            .ok()
            .map(|i| &self.loops[i])
    }
}

/// The target of `op` at position `at` when it is an unconditional backward jump.
fn backward_target(op: &Op, at: usize) -> Option<usize> {
    match *op {
        Op::Jump(t) | Op::JumpNative(t) if (t as usize) <= at => Some(t as usize),
        _ => None,
    }
}

/// The position of the jump that closes each number loop of a chunk: for each loop
/// start, the furthest backward jump to it whose range qualifies. This needs no
/// executable memory; the compiler uses it to mark the jumps with `Op::JumpNative`.
pub fn loop_ends(code: &[Op], consts: &[Value]) -> Vec<usize> {
    let mut ends: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (j, op) in code.iter().enumerate() {
        if let Some(t) = backward_target(op, j) {
            ends.entry(t).or_default().push(j);
        }
    }
    ends.into_iter()
        .filter_map(|(start, js)| {
            js.into_iter().rev().find(|&end| {
                slot_kinds(&code[start..=end], consts).is_some_and(|k| k.len() <= MAX_SLOTS)
            })
        })
        .collect()
}

/// Gives local `slot` the kind `kind`. False when it already has the other kind.
fn fix_slot(kinds: &mut BTreeMap<u32, Kind>, slot: u16, kind: Kind) -> bool {
    *kinds.entry(slot as u32).or_insert(kind) == kind
}

/// Gives operand `s` the kind `kind`. False when it has the other kind, or is a
/// constant that is not a number of that kind.
fn fix(kinds: &mut BTreeMap<u32, Kind>, consts: &[Value], s: Src, kind: Kind) -> bool {
    if s.is_const() {
        consts.get(s.index()).and_then(const_kind) == Some(kind)
    } else {
        fix_slot(kinds, s.index() as u16, kind)
    }
}

/// The kind of every slot `ops` use, or `None` when an instruction is not a number
/// instruction, a slot's kind cannot be found, or a slot is used as both kinds.
fn slot_kinds(ops: &[Op], consts: &[Value]) -> Option<BTreeMap<u32, Kind>> {
    let (kinds, moves) = found_kinds(ops, consts)?;
    for &(dst, src) in &moves {
        if !kinds.contains_key(&dst)
            || (!src.is_const() && !kinds.contains_key(&(src.index() as u32)))
        {
            return None;
        }
    }
    Some(kinds)
}

/// The kind of the number that each `MoveNum` of a whole chunk copies, by instruction:
/// the analysis of `slot_kinds` run over the chunk's number instructions. `None` for
/// every other instruction, for a move whose kind is not found, and for every move when
/// a slot is used as both kinds.
pub fn move_kinds(code: &[Op], consts: &[Value]) -> Vec<Option<Kind>> {
    let numbers: Vec<Op> = code
        .iter()
        .copied()
        .filter(|op| match *op {
            Op::F64Bin { op, .. } => op != Arith::Rem,
            Op::I64Bin { .. }
            | Op::I64Neg { .. }
            | Op::F64Neg { .. }
            | Op::MoveNum { .. }
            | Op::JumpUnlessI64L { .. }
            | Op::JumpUnlessF64L { .. } => true,
            _ => false,
        })
        .collect();
    let kinds = found_kinds(&numbers, consts).map(|(kinds, _)| kinds);
    code.iter()
        .map(|op| match (*op, &kinds) {
            // A move's source has the kind of its destination when either has one.
            (Op::MoveNum { src, .. }, Some(_)) if src.is_const() => {
                consts.get(src.index()).and_then(const_kind)
            }
            (Op::MoveNum { src, .. }, Some(kinds)) => kinds.get(&(src.index() as u32)).copied(),
            _ => None,
        })
        .collect()
}

/// The kinds that the instructions of `ops` give the slots they use, and the moves among
/// them. `None` when an instruction is not a number instruction or a jump, or a slot is
/// used as both kinds. A slot that only moves use can be left without a kind.
fn found_kinds(ops: &[Op], consts: &[Value]) -> Option<FoundKinds> {
    use Kind::{F64, I64};
    let mut kinds = BTreeMap::new();
    let mut moves = Vec::new();
    for op in ops {
        let k = &mut kinds;
        let ok = match *op {
            Op::I64Bin { dst, a, b, .. } => {
                fix_slot(k, dst, I64) && fix(k, consts, a, I64) && fix(k, consts, b, I64)
            }
            // No single instruction computes an `F64` remainder.
            Op::F64Bin { op: Arith::Rem, .. } => false,
            Op::F64Bin { dst, a, b, .. } => {
                fix_slot(k, dst, F64) && fix(k, consts, a, F64) && fix(k, consts, b, F64)
            }
            Op::I64Neg { dst, a } => fix_slot(k, dst, I64) && fix(k, consts, a, I64),
            Op::F64Neg { dst, a } => fix_slot(k, dst, F64) && fix(k, consts, a, F64),
            Op::JumpUnlessI64L { a, b, .. } => fix(k, consts, a, I64) && fix(k, consts, b, I64),
            Op::JumpUnlessF64L { a, b, .. } => fix(k, consts, a, F64) && fix(k, consts, b, F64),
            Op::MoveNum { dst, src } => {
                moves.push((dst as u32, src));
                true
            }
            Op::Jump(_) | Op::JumpNative(_) => true,
            _ => false,
        };
        if !ok {
            return None;
        }
    }
    // A move copies a number, so its source and destination have the same kind.
    loop {
        let mut changed = false;
        for &(dst, src) in &moves {
            let from = if src.is_const() {
                Some(const_kind(consts.get(src.index())?)?)
            } else {
                kinds.get(&(src.index() as u32)).copied()
            };
            match (from, kinds.get(&dst).copied()) {
                (Some(s), Some(d)) if s != d => return None,
                (Some(s), None) => {
                    kinds.insert(dst, s);
                    changed = true;
                }
                (None, Some(d)) => {
                    kinds.insert(src.index() as u32, d);
                    changed = true;
                }
                _ => {}
            }
        }
        if !changed {
            break;
        }
    }
    Some((kinds, moves))
}

/// The kind of each slot, and each move's destination and source.
type FoundKinds = (BTreeMap<u32, Kind>, Vec<(u32, Src)>);

/// The slots `ops` write.
fn written(ops: &[Op]) -> Vec<u32> {
    ops.iter()
        .filter_map(|op| match *op {
            Op::I64Bin { dst, .. }
            | Op::F64Bin { dst, .. }
            | Op::I64Neg { dst, .. }
            | Op::F64Neg { dst, .. }
            | Op::MoveNum { dst, .. } => Some(dst as u32),
            _ => None,
        })
        .collect()
}

/// Compiles the range `start..=end` of `code`, whose last instruction is a backward
/// `Jump` to `start`. Returns the slots in the order of the slot array, and the code.
fn compile(
    code: &[Op],
    consts: &[Value],
    start: usize,
    end: usize,
) -> Option<(Box<[Slot]>, Vec<u32>)> {
    let ops = &code[start..=end];
    let kinds = slot_kinds(ops, consts)?;
    if kinds.len() > MAX_SLOTS {
        return None;
    }
    let written = written(ops);
    let slots: Box<[Slot]> = kinds
        .iter()
        .map(|(&slot, &kind)| Slot {
            slot,
            kind,
            written: written.contains(&slot),
        })
        .collect();
    let index = slots
        .iter()
        .enumerate()
        .map(|(i, s)| (s.slot, i as u32))
        .collect();
    let (xregs, dregs) = assign_registers(ops, start, &slots);
    let mut g = Gen {
        a: Asm::new(),
        consts,
        slots: &slots,
        index,
        xregs,
        dregs,
        start,
        end,
        labels: Vec::new(),
        exits: BTreeMap::new(),
    };
    g.labels = (start..=end).map(|_| g.a.label()).collect();
    g.body(ops);
    let code = g.finish()?;
    Some((slots, code))
}

/// The local slots instruction `op` reads or writes.
fn slots_of(op: &Op) -> Vec<u32> {
    let local = |s: Src| (!s.is_const()).then_some(s.index() as u32);
    match *op {
        Op::I64Bin { dst, a, b, .. } | Op::F64Bin { dst, a, b, .. } => {
            [Some(dst as u32), local(a), local(b)]
                .into_iter()
                .flatten()
                .collect()
        }
        Op::I64Neg { dst, a } | Op::F64Neg { dst, a } | Op::MoveNum { dst, src: a } => {
            [Some(dst as u32), local(a)].into_iter().flatten().collect()
        }
        Op::JumpUnlessI64L { a, b, .. } | Op::JumpUnlessF64L { a, b, .. } => {
            [local(a), local(b)].into_iter().flatten().collect()
        }
        _ => Vec::new(),
    }
}

/// Picks the slots that live in registers for the whole loop: the most used `I64`
/// slots in `SLOT_X` and the most used `F64` slots in `SLOT_D`. A use inside a nested
/// loop counts more than a use outside it.
fn assign_registers(
    ops: &[Op],
    start: usize,
    slots: &[Slot],
) -> (HashMap<u32, X>, HashMap<u32, D>) {
    // How many loops inside the range hold each instruction.
    let mut depth = vec![0u32; ops.len()];
    for (j, op) in ops.iter().enumerate() {
        if let Op::Jump(t) | Op::JumpNative(t) = *op
            && (t as usize) >= start
            && (t as usize) - start < j
        {
            for d in &mut depth[(t as usize) - start..=j] {
                *d += 1;
            }
        }
    }
    let mut uses: HashMap<u32, u64> = HashMap::new();
    for (op, &d) in ops.iter().zip(&depth) {
        let weight = 1u64 << (3 * d.min(10));
        for slot in slots_of(op) {
            *uses.entry(slot).or_default() += weight;
        }
    }
    let ranked = |kind: Kind| {
        let mut of_kind: Vec<u32> = slots
            .iter()
            .filter(|s| s.kind == kind)
            .map(|s| s.slot)
            .collect();
        of_kind.sort_by_key(|s| (std::cmp::Reverse(uses.get(s).copied().unwrap_or(0)), *s));
        of_kind
    };
    let xregs = ranked(Kind::I64).into_iter().zip(SLOT_X).collect();
    let dregs = ranked(Kind::F64).into_iter().zip(SLOT_D).collect();
    (xregs, dregs)
}

// Registers. The slots in registers use callee-saved registers, which the code saves
// at entry and restores at exit; everything else uses registers a call may change. The
// instructions also use the registers of `num.rs`.
/// The slot array.
const BASE: X = X(9);
/// The steps the code may still count.
const BUDGET: X = X(10);
/// The budget at entry; the steps used are this minus `BUDGET`.
const START_BUDGET: X = X(11);
/// The registers that hold `I64` slots.
const SLOT_X: [X; 8] = [X(19), X(20), X(21), X(22), X(23), X(24), X(25), X(26)];
/// The registers that hold `F64` slots.
const SLOT_D: [D; 8] = [D(8), D(9), D(10), D(11), D(12), D(13), D(14), D(15)];

struct Gen<'a> {
    a: Asm,
    consts: &'a [Value],
    slots: &'a [Slot],
    /// Each slot's position in the slot array.
    index: HashMap<u32, u32>,
    /// The `I64` slots that live in registers.
    xregs: HashMap<u32, X>,
    /// The `F64` slots that live in registers.
    dregs: HashMap<u32, D>,
    start: usize,
    end: usize,
    /// The label of each instruction in the range.
    labels: Vec<Label>,
    /// The exit for each `pc` the code can stop at.
    exits: BTreeMap<usize, Label>,
}

/// The slots of a number loop are in registers or in its slot array.
impl Operands for Gen<'_> {
    fn asm(&mut self) -> &mut Asm {
        &mut self.a
    }

    fn consts(&self) -> &[Value] {
        self.consts
    }

    fn x_local(&mut self, slot: u16, scratch: X) -> X {
        if let Some(&r) = self.xregs.get(&(slot as u32)) {
            return r;
        }
        let i = self.at(slot);
        self.a.ldr_x(scratch, BASE, i);
        scratch
    }

    fn d_local(&mut self, slot: u16, scratch: D) -> D {
        if let Some(&r) = self.dregs.get(&(slot as u32)) {
            return r;
        }
        let i = self.at(slot);
        self.a.ldr_d(scratch, BASE, i);
        scratch
    }

    fn put_x(&mut self, dst: u16, r: X) {
        match self.xregs.get(&(dst as u32)) {
            Some(&own) if own == r => {}
            Some(&own) => self.a.mov(own, r),
            None => {
                let i = self.at(dst);
                self.a.str_x(r, BASE, i);
            }
        }
    }

    fn put_d(&mut self, dst: u16, r: D) {
        match self.dregs.get(&(dst as u32)) {
            Some(&own) if own == r => {}
            Some(&own) => self.a.fmov(own, r),
            None => {
                let i = self.at(dst);
                self.a.str_d(r, BASE, i);
            }
        }
    }

    fn result_d(&self, dst: u16) -> D {
        self.dregs.get(&(dst as u32)).copied().unwrap_or(F2)
    }
}

impl Gen<'_> {
    /// The exit that stops with `pc` as the next instruction.
    fn exit(&mut self, pc: usize) -> Label {
        if let Some(&l) = self.exits.get(&pc) {
            return l;
        }
        let l = self.a.label();
        self.exits.insert(pc, l);
        l
    }

    /// Where a jump to `t` goes: the instruction inside the range, or an exit.
    fn target(&mut self, t: usize) -> Label {
        if (self.start..=self.end).contains(&t) {
            self.labels[t - self.start]
        } else {
            self.exit(t)
        }
    }

    /// The position of local `slot` in the slot array.
    fn at(&self, slot: u16) -> u32 {
        self.index[&(slot as u32)]
    }

    fn kind(&self, slot: u16) -> Kind {
        self.slots[self.at(slot) as usize].kind
    }

    /// How many register pairs the entry saves, for `I64` and for `F64` slots.
    fn saved_pairs(&self) -> (u8, u8) {
        (
            self.xregs.len().div_ceil(2) as u8,
            self.dregs.len().div_ceil(2) as u8,
        )
    }

    fn body(&mut self, ops: &[Op]) {
        let (xpairs, dpairs) = self.saved_pairs();
        for p in 0..xpairs {
            self.a.push_x(X(19 + 2 * p), X(20 + 2 * p));
        }
        for p in 0..dpairs {
            self.a.push_d(D(8 + 2 * p), D(9 + 2 * p));
        }
        self.a.mov(BASE, X(0));
        self.a.mov(BUDGET, X(1));
        self.a.mov(START_BUDGET, X(1));
        let mut held: Vec<(u32, X)> = self.xregs.iter().map(|(&s, &r)| (s, r)).collect();
        held.sort_by_key(|&(s, _)| s);
        for (slot, r) in held {
            let i = self.index[&slot];
            self.a.ldr_x(r, BASE, i);
        }
        let mut held: Vec<(u32, D)> = self.dregs.iter().map(|(&s, &r)| (s, r)).collect();
        held.sort_by_key(|&(s, _)| s);
        for (slot, r) in held {
            let i = self.index[&slot];
            self.a.ldr_d(r, BASE, i);
        }
        for (i, &op) in ops.iter().enumerate() {
            let k = self.start + i;
            let here = self.labels[i];
            self.a.bind(here);
            self.op(k, op);
        }
    }

    /// The code for instruction `k`. An instruction that would stop the program exits
    /// at `k`, with nothing written, so the interpreter runs it.
    fn op(&mut self, k: usize, op: Op) {
        match op {
            Op::I64Bin { op, dst, a, b } => {
                let fail = self.exit(k);
                num::i64_bin(self, op, dst, a, b, fail);
            }
            Op::F64Bin { op, dst, a, b } => num::f64_bin(self, op, dst, a, b),
            Op::I64Neg { dst, a } => {
                let fail = self.exit(k);
                num::i64_neg(self, dst, a, fail);
            }
            Op::F64Neg { dst, a } => num::f64_neg(self, dst, a),
            Op::MoveNum { dst, src } => num::move_num(self, self.kind(dst), dst, src),
            Op::JumpUnlessI64L { rel, a, b, target } => {
                let to = self.target(target as usize);
                num::jump_unless_i64(self, rel, a, b, to);
            }
            Op::JumpUnlessF64L { rel, a, b, target } => {
                let to = self.target(target as usize);
                num::jump_unless_f64(self, rel, a, b, to);
            }
            // A nested loop's closing jump is a backward jump like any other here.
            Op::Jump(t) | Op::JumpNative(t) => self.jump(k, t as usize),
            other => unreachable!("{other:?} is not in a number loop; `slot_kinds` checks"),
        }
    }

    /// An unconditional jump at `k` to `t`. A backward jump counts a step, as in the
    /// interpreter, and exits at `k` when the budget is spent, so the interpreter
    /// counts that step and stops the program.
    fn jump(&mut self, k: usize, t: usize) {
        let backward = t <= k;
        let inside = (self.start..=self.end).contains(&t);
        match (backward, inside) {
            (true, true) => {
                let spent = self.exit(k);
                self.a.cbz(BUDGET, spent);
                self.a.subs_imm(BUDGET, BUDGET, 1);
                let to = self.labels[t - self.start];
                self.a.b(to);
            }
            // The interpreter runs a backward jump out of the range, so it counts the
            // step.
            (true, false) => {
                let to = self.exit(k);
                self.a.b(to);
            }
            (false, _) => {
                let to = self.target(t);
                self.a.b(to);
            }
        }
    }

    /// Writes each exit: `x0` is the `pc`, `x1` the steps used.
    fn finish(mut self) -> Option<Vec<u32>> {
        let common = self.a.label();
        for (pc, label) in std::mem::take(&mut self.exits) {
            self.a.bind(label);
            self.a.mov_imm(X(0), pc as u64);
            self.a.b(common);
        }
        self.a.bind(common);
        // The slot array gets the value of each written slot that lives in a register.
        let mut back: Vec<(u32, u32)> = self
            .slots
            .iter()
            .filter(|s| s.written)
            .map(|s| (s.slot, self.index[&s.slot]))
            .collect();
        back.sort();
        for (slot, i) in back {
            if let Some(&r) = self.xregs.get(&slot) {
                self.a.str_x(r, BASE, i);
            } else if let Some(&r) = self.dregs.get(&slot) {
                self.a.str_d(r, BASE, i);
            }
        }
        self.a.subs(X(1), START_BUDGET, BUDGET);
        let (xpairs, dpairs) = self.saved_pairs();
        for p in (0..dpairs).rev() {
            self.a.pop_d(D(8 + 2 * p), D(9 + 2 * p));
        }
        for p in (0..xpairs).rev() {
            self.a.pop_x(X(19 + 2 * p), X(20 + 2 * p));
        }
        self.a.ret();
        self.a.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::Rel;

    fn int(i: i64) -> Value {
        Value::Int(i)
    }

    #[test]
    fn a_move_gives_its_destination_the_kind_of_its_source() {
        let consts = [int(0), Value::F64(1.0)];
        let ops = [
            Op::MoveNum {
                dst: 0,
                src: Src::constant(1),
            },
            Op::MoveNum {
                dst: 1,
                src: Src::local(0),
            },
            Op::Jump(0),
        ];
        let kinds = slot_kinds(&ops, &consts).unwrap();
        assert_eq!(kinds[&0], Kind::F64);
        assert_eq!(kinds[&1], Kind::F64);
    }

    #[test]
    fn a_slot_used_as_both_kinds_is_not_compiled() {
        let consts = [int(1), Value::F64(1.0)];
        let ops = [
            Op::I64Bin {
                op: Arith::Add,
                dst: 0,
                a: Src::local(0),
                b: Src::constant(0),
            },
            Op::F64Neg {
                dst: 0,
                a: Src::constant(1),
            },
            Op::Jump(0),
        ];
        assert!(slot_kinds(&ops, &consts).is_none());
    }

    #[test]
    fn a_slot_whose_kind_is_unknown_is_not_compiled() {
        let ops = [
            Op::MoveNum {
                dst: 0,
                src: Src::local(1),
            },
            Op::Jump(0),
        ];
        assert!(slot_kinds(&ops, &[]).is_none());
    }

    #[test]
    fn an_f64_remainder_or_another_instruction_is_not_compiled() {
        let consts = [Value::F64(1.0)];
        let rem = Op::F64Bin {
            op: Arith::Rem,
            dst: 0,
            a: Src::local(0),
            b: Src::constant(0),
        };
        assert!(slot_kinds(&[rem, Op::Jump(0)], &consts).is_none());
        assert!(slot_kinds(&[Op::Load(0), Op::Jump(0)], &consts).is_none());
    }

    #[test]
    fn a_chunk_without_a_number_loop_has_no_loops() {
        let loops = Loops::build(&[Op::Unit, Op::Return], &[]);
        assert!(loops.at(0).is_none());
        assert!(loops._mem.is_none());
    }

    /// `x = x + 3` until `x >= 30`, compiled and run on a slot array.
    #[test]
    fn a_compiled_loop_runs_until_its_condition_fails() {
        let consts = [int(30), int(3)];
        let code = [
            Op::JumpUnlessI64L {
                rel: Rel::Lt,
                a: Src::local(0),
                b: Src::constant(0),
                target: 3,
            },
            Op::I64Bin {
                op: Arith::Add,
                dst: 0,
                a: Src::local(0),
                b: Src::constant(1),
            },
            Op::Jump(0),
            Op::Return,
        ];
        let loops = Loops::build(&code, &consts);
        let l = loops.at(0).expect("the loop compiles");
        assert_eq!(
            &*l.slots,
            &[Slot {
                slot: 0,
                kind: Kind::I64,
                written: true
            }]
        );
        let mut slots = [3];
        assert_eq!(l.run(&mut slots, 100), Exit { pc: 3, steps: 9 });
        assert_eq!(slots, [30]);
        // With a budget of 4 it stops at the jump with the budget spent.
        let mut slots = [3];
        assert_eq!(l.run(&mut slots, 4), Exit { pc: 2, steps: 4 });
        assert_eq!(slots, [18]);
    }
}

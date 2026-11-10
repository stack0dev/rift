//! Number loops: finding them in a chunk, the kind of each slot they use, and their
//! arm64 code.
//!
//! A number loop is the code from the target of an unconditional backward `Jump` to
//! that `Jump`, when every instruction in it is a typed number instruction or a jump.
//! A jump to a target inside the range stays in native code; a jump out of it exits.

use std::collections::{BTreeMap, HashMap};

use super::arm64::{Asm, Cond, D, Label, X, XZR};
use super::mem::{ExecMem, LoopFn};
use super::{Exit, Kind, Slot};
use crate::compile::{Arith, Op, Rel, Src};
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
        // Each loop start, with the backward jumps to it.
        let mut ends: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (j, op) in code.iter().enumerate() {
            if let Op::Jump(t) = *op
                && (t as usize) <= j
            {
                ends.entry(t as usize).or_default().push(j);
            }
        }
        let mut words = Vec::new();
        let mut found = Vec::new();
        for (start, js) in ends {
            // The longest range that qualifies.
            for &end in js.iter().rev() {
                if let Some((slots, code)) = compile(code, consts, start, end) {
                    found.push((start, slots, words.len()));
                    words.extend(code);
                    break;
                }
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

fn const_kind(v: &Value) -> Option<Kind> {
    match v {
        Value::Int(_) => Some(Kind::I64),
        Value::F64(_) => Some(Kind::F64),
        _ => None,
    }
}

/// The 64 bits of a number constant.
fn const_bits(v: &Value) -> u64 {
    match v {
        Value::Int(i) => *i as u64,
        Value::F64(f) => f.to_bits(),
        other => unreachable!("{other:?} is not a number; `slot_kinds` checks constants"),
    }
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
            Op::Jump(_) => true,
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
    for &(dst, src) in &moves {
        if !kinds.contains_key(&dst)
            || (!src.is_const() && !kinds.contains_key(&(src.index() as u32)))
        {
            return None;
        }
    }
    Some(kinds)
}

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
    let mut g = Gen {
        a: Asm::new(),
        consts,
        index,
        start,
        end,
        labels: Vec::new(),
        exits: BTreeMap::new(),
    };
    g.labels = (start..=end).map(|_| g.a.label()).collect();
    g.body(ops);
    Some((slots, g.finish()?))
}

// Registers. The code calls nothing, so it uses only registers a call may change.
/// The slot array.
const BASE: X = X(9);
/// The steps the code may still count.
const BUDGET: X = X(10);
/// The budget at entry; the steps used are this minus `BUDGET`.
const START_BUDGET: X = X(11);
const T0: X = X(12);
const T1: X = X(13);
const T2: X = X(14);
/// Builds `F64` constants.
const T3: X = X(15);
const F0: D = D(0);
const F1: D = D(1);
const F2: D = D(2);

struct Gen<'a> {
    a: Asm,
    consts: &'a [Value],
    /// Each slot's position in the slot array.
    index: HashMap<u32, u32>,
    start: usize,
    end: usize,
    /// The label of each instruction in the range.
    labels: Vec<Label>,
    /// The exit for each `pc` the code can stop at.
    exits: BTreeMap<usize, Label>,
}

/// The branch condition for "jump unless `a rel b`" after `cmp a, b`.
fn unless_i64(rel: Rel) -> Cond {
    match rel {
        Rel::Lt => Cond::Ge,
        Rel::Le => Cond::Gt,
        Rel::Gt => Cond::Le,
        Rel::Ge => Cond::Lt,
        Rel::Eq => Cond::Ne,
        Rel::Ne => Cond::Eq,
    }
}

/// The branch condition for "jump unless `a rel b`" after `fcmp a, b`. Each one is
/// taken when the operands are unordered, except for `Ne`, so a comparison with NaN is
/// false except `Ne`.
fn unless_f64(rel: Rel) -> Cond {
    match rel {
        Rel::Lt => Cond::Pl,
        Rel::Le => Cond::Hi,
        Rel::Gt => Cond::Le,
        Rel::Ge => Cond::Lt,
        Rel::Eq => Cond::Ne,
        Rel::Ne => Cond::Eq,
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

    fn at(&self, slot: u16) -> u32 {
        self.index[&(slot as u32)]
    }

    /// The value of `s` when it is an `I64` constant.
    fn const_int(&self, s: Src) -> Option<i64> {
        if !s.is_const() {
            return None;
        }
        match self.consts[s.index()] {
            Value::Int(i) => Some(i),
            _ => None,
        }
    }

    fn load_x(&mut self, s: Src, r: X) {
        if s.is_const() {
            self.a.mov_imm(r, const_bits(&self.consts[s.index()]));
        } else {
            let i = self.at(s.index() as u16);
            self.a.ldr_x(r, BASE, i);
        }
    }

    fn load_d(&mut self, s: Src, r: D) {
        if s.is_const() {
            self.a.mov_imm(T3, const_bits(&self.consts[s.index()]));
            self.a.fmov_from_x(r, T3);
        } else {
            let i = self.at(s.index() as u16);
            self.a.ldr_d(r, BASE, i);
        }
    }

    fn store_x(&mut self, dst: u16, r: X) {
        let i = self.at(dst);
        self.a.str_x(r, BASE, i);
    }

    fn store_d(&mut self, dst: u16, r: D) {
        let i = self.at(dst);
        self.a.str_d(r, BASE, i);
    }

    fn body(&mut self, ops: &[Op]) {
        self.a.mov(BASE, X(0));
        self.a.mov(BUDGET, X(1));
        self.a.mov(START_BUDGET, X(1));
        for (i, &op) in ops.iter().enumerate() {
            let k = self.start + i;
            let here = self.labels[i];
            self.a.bind(here);
            self.op(k, op);
        }
    }

    /// The code for instruction `k`.
    fn op(&mut self, k: usize, op: Op) {
        match op {
            Op::I64Bin { op, dst, a, b } => self.i64_bin(k, op, dst, a, b),
            Op::F64Bin { op, dst, a, b } => {
                self.load_d(a, F0);
                self.load_d(b, F1);
                match op {
                    Arith::Add => self.a.fadd(F2, F0, F1),
                    Arith::Sub => self.a.fsub(F2, F0, F1),
                    Arith::Mul => self.a.fmul(F2, F0, F1),
                    Arith::Div => self.a.fdiv(F2, F0, F1),
                    Arith::Rem => unreachable!("`slot_kinds` rejects an F64 remainder"),
                }
                self.store_d(dst, F2);
            }
            Op::I64Neg { dst, a } => {
                let fail = self.exit(k);
                self.load_x(a, T0);
                self.a.negs(T2, T0);
                self.a.b_cond(Cond::Vs, fail);
                self.store_x(dst, T2);
            }
            Op::F64Neg { dst, a } => {
                self.load_d(a, F0);
                self.a.fneg(F2, F0);
                self.store_d(dst, F2);
            }
            Op::MoveNum { dst, src } => {
                self.load_x(src, T0);
                self.store_x(dst, T0);
            }
            Op::JumpUnlessI64L { rel, a, b, target } => {
                self.load_x(a, T0);
                self.load_x(b, T1);
                self.a.cmp(T0, T1);
                let to = self.target(target as usize);
                self.a.b_cond(unless_i64(rel), to);
            }
            Op::JumpUnlessF64L { rel, a, b, target } => {
                self.load_d(a, F0);
                self.load_d(b, F1);
                self.a.fcmp(F0, F1);
                let to = self.target(target as usize);
                self.a.b_cond(unless_f64(rel), to);
            }
            Op::Jump(t) => self.jump(k, t as usize),
            other => unreachable!("{other:?} is not in a number loop; `slot_kinds` checks"),
        }
    }

    /// `dst = a op b` on `I64`. Exits at `k`, with nothing written, where the
    /// interpreter would stop the program.
    fn i64_bin(&mut self, k: usize, op: Arith, dst: u16, a: Src, b: Src) {
        let fail = self.exit(k);
        self.load_x(a, T0);
        self.load_x(b, T1);
        match op {
            Arith::Add => {
                self.a.adds(T2, T0, T1);
                self.a.b_cond(Cond::Vs, fail);
            }
            Arith::Sub => {
                self.a.subs(T2, T0, T1);
                self.a.b_cond(Cond::Vs, fail);
            }
            Arith::Mul => {
                // The product fits when its high half is the sign of its low half.
                self.a.mul(T2, T0, T1);
                self.a.smulh(T3, T0, T1);
                self.a.asr(T1, T2, 63);
                self.a.cmp(T3, T1);
                self.a.b_cond(Cond::Ne, fail);
            }
            Arith::Div | Arith::Rem => {
                match self.const_int(b) {
                    Some(0) => {
                        self.a.b(fail);
                        return;
                    }
                    Some(-1) => {
                        // Only the smallest `I64` has no quotient by -1.
                        self.a.negs(XZR, T0);
                        self.a.b_cond(Cond::Vs, fail);
                    }
                    Some(_) => {}
                    None => {
                        let fits = self.a.label();
                        self.a.cbz(T1, fail);
                        self.a.cmn_imm(T1, 1);
                        self.a.b_cond(Cond::Ne, fits);
                        self.a.negs(XZR, T0);
                        self.a.b_cond(Cond::Vs, fail);
                        self.a.bind(fits);
                    }
                }
                self.a.sdiv(T2, T0, T1);
                if op == Arith::Rem {
                    self.a.msub(T2, T2, T1, T0);
                }
            }
        }
        self.store_x(dst, T2);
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
        self.a.subs(X(1), START_BUDGET, BUDGET);
        self.a.ret();
        self.a.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

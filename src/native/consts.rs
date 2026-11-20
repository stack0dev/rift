//! The constants of a function in the typed form, for its machine code (plan 099):
//! which instructions take a constant in their own encoding (`Immediate`), and which
//! constants some use reads from a register (`Uses`).

use super::arm64::Imm12;
use crate::compile::{Arith, BitOp, Rel};
use crate::tir::{Const, Func, Kind, Op, Val};

/// The constants of a function and how its values are used.
pub struct Uses {
    /// The integer constant each value is, by `Val`, when an `Op::Const` defines it.
    pub ints: Vec<Option<i64>>,
    /// How many times each value is used, by `Val`.
    pub count: Vec<u32>,
    /// By `Val`, whether some use reads the value from its place: any use but the count
    /// of a shift by a constant in range and an operand its instruction takes as an
    /// immediate (`immediate`).
    pub needed: Vec<bool>,
}

impl Uses {
    pub fn of(f: &Func) -> Uses {
        let n = f.kinds.len();
        let mut ints = vec![None; n];
        for i in f.blocks.iter().flat_map(|b| &b.insts) {
            if let (Op::Const(Const::Int(k)), Some(d)) = (&i.op, i.dst) {
                ints[d.0 as usize] = Some(*k);
            }
        }
        let mut count = vec![0u32; n];
        let mut needed = vec![false; n];
        for b in &f.blocks {
            for i in &b.insts {
                let taken = match i.op {
                    Op::IntBit {
                        kind,
                        op: BitOp::Shl | BitOp::Shr,
                        b,
                        ..
                    } if ints[b.0 as usize]
                        .is_some_and(|n| (0..kind.bits() as i64).contains(&n)) =>
                    {
                        Some(b)
                    }
                    _ => immediate(&ints, &i.op).map(Immediate::konst),
                };
                let mut found = false;
                i.op.each_operand(|v, _| {
                    count[v.0 as usize] += 1;
                    // One operand is the immediate; the same value as the other operand
                    // is a use that needs it.
                    if Some(v) == taken && !found {
                        found = true;
                    } else {
                        needed[v.0 as usize] = true;
                    }
                });
            }
            b.end.each_operand(|v, _| {
                count[v.0 as usize] += 1;
                needed[v.0 as usize] = true;
            });
        }
        Uses {
            ints,
            count,
            needed,
        }
    }
}

/// A constant operand that an instruction takes in its own encoding (plan 099), and the
/// operand that stays in a register, `reg`. A constant whose every use is such an operand
/// is not written to a register (`Uses::needed`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Immediate {
    /// `reg + n` or `reg - n` of any integer kind, as `adds reg, #imm` (`add`) or
    /// `subs reg, #imm`. A constant whose negation fits takes the opposite instruction:
    /// for `m` not zero, `adds reg, #-m` and `subs reg, #m` give the same result and the
    /// same four flags (the carry of `reg + (2^64 - m)` is set exactly when `reg >= m`
    /// unsigned, which is when `reg - m` borrows nothing, and both overflow exactly when
    /// `reg - m` is outside `I64`), so the check of the written operator reads them.
    Sum {
        reg: Val,
        konst: Val,
        add: bool,
        imm: Imm12,
    },
    /// The comparison `reg rel n` of integers, as `cmp reg, #imm`, or `cmn reg, #imm`
    /// for a constant whose negation fits (`negated`), which sets the flags of
    /// `cmp reg, #n` for the reason given at `Sum`. `rel` is the written relation, or its
    /// mirror image when the constant was written on the left.
    Compare {
        reg: Val,
        konst: Val,
        rel: Rel,
        negated: bool,
        imm: Imm12,
    },
    /// `reg * 2^shift`, with `shift` from 1 to 62, as a shift to the left: the low bits
    /// of the product, and the checks of `FnGen::shifted_product` in `typed.rs` find the same
    /// overflows as the checks of a multiplication.
    Product { reg: Val, konst: Val, shift: u32 },
    /// `reg / 2^shift` of an unsigned kind, with `shift` from 1 to 62, as a shift to the
    /// right. The divisor is not zero, and an unsigned quotient cannot overflow, so no
    /// check is left.
    Quotient { reg: Val, konst: Val, shift: u32 },
    /// `reg % 2^bits` of an unsigned kind, with `bits` from 1 to 62: the low `bits` bits
    /// of `reg`, with no check, as for `Quotient`.
    Remainder { reg: Val, konst: Val, bits: u32 },
}

impl Immediate {
    /// The constant the instruction takes as an immediate.
    pub fn konst(self) -> Val {
        match self {
            Immediate::Sum { konst, .. }
            | Immediate::Compare { konst, .. }
            | Immediate::Product { konst, .. }
            | Immediate::Quotient { konst, .. }
            | Immediate::Remainder { konst, .. } => konst,
        }
    }
}

/// `rel` with its sides traded: `n rel x` holds exactly when `x mirrored(rel) n` does.
fn mirrored(rel: Rel) -> Rel {
    match rel {
        Rel::Lt => Rel::Gt,
        Rel::Le => Rel::Ge,
        Rel::Gt => Rel::Lt,
        Rel::Ge => Rel::Le,
        Rel::Eq => Rel::Eq,
        Rel::Ne => Rel::Ne,
    }
}

/// The immediate form of `op`, when one of its operands is an integer constant (`ints`,
/// by `Val`) that fits one. The answer depends only on the instruction and the constant,
/// never on whether a check is proved, so the uses that need a constant in a register
/// are known before the code is written.
pub fn immediate(ints: &[Option<i64>], op: &Op) -> Option<Immediate> {
    let int = |v: Val| ints[v.0 as usize];
    match *op {
        Op::IntArith { kind, op, a, b, .. } => {
            // The constant is the second operand, or the first of a sum or a product,
            // whose operands can trade places.
            let (reg, konst, n) = match (int(a), int(b), op) {
                (_, Some(n), _) => (a, b, n),
                (Some(n), None, Arith::Add | Arith::Mul) => (b, a, n),
                _ => return None,
            };
            let power = (n > 1 && n & (n - 1) == 0).then(|| n.trailing_zeros());
            match op {
                Arith::Add | Arith::Sub => {
                    let (imm, same) = match Imm12::of(n as u64) {
                        Some(imm) => (imm, true),
                        None => (Imm12::of(n.wrapping_neg() as u64)?, false),
                    };
                    let add = (op == Arith::Add) == same;
                    Some(Immediate::Sum {
                        reg,
                        konst,
                        add,
                        imm,
                    })
                }
                Arith::Mul => power.map(|shift| Immediate::Product { reg, konst, shift }),
                Arith::Div if !kind.signed() => {
                    power.map(|shift| Immediate::Quotient { reg, konst, shift })
                }
                Arith::Rem if !kind.signed() => {
                    power.map(|bits| Immediate::Remainder { reg, konst, bits })
                }
                Arith::Div | Arith::Rem => None,
            }
        }
        Op::Compare {
            kind: Kind::Int(_),
            rel,
            a,
            b,
        } => {
            let (reg, konst, n, rel) = match (int(a), int(b)) {
                (_, Some(n)) => (a, b, n, rel),
                (Some(n), None) => (b, a, n, mirrored(rel)),
                _ => return None,
            };
            let (imm, negated) = match Imm12::of(n as u64) {
                Some(imm) => (imm, false),
                None => (Imm12::of(n.wrapping_neg() as u64)?, true),
            };
            Some(Immediate::Compare {
                reg,
                konst,
                rel,
                negated,
                imm,
            })
        }
        _ => None,
    }
}

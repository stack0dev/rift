//! The arm64 code of `I64` and `F64` arithmetic for typed code (`typed.rs`). `Operands`
//! gives where a slot's number is, and the caller passes where a failed check goes as a
//! label. A failed check branches before anything is written.

use super::arm64::{Asm, Cond, D, Label, X, XZR};
use crate::compile::{Arith, Src};
use crate::tir::Proved;
use crate::value::Value;

// Registers a call may change. The code uses them only inside one instruction.
pub const T0: X = X(12);
pub const T1: X = X(13);
pub const T2: X = X(14);
/// Builds `F64` constants.
pub const T3: X = X(15);
pub const F0: D = D(0);
pub const F1: D = D(1);
pub const F2: D = D(2);

/// Where the numbers of local slots are, for the sequences below.
pub trait Operands {
    fn asm(&mut self) -> &mut Asm;

    /// The constants of the chunk.
    fn consts(&self) -> &[Value];

    /// The register that holds the `I64` in local `slot`: the slot's own register, or
    /// `scratch` after loading the number into it.
    fn x_local(&mut self, slot: u16, scratch: X) -> X;

    /// The register that holds the `F64` in local `slot`, as `x_local` does for `I64`.
    fn d_local(&mut self, slot: u16, scratch: D) -> D;

    /// Writes the `I64` in `r` to local `dst`.
    fn put_x(&mut self, dst: u16, r: X);

    /// Writes the `F64` in `r` to local `dst`.
    fn put_d(&mut self, dst: u16, r: D);

    /// Where to compute an `F64` result for `dst`. `F64` arithmetic never fails, so this
    /// may be the register of `dst` itself.
    fn result_d(&self, dst: u16) -> D;
}

/// The 64 bits of a number constant.
pub fn const_bits(v: &Value) -> u64 {
    match v {
        Value::Int(i) => *i as u64,
        Value::F64(f) => f.to_bits(),
        other => unreachable!("{other:?} is not a number; the kinds analysis checks constants"),
    }
}

/// The value of `s` when it is an `I64` constant.
fn const_int(g: &impl Operands, s: Src) -> Option<i64> {
    if !s.is_const() {
        return None;
    }
    match g.consts()[s.index()] {
        Value::Int(i) => Some(i),
        _ => None,
    }
}

/// The register that holds `I64` operand `s`: a local's register, or `scratch` after
/// loading the value into it.
pub fn x_of(g: &mut impl Operands, s: Src, scratch: X) -> X {
    if s.is_const() {
        let bits = const_bits(&g.consts()[s.index()]);
        g.asm().mov_imm(scratch, bits);
        return scratch;
    }
    g.x_local(s.index() as u16, scratch)
}

/// The register that holds `F64` operand `s`, as `x_of` does for `I64`.
pub fn d_of(g: &mut impl Operands, s: Src, scratch: D) -> D {
    if s.is_const() {
        let bits = const_bits(&g.consts()[s.index()]);
        g.asm().mov_imm(T3, bits);
        g.asm().fmov_from_x(scratch, T3);
        return scratch;
    }
    g.d_local(s.index() as u16, scratch)
}

/// `I64Bin`: `dst = a op b`. Branches to `fail`, with nothing written, where the
/// interpreter would stop the program. The result goes to `T2` first, so a slot's
/// register keeps its value on that branch. The checks of `skip` are left out (plan
/// 097): the caller passes only what a division has left when one of its two checks is
/// proved, and computes an instruction with no check left itself.
pub fn i64_bin(
    g: &mut impl Operands,
    op: Arith,
    dst: u16,
    a: Src,
    b: Src,
    fail: Label,
    skip: Proved,
) {
    let x = x_of(g, a, T0);
    let y = x_of(g, b, T1);
    let divisor = const_int(g, b);
    let asm = g.asm();
    match op {
        Arith::Add => {
            asm.adds(T2, x, y);
            asm.b_cond(Cond::Vs, fail);
        }
        Arith::Sub => {
            asm.subs(T2, x, y);
            asm.b_cond(Cond::Vs, fail);
        }
        Arith::Mul => {
            // The product fits when its high half is the sign of its low half.
            asm.mul(T2, x, y);
            asm.smulh(T3, x, y);
            asm.asr(T1, T2, 63);
            asm.cmp(T3, T1);
            asm.b_cond(Cond::Ne, fail);
        }
        Arith::Div | Arith::Rem => {
            match divisor {
                Some(0) if !skip.zero => {
                    asm.b(fail);
                    return;
                }
                Some(-1) if !skip.overflow => {
                    // Only the smallest `I64` has no quotient by -1.
                    asm.negs(XZR, x);
                    asm.b_cond(Cond::Vs, fail);
                }
                Some(_) => {}
                None => {
                    if !skip.zero {
                        asm.cbz(y, fail);
                    }
                    if !skip.overflow {
                        let fits = asm.label();
                        asm.cmn_imm(y, 1);
                        asm.b_cond(Cond::Ne, fits);
                        asm.negs(XZR, x);
                        asm.b_cond(Cond::Vs, fail);
                        asm.bind(fits);
                    }
                }
            }
            asm.sdiv(T2, x, y);
            if op == Arith::Rem {
                asm.msub(T2, T2, y, x);
            }
        }
    }
    g.put_x(dst, T2);
}

/// `I64Neg`: `dst = -a`. Branches to `fail`, with nothing written, on overflow.
pub fn i64_neg(g: &mut impl Operands, dst: u16, a: Src, fail: Label) {
    let x = x_of(g, a, T0);
    g.asm().negs(T2, x);
    g.asm().b_cond(Cond::Vs, fail);
    g.put_x(dst, T2);
}

/// `F64Bin`: `dst = a op b`, for every operator but `Rem`, which has no instruction.
pub fn f64_bin(g: &mut impl Operands, op: Arith, dst: u16, a: Src, b: Src) {
    let x = d_of(g, a, F0);
    let y = d_of(g, b, F1);
    let r = g.result_d(dst);
    let asm = g.asm();
    match op {
        Arith::Add => asm.fadd(r, x, y),
        Arith::Sub => asm.fsub(r, x, y),
        Arith::Mul => asm.fmul(r, x, y),
        Arith::Div => asm.fdiv(r, x, y),
        Arith::Rem => unreachable!("no single instruction computes an F64 remainder"),
    }
    g.put_d(dst, r);
}

/// `F64Neg`: `dst = -a`.
pub fn f64_neg(g: &mut impl Operands, dst: u16, a: Src) {
    let x = d_of(g, a, F0);
    let r = g.result_d(dst);
    g.asm().fneg(r, x);
    g.put_d(dst, r);
}

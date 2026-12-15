//! Checked signed arithmetic and decimal input for WebAssembly.

use super::encode::*;
use super::runtime::{Helpers, emit_opt_none, emit_opt_some_ptr};
use super::{Arith, LocalLayout};

pub(super) fn emit_binary(c: &mut Code, op: Arith, a: u32, b: u32) {
    c.local_get(a);
    c.local_get(b);
    c.op(match op {
        Arith::Add => OP_I64_ADD,
        Arith::Sub => OP_I64_SUB,
        Arith::Mul => OP_I64_MUL,
        Arith::Div => OP_I64_DIV_S,
        Arith::Rem => OP_I64_REM_S,
    });
}

/// Both division and remainder overflow for MIN and -1.
pub(super) fn emit_div_overflow(c: &mut Code, a: u32, b: u32) {
    c.local_get(a);
    c.i64_const(i64::MIN);
    c.op(OP_I64_EQ);
    c.local_get(b);
    c.i64_const(-1);
    c.op(OP_I64_EQ);
    c.op(OP_I32_AND);
}

/// Save the result in `tmp` and leave a failure flag on the stack.
/// Both the trapping operators and the Option built-ins use these tests.
pub(super) fn emit_overflow(c: &mut Code, op: Arith, a: u32, b: u32, tmp: u32) {
    debug_assert!(matches!(op, Arith::Add | Arith::Sub | Arith::Mul));
    emit_binary(c, op, a, b);
    if op == Arith::Mul {
        c.local_set(tmp);
        // A zero factor always fits. For -1 check the other factor
        // directly, since MIN / -1 would trap in the inverse test.
        c.local_get(a);
        c.i64_const(0);
        c.op(OP_I64_EQ);
        c.if_(TY_I32);
        c.i32_const(0);
        c.op(OP_ELSE);
        c.local_get(a);
        c.i64_const(-1);
        c.op(OP_I64_EQ);
        c.if_(TY_I32);
        c.local_get(b);
        c.i64_const(i64::MIN);
        c.op(OP_I64_EQ);
        c.op(OP_ELSE);
        c.local_get(tmp);
        c.local_get(a);
        c.op(OP_I64_DIV_S);
        c.local_get(b);
        c.op(OP_I64_NE);
        c.op(OP_END);
        c.op(OP_END);
    } else {
        // For a sum the sign must differ from both operands to overflow.
        // For a difference the operands must also have opposite signs.
        c.local_tee(tmp);
        c.local_get(a);
        c.op(OP_I64_XOR);
        c.local_get(if op == Arith::Add { tmp } else { a });
        c.local_get(b);
        c.op(OP_I64_XOR);
        c.op(OP_I64_AND);
        c.i64_const(0);
        c.op(OP_I64_LT_S);
    }
}

/// Leave the pointer to an Option<I64> on the stack.
pub(super) fn emit_checked(
    c: &mut Code,
    lay: &LocalLayout,
    h: &Helpers,
    op: Arith,
    a: u32,
    b: u32,
) {
    let division = matches!(op, Arith::Div | Arith::Rem);
    if division {
        // Rift rejects MIN % -1 as well as MIN / -1.
        c.local_get(b);
        c.i64_const(0);
        c.op(OP_I64_EQ);
        emit_div_overflow(c, a, b);
        c.op(OP_I32_OR);
    } else {
        emit_overflow(c, op, a, b, lay.tmp_i64_a);
    }
    c.if_(TY_I32);
    emit_opt_none(c, h.alloc, lay.tmp_i32_a);
    c.op(OP_ELSE);
    if division {
        emit_binary(c, op, a, b);
    } else {
        c.local_get(lay.tmp_i64_a);
    }
    c.call(h.box_i64);
    c.local_set(lay.tmp_i32_b);
    emit_opt_some_ptr(c, h.alloc, lay.tmp_i32_a, lay.tmp_i32_b);
    c.op(OP_END);
}

/// Parameters are the byte pointer, byte count and permission for a leading
/// plus sign. Accumulate the unsigned magnitude so MIN is representable.
pub(super) fn build_parse_int(alloc: u32, box_i64: u32) -> Vec<u8> {
    let mut c = Code::new();
    let (p, len, plus, neg, digit, tmp, magnitude) = (0, 1, 2, 3, 4, 5, 6);
    c.block(TY_VOID); // All invalid inputs branch here to return None.
    c.local_get(len);
    c.op(OP_I32_EQZ);
    c.br_if(0);
    c.local_get(p);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_tee(digit);
    c.i32_const(i32::from(b'-'));
    c.op(OP_I32_EQ);
    c.local_tee(neg);
    c.local_get(plus);
    c.local_get(digit);
    c.i32_const(i32::from(b'+'));
    c.op(OP_I32_EQ);
    c.op(OP_I32_AND);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.local_get(p);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(p);
    c.local_get(len);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_tee(len);
    c.op(OP_I32_EQZ);
    c.br_if(1);
    c.op(OP_END);

    c.loop_(TY_VOID);
    c.local_get(p);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.i32_const(i32::from(b'0'));
    c.op(OP_I32_SUB);
    c.local_tee(digit);
    c.i32_const(9);
    c.op(OP_I32_GT_U);
    c.br_if(1);
    // The last digit may reach 8 only for a negative number.
    c.local_get(magnitude);
    c.i64_const(i64::MAX / 10);
    c.op(OP_I64_GT_U);
    c.br_if(1);
    c.local_get(magnitude);
    c.i64_const(i64::MAX / 10);
    c.op(OP_I64_EQ);
    c.local_get(digit);
    c.i32_const(7);
    c.local_get(neg);
    c.op(OP_I32_ADD);
    c.op(OP_I32_GT_U);
    c.op(OP_I32_AND);
    c.br_if(1);

    c.local_get(magnitude);
    c.i64_const(10);
    c.op(OP_I64_MUL);
    c.local_get(digit);
    c.op(OP_I64_EXTEND_I32_U);
    c.op(OP_I64_ADD);
    c.local_set(magnitude);
    c.local_get(p);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(p);
    c.local_get(len);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_tee(len);
    c.br_if(0);
    c.op(OP_END);

    c.local_get(neg);
    c.if_(TY_I64);
    c.i64_const(0);
    c.local_get(magnitude);
    c.op(OP_I64_SUB);
    c.op(OP_ELSE);
    c.local_get(magnitude);
    c.op(OP_END);
    c.call(box_i64);
    c.local_set(digit);
    emit_opt_some_ptr(&mut c, alloc, tmp, digit);
    c.op(OP_RETURN);
    c.op(OP_END);
    emit_opt_none(&mut c, alloc, tmp);
    c.finish_body(&[(3, TY_I32), (1, TY_I64)])
}

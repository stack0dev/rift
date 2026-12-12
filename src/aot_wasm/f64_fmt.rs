//! Pure-Wasm exact IEEE-754 `F64` formatting and parsing:
//! - Dragon4 shortest round-trip decimal formatting (`format_f64_to_mem`) matching Rust `format!("{x:?}")`
//! - Exact binary-to-decimal fixed-point formatting (`text_of_f64_fixed`) with round-to-nearest-even and zero `i64` overflow
//! - Exact decimal-to-binary parsing (`parse_f64_bytes`) with fast path + exact multi-limb BigInt fallback for both `f64_of_text` and `json_parse`

use super::encode::*;

const WORK_SIZE: i32 = 2560;
const SLOT0: i32 = 0;
const SLOT1: i32 = 400;
const SLOT2: i32 = 800;
const SLOT3: i32 = 1200;
const SLOT4: i32 = 1600;
const DIGITS_OFF: i32 = 2000;

pub struct F64FmtDeps {
    pub alloc: u32,
    pub free: u32,
    pub memcpy: u32,
}

#[derive(Clone, Copy)]
pub struct F64FmtHelpers {
    /// `(x: f64, out_ptr: i32, for_json: i32) -> i32` (byte length written, <= 32)
    pub format_f64_to_mem: u32,
    /// `(x: f64, decimals: i64) -> i32` (Text ptr)
    pub text_of_f64_fixed: u32,
    /// `(ptr: i32, len: i32, allow_special: i32, out_f64_ptr: i32) -> i32` (1=ok, 0=err)
    pub parse_f64_bytes: u32,
}

struct F64Emitter<'a> {
    types: &'a mut TypePool,
    func_types: &'a mut Vec<u32>,
    func_bodies: &'a mut Vec<Vec<u8>>,
    next_fn_idx: &'a mut u32,
}

impl<'a> F64Emitter<'a> {
    fn add(&mut self, params: Vec<u8>, results: Vec<u8>, body: Vec<u8>) -> u32 {
        let ty_idx = self.types.intern(params, results);
        self.func_types.push(ty_idx);
        self.func_bodies.push(body);
        let idx = *self.next_fn_idx;
        *self.next_fn_idx += 1;
        idx
    }
}

pub fn emit_f64_fmt_helpers(
    deps: F64FmtDeps,
    types: &mut TypePool,
    func_types: &mut Vec<u32>,
    func_bodies: &mut Vec<Vec<u8>>,
    next_fn_idx: &mut u32,
) -> F64FmtHelpers {
    let mut e = F64Emitter {
        types,
        func_types,
        func_bodies,
        next_fn_idx,
    };

    let big_set_u64 = e.add(vec![TY_I32, TY_I64], vec![], build_big_set_u64());
    let big_copy = e.add(vec![TY_I32, TY_I32], vec![], build_big_copy());
    let big_bitlen = e.add(vec![TY_I32], vec![TY_I32], build_big_bitlen());
    let big_cmp = e.add(vec![TY_I32, TY_I32], vec![TY_I32], build_big_cmp());
    let big_add = e.add(vec![TY_I32, TY_I32], vec![], build_big_add());
    let big_sub = e.add(vec![TY_I32, TY_I32], vec![], build_big_sub());
    let big_shl = e.add(vec![TY_I32, TY_I32], vec![], build_big_shl());
    let big_shr1 = e.add(vec![TY_I32], vec![], build_big_shr1());
    let big_mul_u32 = e.add(vec![TY_I32, TY_I32], vec![], build_big_mul_u32());
    let big_add_u32 = e.add(vec![TY_I32, TY_I32], vec![], build_big_add_u32());
    let big_div_u32 = e.add(vec![TY_I32, TY_I32], vec![TY_I32], build_big_div_u32());
    let big_mul_pow5 = e.add(
        vec![TY_I32, TY_I32],
        vec![],
        build_big_mul_pow5(big_mul_u32),
    );
    let big_mul_pow10 = e.add(
        vec![TY_I32, TY_I32],
        vec![],
        build_big_mul_pow10(big_mul_pow5, big_shl),
    );

    let big = BigFns {
        set_u64: big_set_u64,
        copy: big_copy,
        bitlen: big_bitlen,
        cmp: big_cmp,
        add: big_add,
        sub: big_sub,
        shl: big_shl,
        shr1: big_shr1,
        mul_u32: big_mul_u32,
        add_u32: big_add_u32,
        div_u32: big_div_u32,
        mul_pow5: big_mul_pow5,
        mul_pow10: big_mul_pow10,
    };

    let format_f64_to_mem = e.add(
        vec![TY_F64, TY_I32, TY_I32],
        vec![TY_I32],
        build_format_f64_to_mem(deps.alloc, deps.free, big),
    );
    let text_of_f64_fixed = e.add(
        vec![TY_F64, TY_I64],
        vec![TY_I32],
        build_text_of_f64_fixed(deps.alloc, deps.free, deps.memcpy, big),
    );
    let parse_f64_bytes = e.add(
        vec![TY_I32, TY_I32, TY_I32, TY_I32],
        vec![TY_I32],
        build_parse_f64_bytes(deps.alloc, deps.free, big),
    );

    F64FmtHelpers {
        format_f64_to_mem,
        text_of_f64_fixed,
        parse_f64_bytes,
    }
}

#[derive(Clone, Copy)]
struct BigFns {
    set_u64: u32,
    copy: u32,
    bitlen: u32,
    cmp: u32,
    add: u32,
    sub: u32,
    shl: u32,
    shr1: u32,
    mul_u32: u32,
    add_u32: u32,
    div_u32: u32,
    mul_pow5: u32,
    mul_pow10: u32,
}

// Helper: emit `ptr + 4 + (idx << 2)`
fn emit_limb_addr(c: &mut Code, ptr_local: u32, idx_local: u32) {
    c.local_get(ptr_local);
    c.local_get(idx_local);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.i32_const(4);
    c.op(OP_I32_ADD);
}

fn build_big_set_u64() -> Vec<u8> {
    // params: 0: ptr (i32), 1: val (i64)
    // locals: 2: lo (i32), 3: hi (i32)
    let mut c = Code::new();
    c.local_get(1);
    c.op(OP_I32_WRAP_I64);
    c.local_set(2);
    c.local_get(1);
    c.i64_const(32);
    c.op(OP_I64_SHR_U);
    c.op(OP_I32_WRAP_I64);
    c.local_tee(3);
    c.if_(TY_VOID);
    {
        c.local_get(0);
        c.i32_const(2);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(0);
        c.local_get(2);
        c.store(OP_I32_STORE, 2, 4);
        c.local_get(0);
        c.local_get(3);
        c.store(OP_I32_STORE, 2, 8);
    }
    c.op(OP_ELSE);
    {
        c.local_get(2);
        c.if_(TY_VOID);
        {
            c.local_get(0);
            c.i32_const(1);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(0);
            c.local_get(2);
            c.store(OP_I32_STORE, 2, 4);
        }
        c.op(OP_ELSE);
        {
            c.local_get(0);
            c.i32_const(0);
            c.store(OP_I32_STORE, 2, 0);
        }
        c.op(OP_END);
    }
    c.op(OP_END);
    c.finish_body(&[(2, TY_I32)])
}

fn build_big_copy() -> Vec<u8> {
    // params: 0: dst, 1: src
    // locals: 2: len, 3: i
    let mut c = Code::new();
    c.local_get(0);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(2);
    c.store(OP_I32_STORE, 2, 0);
    c.i32_const(0);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(3);
        c.local_get(2);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        emit_limb_addr(&mut c, 0, 3);
        emit_limb_addr(&mut c, 1, 3);
        c.load(OP_I32_LOAD, 2, 0);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(3);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(3);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.finish_body(&[(2, TY_I32)])
}

fn build_big_bitlen() -> Vec<u8> {
    // params: 0: ptr -> i32
    // locals: 1: len
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(1);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(1);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_set(1);
    c.local_get(1);
    c.i32_const(5);
    c.op(OP_I32_SHL);
    c.i32_const(32);
    emit_limb_addr(&mut c, 0, 1);
    c.load(OP_I32_LOAD, 2, 0);
    c.op(OP_I32_CLZ);
    c.op(OP_I32_SUB);
    c.op(OP_I32_ADD);
    c.finish_body(&[(1, TY_I32)])
}

fn build_big_cmp() -> Vec<u8> {
    // params: 0: a, 1: b -> i32 (-1, 0, 1)
    // locals: 2: la, 3: lb, 4: va, 5: vb
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_set(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_set(3);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_LT_S);
    c.if_(TY_VOID);
    c.i32_const(-1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(2);
        c.op(OP_I32_EQZ);
        c.br_if(1);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_set(2);
        emit_limb_addr(&mut c, 0, 2);
        c.load(OP_I32_LOAD, 2, 0);
        c.local_set(4);
        emit_limb_addr(&mut c, 1, 2);
        c.load(OP_I32_LOAD, 2, 0);
        c.local_set(5);
        c.local_get(4);
        c.local_get(5);
        c.op(OP_I32_LT_U);
        c.if_(TY_VOID);
        c.i32_const(-1);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.local_get(4);
        c.local_get(5);
        c.op(OP_I32_GT_U);
        c.if_(TY_VOID);
        c.i32_const(1);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.i32_const(0);
    c.finish_body(&[(4, TY_I32)])
}

fn build_big_add() -> Vec<u8> {
    // params: 0: dst, 1: b
    // locals i32: 2: la, 3: lb, 4: n, 5: i
    // locals i64: 6: carry, 7: sum
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_set(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_set(3);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_GT_S);
    c.if_(TY_I32);
    c.local_get(2);
    c.op(OP_ELSE);
    c.local_get(3);
    c.op(OP_END);
    c.local_set(4);
    c.i64_const(0);
    c.local_set(6);
    c.i32_const(0);
    c.local_set(5);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(5);
        c.local_get(4);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(6);
        c.local_set(7);
        c.local_get(5);
        c.local_get(2);
        c.op(OP_I32_LT_S);
        c.if_(TY_VOID);
        c.local_get(7);
        emit_limb_addr(&mut c, 0, 5);
        c.load(OP_I32_LOAD, 2, 0);
        c.op(OP_I64_EXTEND_I32_U);
        c.op(OP_I64_ADD);
        c.local_set(7);
        c.op(OP_END);
        c.local_get(5);
        c.local_get(3);
        c.op(OP_I32_LT_S);
        c.if_(TY_VOID);
        c.local_get(7);
        emit_limb_addr(&mut c, 1, 5);
        c.load(OP_I32_LOAD, 2, 0);
        c.op(OP_I64_EXTEND_I32_U);
        c.op(OP_I64_ADD);
        c.local_set(7);
        c.op(OP_END);
        emit_limb_addr(&mut c, 0, 5);
        c.local_get(7);
        c.op(OP_I32_WRAP_I64);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(7);
        c.i64_const(32);
        c.op(OP_I64_SHR_U);
        c.local_set(6);
        c.local_get(5);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(5);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(6);
    c.i64_const(0);
    c.op(OP_I64_NE);
    c.if_(TY_VOID);
    {
        emit_limb_addr(&mut c, 0, 4);
        c.local_get(6);
        c.op(OP_I32_WRAP_I64);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(4);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(4);
    }
    c.op(OP_END);
    c.local_get(0);
    c.local_get(4);
    c.store(OP_I32_STORE, 2, 0);
    c.finish_body(&[(4, TY_I32), (2, TY_I64)])
}

fn build_big_sub() -> Vec<u8> {
    // params: 0: dst, 1: b (assumes dst >= b)
    // locals i32: 2: la, 3: lb, 4: i
    // locals i64: 5: borrow, 6: diff
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_set(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_set(3);
    c.i64_const(0);
    c.local_set(5);
    c.i32_const(0);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(4);
        c.local_get(2);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        emit_limb_addr(&mut c, 0, 4);
        c.load(OP_I32_LOAD, 2, 0);
        c.op(OP_I64_EXTEND_I32_U);
        c.local_get(5);
        c.op(OP_I64_SUB);
        c.local_set(6);
        c.local_get(4);
        c.local_get(3);
        c.op(OP_I32_LT_S);
        c.if_(TY_VOID);
        c.local_get(6);
        emit_limb_addr(&mut c, 1, 4);
        c.load(OP_I32_LOAD, 2, 0);
        c.op(OP_I64_EXTEND_I32_U);
        c.op(OP_I64_SUB);
        c.local_set(6);
        c.op(OP_END);
        emit_limb_addr(&mut c, 0, 4);
        c.local_get(6);
        c.op(OP_I32_WRAP_I64);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(6);
        c.i64_const(63);
        c.op(OP_I64_SHR_U);
        c.local_set(5);
        c.local_get(4);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(4);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(2);
        c.op(OP_I32_EQZ);
        c.br_if(1);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_set(4);
        emit_limb_addr(&mut c, 0, 4);
        c.load(OP_I32_LOAD, 2, 0);
        c.if_(TY_VOID);
        c.br(2);
        c.op(OP_END);
        c.local_get(4);
        c.local_set(2);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(0);
    c.local_get(2);
    c.store(OP_I32_STORE, 2, 0);
    c.finish_body(&[(3, TY_I32), (2, TY_I64)])
}

fn build_big_shl() -> Vec<u8> {
    // params: 0: ptr, 1: shift
    // locals i32: 2: len, 3: words, 4: bits, 5: rbits, 6: i, 7: dst_i, 8: top, 9: new_len
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(2);
    c.op(OP_I32_EQZ);
    c.local_get(1);
    c.i32_const(0);
    c.op(OP_I32_LE_S);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(1);
    c.i32_const(5);
    c.op(OP_I32_SHR_U);
    c.local_set(3);
    c.local_get(1);
    c.i32_const(31);
    c.op(OP_I32_AND);
    c.local_tee(4);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.local_set(6);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        {
            c.local_get(6);
            c.op(OP_I32_EQZ);
            c.br_if(1);
            c.local_get(6);
            c.i32_const(1);
            c.op(OP_I32_SUB);
            c.local_set(6);
            c.local_get(6);
            c.local_get(3);
            c.op(OP_I32_ADD);
            c.local_set(7);
            emit_limb_addr(&mut c, 0, 7);
            emit_limb_addr(&mut c, 0, 6);
            c.load(OP_I32_LOAD, 2, 0);
            c.store(OP_I32_STORE, 2, 0);
            c.br(0);
        }
        c.op(OP_END);
        c.op(OP_END);
        c.local_get(2);
        c.local_get(3);
        c.op(OP_I32_ADD);
        c.local_set(9);
    }
    c.op(OP_ELSE);
    {
        c.i32_const(32);
        c.local_get(4);
        c.op(OP_I32_SUB);
        c.local_set(5);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_set(6);
        emit_limb_addr(&mut c, 0, 6);
        c.load(OP_I32_LOAD, 2, 0);
        c.local_get(5);
        c.op(OP_I32_SHR_U);
        c.local_set(8);
        c.local_get(2);
        c.local_get(3);
        c.op(OP_I32_ADD);
        c.local_set(9);
        c.local_get(8);
        c.if_(TY_VOID);
        {
            emit_limb_addr(&mut c, 0, 9);
            c.local_get(8);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(9);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(9);
        }
        c.op(OP_END);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        {
            c.local_get(6);
            c.op(OP_I32_EQZ);
            c.br_if(1);
            c.local_get(6);
            c.local_get(3);
            c.op(OP_I32_ADD);
            c.local_set(7);
            emit_limb_addr(&mut c, 0, 7);
            emit_limb_addr(&mut c, 0, 6);
            c.load(OP_I32_LOAD, 2, 0);
            c.local_get(4);
            c.op(OP_I32_SHL);
            c.local_get(6);
            c.i32_const(1);
            c.op(OP_I32_SUB);
            c.local_set(6);
            emit_limb_addr(&mut c, 0, 6);
            c.load(OP_I32_LOAD, 2, 0);
            c.local_get(5);
            c.op(OP_I32_SHR_U);
            c.op(OP_I32_OR);
            c.store(OP_I32_STORE, 2, 0);
            c.br(0);
        }
        c.op(OP_END);
        c.op(OP_END);
        emit_limb_addr(&mut c, 0, 3);
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 4);
        c.local_get(4);
        c.op(OP_I32_SHL);
        c.store(OP_I32_STORE, 2, 0);
    }
    c.op(OP_END);

    // Zero low `words` limbs
    c.i32_const(0);
    c.local_set(6);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(6);
        c.local_get(3);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        emit_limb_addr(&mut c, 0, 6);
        c.i32_const(0);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(6);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(6);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(0);
    c.local_get(9);
    c.store(OP_I32_STORE, 2, 0);
    c.finish_body(&[(8, TY_I32)])
}

fn build_big_shr1() -> Vec<u8> {
    // params: 0: ptr
    // locals: 1: len, 2: i, 3: carry, 4: cur
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(1);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.i32_const(0);
    c.local_set(3);
    c.local_get(1);
    c.local_set(2);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(2);
        c.op(OP_I32_EQZ);
        c.br_if(1);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_set(2);
        emit_limb_addr(&mut c, 0, 2);
        c.load(OP_I32_LOAD, 2, 0);
        c.local_set(4);
        emit_limb_addr(&mut c, 0, 2);
        c.local_get(4);
        c.i32_const(1);
        c.op(OP_I32_SHR_U);
        c.local_get(3);
        c.op(OP_I32_OR);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(4);
        c.i32_const(31);
        c.op(OP_I32_SHL);
        c.local_set(3);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(1);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_set(2);
    emit_limb_addr(&mut c, 0, 2);
    c.load(OP_I32_LOAD, 2, 0);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.local_get(0);
    c.local_get(2);
    c.store(OP_I32_STORE, 2, 0);
    c.op(OP_END);
    c.finish_body(&[(4, TY_I32)])
}

fn build_big_mul_u32() -> Vec<u8> {
    // params: 0: ptr, 1: mul
    // locals i32: 2: len, 3: i
    // locals i64: 4: m, 5: carry, 6: prod
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(2);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(1);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.local_get(0);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(1);
    c.op(OP_I64_EXTEND_I32_U);
    c.local_set(4);
    c.i64_const(0);
    c.local_set(5);
    c.i32_const(0);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(3);
        c.local_get(2);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        emit_limb_addr(&mut c, 0, 3);
        c.load(OP_I32_LOAD, 2, 0);
        c.op(OP_I64_EXTEND_I32_U);
        c.local_get(4);
        c.op(OP_I64_MUL);
        c.local_get(5);
        c.op(OP_I64_ADD);
        c.local_set(6);
        emit_limb_addr(&mut c, 0, 3);
        c.local_get(6);
        c.op(OP_I32_WRAP_I64);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(6);
        c.i64_const(32);
        c.op(OP_I64_SHR_U);
        c.local_set(5);
        c.local_get(3);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(3);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(5);
    c.i64_const(0);
    c.op(OP_I64_NE);
    c.if_(TY_VOID);
    {
        emit_limb_addr(&mut c, 0, 2);
        c.local_get(5);
        c.op(OP_I32_WRAP_I64);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(0);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE, 2, 0);
    }
    c.op(OP_END);
    c.finish_body(&[(2, TY_I32), (3, TY_I64)])
}

fn build_big_add_u32() -> Vec<u8> {
    // params: 0: ptr, 1: add
    // locals i32: 2: len, 3: i
    // locals i64: 4: carry, 5: sum
    let mut c = Code::new();
    c.local_get(1);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_set(2);
    c.local_get(1);
    c.op(OP_I64_EXTEND_I32_U);
    c.local_set(4);
    c.i32_const(0);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(3);
        c.local_get(2);
        c.op(OP_I32_GE_S);
        c.local_get(4);
        c.i64_const(0);
        c.op(OP_I64_EQ);
        c.op(OP_I32_OR);
        c.br_if(1);
        emit_limb_addr(&mut c, 0, 3);
        c.load(OP_I32_LOAD, 2, 0);
        c.op(OP_I64_EXTEND_I32_U);
        c.local_get(4);
        c.op(OP_I64_ADD);
        c.local_set(5);
        emit_limb_addr(&mut c, 0, 3);
        c.local_get(5);
        c.op(OP_I32_WRAP_I64);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(5);
        c.i64_const(32);
        c.op(OP_I64_SHR_U);
        c.local_set(4);
        c.local_get(3);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(3);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(4);
    c.i64_const(0);
    c.op(OP_I64_NE);
    c.if_(TY_VOID);
    {
        emit_limb_addr(&mut c, 0, 2);
        c.local_get(4);
        c.op(OP_I32_WRAP_I64);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(0);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE, 2, 0);
    }
    c.op(OP_END);
    c.finish_body(&[(2, TY_I32), (2, TY_I64)])
}

fn build_big_div_u32() -> Vec<u8> {
    // params: 0: ptr, 1: div -> i32 (remainder)
    // locals i32: 2: len, 3: i
    // locals i64: 4: d, 5: rem, 6: cur
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_set(2);
    c.local_get(1);
    c.op(OP_I64_EXTEND_I32_U);
    c.local_set(4);
    c.i64_const(0);
    c.local_set(5);
    c.local_get(2);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(3);
        c.op(OP_I32_EQZ);
        c.br_if(1);
        c.local_get(3);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_set(3);
        c.local_get(5);
        c.i64_const(32);
        c.op(OP_I64_SHL);
        emit_limb_addr(&mut c, 0, 3);
        c.load(OP_I32_LOAD, 2, 0);
        c.op(OP_I64_EXTEND_I32_U);
        c.op(OP_I64_OR);
        c.local_set(6);
        emit_limb_addr(&mut c, 0, 3);
        c.local_get(6);
        c.local_get(4);
        c.op(OP_I64_DIV_U);
        c.op(OP_I32_WRAP_I64);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(6);
        c.local_get(4);
        c.op(OP_I64_REM_U);
        c.local_set(5);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(2);
        c.op(OP_I32_EQZ);
        c.br_if(1);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_set(3);
        emit_limb_addr(&mut c, 0, 3);
        c.load(OP_I32_LOAD, 2, 0);
        c.if_(TY_VOID);
        c.br(2);
        c.op(OP_END);
        c.local_get(3);
        c.local_set(2);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(0);
    c.local_get(2);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(5);
    c.op(OP_I32_WRAP_I64);
    c.finish_body(&[(2, TY_I32), (3, TY_I64)])
}

fn build_big_mul_pow5(big_mul_u32: u32) -> Vec<u8> {
    // params: 0: ptr, 1: exp
    let mut c = Code::new();
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(1);
        c.i32_const(13);
        c.op(OP_I32_LT_S);
        c.br_if(1);
        c.local_get(0);
        c.i32_const(1_220_703_125); // 5^13
        c.call(big_mul_u32);
        c.local_get(1);
        c.i32_const(13);
        c.op(OP_I32_SUB);
        c.local_set(1);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(1);
        c.i32_const(0);
        c.op(OP_I32_LE_S);
        c.br_if(1);
        c.local_get(0);
        c.i32_const(5);
        c.call(big_mul_u32);
        c.local_get(1);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_set(1);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.finish_body(&[])
}

fn build_big_mul_pow10(big_mul_pow5: u32, big_shl: u32) -> Vec<u8> {
    // params: 0: ptr, 1: exp
    let mut c = Code::new();
    c.local_get(0);
    c.local_get(1);
    c.call(big_mul_pow5);
    c.local_get(0);
    c.local_get(1);
    c.call(big_shl);
    c.finish_body(&[])
}

fn emit_store_bytes(c: &mut Code, ptr_local: u32, bytes: &[u8]) {
    for (i, &b) in bytes.iter().enumerate() {
        c.local_get(ptr_local);
        c.i32_const(i32::from(b));
        c.store(OP_I32_STORE8, 0, i as u32);
    }
}

/// Dragon4 shortest round-trip IEEE-754 `F64` formatter matching Rust `format!("{x:?}")`.
/// Writes formatted ASCII bytes to `out_ptr` (max 24 bytes) and returns the byte count.
/// When `for_json != 0`, non-finite values write `"null"`; otherwise `"NaN"`, `"inf"`, `"-inf"`.
fn build_format_f64_to_mem(alloc: u32, free: u32, big: BigFns) -> Vec<u8> {
    // params: 0: x (f64), 1: out_ptr (i32), 2: for_json (i32) -> i32
    // locals i32:
    //   3: raw_exp, 4: neg, 5: e, 6: lower_closer, 7: even, 8: work,
    //   9: pR, 10: pS, 11: pMp, 12: pMm, 13: pTmp, 14: pDig,
    //   15: k, 16: first_exp, 17: nd, 18: d, 19: low, 20: high, 21: pos, 22: i, 23: cmp
    // locals i64:
    //   24: bits, 25: raw_frac, 26: m
    let mut c = Code::new();

    c.local_get(0);
    c.op(OP_I64_REINTERPRET_F64);
    c.local_tee(24);
    c.i64_const(52);
    c.op(OP_I64_SHR_U);
    c.i64_const(0x7ff);
    c.op(OP_I64_AND);
    c.op(OP_I32_WRAP_I64);
    c.local_set(3);

    c.local_get(24);
    c.i64_const(0x000f_ffff_ffff_ffff_u64 as i64);
    c.op(OP_I64_AND);
    c.local_set(25);

    c.local_get(24);
    c.i64_const(63);
    c.op(OP_I64_SHR_U);
    c.op(OP_I32_WRAP_I64);
    c.local_set(4);

    // Special: NaN / Inf
    c.local_get(3);
    c.i32_const(0x7ff);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.if_(TY_VOID);
        {
            emit_store_bytes(&mut c, 1, b"null");
            c.i32_const(4);
            c.op(OP_RETURN);
        }
        c.op(OP_END);
        c.local_get(25);
        c.i64_const(0);
        c.op(OP_I64_NE);
        c.if_(TY_VOID);
        {
            emit_store_bytes(&mut c, 1, b"NaN");
            c.i32_const(3);
            c.op(OP_RETURN);
        }
        c.op(OP_END);
        c.local_get(4);
        c.if_(TY_VOID);
        {
            emit_store_bytes(&mut c, 1, b"-inf");
            c.i32_const(4);
            c.op(OP_RETURN);
        }
        c.op(OP_END);
        emit_store_bytes(&mut c, 1, b"inf");
        c.i32_const(3);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // Special: +0.0 / -0.0
    c.local_get(3);
    c.op(OP_I32_EQZ);
    c.local_get(25);
    c.i64_const(0);
    c.op(OP_I64_EQ);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    {
        c.local_get(4);
        c.if_(TY_VOID);
        {
            emit_store_bytes(&mut c, 1, b"-0.0");
            c.i32_const(4);
            c.op(OP_RETURN);
        }
        c.op(OP_END);
        emit_store_bytes(&mut c, 1, b"0.0");
        c.i32_const(3);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // Allocate work buffer and assign BigUInt slots
    c.i32_const(WORK_SIZE);
    c.call(alloc);
    c.local_tee(8);
    c.i32_const(SLOT0);
    c.op(OP_I32_ADD);
    c.local_set(9);
    c.local_get(8);
    c.i32_const(SLOT1);
    c.op(OP_I32_ADD);
    c.local_set(10);
    c.local_get(8);
    c.i32_const(SLOT2);
    c.op(OP_I32_ADD);
    c.local_set(11);
    c.local_get(8);
    c.i32_const(SLOT3);
    c.op(OP_I32_ADD);
    c.local_set(12);
    c.local_get(8);
    c.i32_const(SLOT4);
    c.op(OP_I32_ADD);
    c.local_set(13);
    c.local_get(8);
    c.i32_const(DIGITS_OFF);
    c.op(OP_I32_ADD);
    c.local_set(14);

    // Unpack (m, e, lower_closer)
    c.local_get(3);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    {
        c.local_get(25);
        c.local_set(26);
        c.i32_const(-1074);
        c.local_set(5);
        c.i32_const(0);
        c.local_set(6);
    }
    c.op(OP_ELSE);
    {
        c.local_get(25);
        c.i64_const(1i64 << 52);
        c.op(OP_I64_OR);
        c.local_set(26);
        c.local_get(3);
        c.i32_const(1075);
        c.op(OP_I32_SUB);
        c.local_set(5);
        c.local_get(25);
        c.i64_const(0);
        c.op(OP_I64_EQ);
        c.local_get(3);
        c.i32_const(1);
        c.op(OP_I32_GT_S);
        c.op(OP_I32_AND);
        c.local_set(6);
    }
    c.op(OP_END);

    // even = (m & 1) == 0
    c.local_get(26);
    c.i64_const(1);
    c.op(OP_I64_AND);
    c.i64_const(0);
    c.op(OP_I64_EQ);
    c.local_set(7);

    // Initialize R, S, Mp, Mm
    c.local_get(6);
    c.if_(TY_VOID);
    {
        c.local_get(9);
        c.local_get(26);
        c.i64_const(2);
        c.op(OP_I64_SHL);
        c.call(big.set_u64);
        c.local_get(10);
        c.i64_const(4);
        c.call(big.set_u64);
        c.local_get(11);
        c.i64_const(2);
        c.call(big.set_u64);
        c.local_get(12);
        c.i64_const(1);
        c.call(big.set_u64);
    }
    c.op(OP_ELSE);
    {
        c.local_get(9);
        c.local_get(26);
        c.i64_const(1);
        c.op(OP_I64_SHL);
        c.call(big.set_u64);
        c.local_get(10);
        c.i64_const(2);
        c.call(big.set_u64);
        c.local_get(11);
        c.i64_const(1);
        c.call(big.set_u64);
        c.local_get(12);
        c.i64_const(1);
        c.call(big.set_u64);
    }
    c.op(OP_END);

    c.local_get(5);
    c.i32_const(0);
    c.op(OP_I32_GE_S);
    c.if_(TY_VOID);
    {
        c.local_get(9);
        c.local_get(5);
        c.call(big.shl);
        c.local_get(11);
        c.local_get(5);
        c.call(big.shl);
        c.local_get(12);
        c.local_get(5);
        c.call(big.shl);
    }
    c.op(OP_ELSE);
    {
        c.local_get(10);
        c.i32_const(0);
        c.local_get(5);
        c.op(OP_I32_SUB);
        c.call(big.shl);
    }
    c.op(OP_END);

    // Estimate k = ((bitlen(R) - bitlen(S)) * 78913) >> 18
    c.local_get(9);
    c.call(big.bitlen);
    c.local_get(10);
    c.call(big.bitlen);
    c.op(OP_I32_SUB);
    c.i32_const(78913);
    c.op(OP_I32_MUL);
    c.i32_const(18);
    c.op(OP_I32_SHR_S);
    c.local_tee(15);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    {
        c.local_get(10);
        c.local_get(15);
        c.call(big.mul_pow10);
    }
    c.op(OP_ELSE);
    {
        c.local_get(15);
        c.i32_const(0);
        c.op(OP_I32_LT_S);
        c.if_(TY_VOID);
        {
            c.i32_const(0);
            c.local_get(15);
            c.op(OP_I32_SUB);
            c.local_set(22);
            c.local_get(9);
            c.local_get(22);
            c.call(big.mul_pow10);
            c.local_get(11);
            c.local_get(22);
            c.call(big.mul_pow10);
            c.local_get(12);
            c.local_get(22);
            c.call(big.mul_pow10);
        }
        c.op(OP_END);
    }
    c.op(OP_END);

    // Scale up while (even ? (R + Mp >= S) : (R + Mp > S))
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(13);
        c.local_get(9);
        c.call(big.copy);
        c.local_get(13);
        c.local_get(11);
        c.call(big.add);
        c.local_get(13);
        c.local_get(10);
        c.call(big.cmp);
        c.local_set(23);
        c.local_get(7);
        c.if_(TY_I32);
        c.local_get(23);
        c.i32_const(0);
        c.op(OP_I32_LT_S);
        c.op(OP_ELSE);
        c.local_get(23);
        c.i32_const(0);
        c.op(OP_I32_LE_S);
        c.op(OP_END);
        c.br_if(1);
        c.local_get(10);
        c.i32_const(10);
        c.call(big.mul_u32);
        c.local_get(15);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(15);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Scale down while (even ? (10*(R + Mp) < S) : (10*(R + Mp) <= S))
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(13);
        c.local_get(9);
        c.call(big.copy);
        c.local_get(13);
        c.local_get(11);
        c.call(big.add);
        c.local_get(13);
        c.i32_const(10);
        c.call(big.mul_u32);
        c.local_get(13);
        c.local_get(10);
        c.call(big.cmp);
        c.local_set(23);
        c.local_get(7);
        c.if_(TY_I32);
        c.local_get(23);
        c.i32_const(0);
        c.op(OP_I32_GE_S);
        c.op(OP_ELSE);
        c.local_get(23);
        c.i32_const(0);
        c.op(OP_I32_GT_S);
        c.op(OP_END);
        c.br_if(1);
        c.local_get(9);
        c.i32_const(10);
        c.call(big.mul_u32);
        c.local_get(11);
        c.i32_const(10);
        c.call(big.mul_u32);
        c.local_get(12);
        c.i32_const(10);
        c.call(big.mul_u32);
        c.local_get(15);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_set(15);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);

    c.local_get(15);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_set(16); // first_exp
    c.i32_const(0);
    c.local_set(17); // nd

    // Digit extraction loop
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(9);
        c.i32_const(10);
        c.call(big.mul_u32);
        c.local_get(11);
        c.i32_const(10);
        c.call(big.mul_u32);
        c.local_get(12);
        c.i32_const(10);
        c.call(big.mul_u32);

        // d = floor(R / S); R %= S
        c.i32_const(0);
        c.local_set(18);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        {
            c.local_get(9);
            c.local_get(10);
            c.call(big.cmp);
            c.i32_const(0);
            c.op(OP_I32_LT_S);
            c.br_if(1);
            c.local_get(9);
            c.local_get(10);
            c.call(big.sub);
            c.local_get(18);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(18);
            c.br(0);
        }
        c.op(OP_END);
        c.op(OP_END);

        // low = even ? (R <= Mm) : (R < Mm)
        c.local_get(9);
        c.local_get(12);
        c.call(big.cmp);
        c.local_set(23);
        c.local_get(7);
        c.if_(TY_I32);
        c.local_get(23);
        c.i32_const(0);
        c.op(OP_I32_LE_S);
        c.op(OP_ELSE);
        c.local_get(23);
        c.i32_const(0);
        c.op(OP_I32_LT_S);
        c.op(OP_END);
        c.local_set(19);

        // high = even ? (R + Mp >= S) : (R + Mp > S)
        c.local_get(13);
        c.local_get(9);
        c.call(big.copy);
        c.local_get(13);
        c.local_get(11);
        c.call(big.add);
        c.local_get(13);
        c.local_get(10);
        c.call(big.cmp);
        c.local_set(23);
        c.local_get(7);
        c.if_(TY_I32);
        c.local_get(23);
        c.i32_const(0);
        c.op(OP_I32_GE_S);
        c.op(OP_ELSE);
        c.local_get(23);
        c.i32_const(0);
        c.op(OP_I32_GT_S);
        c.op(OP_END);
        c.local_set(20);

        c.local_get(19);
        c.local_get(20);
        c.op(OP_I32_OR);
        c.op(OP_I32_EQZ);
        c.if_(TY_VOID);
        {
            c.local_get(14);
            c.local_get(17);
            c.op(OP_I32_ADD);
            c.local_get(18);
            c.i32_const(b'0' as i32);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE8, 0, 0);
            c.local_get(17);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(17);
            c.br(1);
        }
        c.op(OP_END);

        c.local_get(19);
        c.local_get(20);
        c.op(OP_I32_EQZ);
        c.op(OP_I32_AND);
        c.if_(TY_VOID);
        {
            c.local_get(14);
            c.local_get(17);
            c.op(OP_I32_ADD);
            c.local_get(18);
            c.i32_const(b'0' as i32);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE8, 0, 0);
            c.local_get(17);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(17);
            c.br(2);
        }
        c.op(OP_END);

        c.local_get(19);
        c.op(OP_I32_EQZ);
        c.local_get(20);
        c.op(OP_I32_AND);
        c.if_(TY_VOID);
        {
            c.local_get(14);
            c.local_get(17);
            c.op(OP_I32_ADD);
            c.local_get(18);
            c.i32_const(b'1' as i32);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE8, 0, 0);
            c.local_get(17);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(17);
            c.br(2);
        }
        c.op(OP_END);

        // Both low && high: pick closer to 2*R vs S, breaking exact ties up to match Rust flt2dec
        c.local_get(13);
        c.local_get(9);
        c.call(big.copy);
        c.local_get(13);
        c.i32_const(1);
        c.call(big.shl);
        c.local_get(13);
        c.local_get(10);
        c.call(big.cmp);
        c.i32_const(0);
        c.op(OP_I32_LT_S);
        c.if_(TY_VOID);
        {
            c.local_get(14);
            c.local_get(17);
            c.op(OP_I32_ADD);
            c.local_get(18);
            c.i32_const(b'0' as i32);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE8, 0, 0);
        }
        c.op(OP_ELSE);
        {
            c.local_get(14);
            c.local_get(17);
            c.op(OP_I32_ADD);
            c.local_get(18);
            c.i32_const(b'1' as i32);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE8, 0, 0);
        }
        c.op(OP_END);
        c.local_get(17);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(17);
        c.br(1);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Trim any trailing '0' digits (keep at least 1)
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(17);
        c.i32_const(1);
        c.op(OP_I32_LE_S);
        c.br_if(1);
        c.local_get(14);
        c.local_get(17);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.i32_const(b'0' as i32);
        c.op(OP_I32_NE);
        c.br_if(1);
        c.local_get(17);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_set(17);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Format pDig[0..nd] with first_exp into out_ptr (pos = local 21)
    c.i32_const(0);
    c.local_set(21);
    c.local_get(4);
    c.if_(TY_VOID);
    {
        c.local_get(1);
        c.i32_const(b'-' as i32);
        c.store(OP_I32_STORE8, 0, 0);
        c.i32_const(1);
        c.local_set(21);
    }
    c.op(OP_END);

    // Decimal if -4 <= first_exp < 16, else scientific
    c.local_get(16);
    c.i32_const(-4);
    c.op(OP_I32_GE_S);
    c.local_get(16);
    c.i32_const(16);
    c.op(OP_I32_LT_S);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    {
        c.local_get(16);
        c.i32_const(0);
        c.op(OP_I32_GE_S);
        c.if_(TY_VOID);
        {
            // int_digits = first_exp + 1 (in local 15)
            c.local_get(16);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(15);
            c.i32_const(0);
            c.local_set(22);
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            {
                c.local_get(22);
                c.local_get(15);
                c.op(OP_I32_GE_S);
                c.br_if(1);
                c.local_get(1);
                c.local_get(21);
                c.op(OP_I32_ADD);
                c.local_get(22);
                c.local_get(17);
                c.op(OP_I32_LT_S);
                c.if_(TY_I32);
                c.local_get(14);
                c.local_get(22);
                c.op(OP_I32_ADD);
                c.load(OP_I32_LOAD8_U, 0, 0);
                c.op(OP_ELSE);
                c.i32_const(b'0' as i32);
                c.op(OP_END);
                c.store(OP_I32_STORE8, 0, 0);
                c.local_get(21);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.local_set(21);
                c.local_get(22);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.local_set(22);
                c.br(0);
            }
            c.op(OP_END);
            c.op(OP_END);

            c.local_get(1);
            c.local_get(21);
            c.op(OP_I32_ADD);
            c.i32_const(b'.' as i32);
            c.store(OP_I32_STORE8, 0, 0);
            c.local_get(21);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(21);

            c.local_get(17);
            c.local_get(15);
            c.op(OP_I32_GT_S);
            c.if_(TY_VOID);
            {
                c.local_get(15);
                c.local_set(22);
                c.block(TY_VOID);
                c.loop_(TY_VOID);
                {
                    c.local_get(22);
                    c.local_get(17);
                    c.op(OP_I32_GE_S);
                    c.br_if(1);
                    c.local_get(1);
                    c.local_get(21);
                    c.op(OP_I32_ADD);
                    c.local_get(14);
                    c.local_get(22);
                    c.op(OP_I32_ADD);
                    c.load(OP_I32_LOAD8_U, 0, 0);
                    c.store(OP_I32_STORE8, 0, 0);
                    c.local_get(21);
                    c.i32_const(1);
                    c.op(OP_I32_ADD);
                    c.local_set(21);
                    c.local_get(22);
                    c.i32_const(1);
                    c.op(OP_I32_ADD);
                    c.local_set(22);
                    c.br(0);
                }
                c.op(OP_END);
                c.op(OP_END);
            }
            c.op(OP_ELSE);
            {
                c.local_get(1);
                c.local_get(21);
                c.op(OP_I32_ADD);
                c.i32_const(b'0' as i32);
                c.store(OP_I32_STORE8, 0, 0);
                c.local_get(21);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.local_set(21);
            }
            c.op(OP_END);
        }
        c.op(OP_ELSE);
        {
            // -4 <= first_exp < 0: "0." + (-first_exp - 1) zeros + digits
            c.local_get(1);
            c.local_get(21);
            c.op(OP_I32_ADD);
            c.i32_const(b'0' as i32);
            c.store(OP_I32_STORE8, 0, 0);
            c.local_get(1);
            c.local_get(21);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.op(OP_I32_ADD);
            c.i32_const(b'.' as i32);
            c.store(OP_I32_STORE8, 0, 0);
            c.local_get(21);
            c.i32_const(2);
            c.op(OP_I32_ADD);
            c.local_set(21);

            c.i32_const(-1);
            c.local_get(16);
            c.op(OP_I32_SUB);
            c.local_set(15); // zero count
            c.i32_const(0);
            c.local_set(22);
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            {
                c.local_get(22);
                c.local_get(15);
                c.op(OP_I32_GE_S);
                c.br_if(1);
                c.local_get(1);
                c.local_get(21);
                c.op(OP_I32_ADD);
                c.i32_const(b'0' as i32);
                c.store(OP_I32_STORE8, 0, 0);
                c.local_get(21);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.local_set(21);
                c.local_get(22);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.local_set(22);
                c.br(0);
            }
            c.op(OP_END);
            c.op(OP_END);

            c.i32_const(0);
            c.local_set(22);
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            {
                c.local_get(22);
                c.local_get(17);
                c.op(OP_I32_GE_S);
                c.br_if(1);
                c.local_get(1);
                c.local_get(21);
                c.op(OP_I32_ADD);
                c.local_get(14);
                c.local_get(22);
                c.op(OP_I32_ADD);
                c.load(OP_I32_LOAD8_U, 0, 0);
                c.store(OP_I32_STORE8, 0, 0);
                c.local_get(21);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.local_set(21);
                c.local_get(22);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.local_set(22);
                c.br(0);
            }
            c.op(OP_END);
            c.op(OP_END);
        }
        c.op(OP_END);
    }
    c.op(OP_ELSE);
    {
        // Scientific: d0 ('.' d1..)? 'e' first_exp
        c.local_get(1);
        c.local_get(21);
        c.op(OP_I32_ADD);
        c.local_get(14);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.store(OP_I32_STORE8, 0, 0);
        c.local_get(21);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(21);

        c.local_get(17);
        c.i32_const(1);
        c.op(OP_I32_GT_S);
        c.if_(TY_VOID);
        {
            c.local_get(1);
            c.local_get(21);
            c.op(OP_I32_ADD);
            c.i32_const(b'.' as i32);
            c.store(OP_I32_STORE8, 0, 0);
            c.local_get(21);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(21);

            c.i32_const(1);
            c.local_set(22);
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            {
                c.local_get(22);
                c.local_get(17);
                c.op(OP_I32_GE_S);
                c.br_if(1);
                c.local_get(1);
                c.local_get(21);
                c.op(OP_I32_ADD);
                c.local_get(14);
                c.local_get(22);
                c.op(OP_I32_ADD);
                c.load(OP_I32_LOAD8_U, 0, 0);
                c.store(OP_I32_STORE8, 0, 0);
                c.local_get(21);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.local_set(21);
                c.local_get(22);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.local_set(22);
                c.br(0);
            }
            c.op(OP_END);
            c.op(OP_END);
        }
        c.op(OP_END);

        c.local_get(1);
        c.local_get(21);
        c.op(OP_I32_ADD);
        c.i32_const(b'e' as i32);
        c.store(OP_I32_STORE8, 0, 0);
        c.local_get(21);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(21);

        c.local_get(16);
        c.i32_const(0);
        c.op(OP_I32_LT_S);
        c.if_(TY_VOID);
        {
            c.local_get(1);
            c.local_get(21);
            c.op(OP_I32_ADD);
            c.i32_const(b'-' as i32);
            c.store(OP_I32_STORE8, 0, 0);
            c.local_get(21);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(21);
            c.i32_const(0);
            c.local_get(16);
            c.op(OP_I32_SUB);
            c.local_set(16);
        }
        c.op(OP_END);

        // Emit positive exponent (1..324) using pDig+32 as scratch
        c.i32_const(0);
        c.local_set(22);
        c.loop_(TY_VOID);
        {
            c.local_get(14);
            c.i32_const(32);
            c.op(OP_I32_ADD);
            c.local_get(22);
            c.op(OP_I32_ADD);
            c.local_get(16);
            c.i32_const(10);
            c.op(OP_I32_REM_U);
            c.i32_const(b'0' as i32);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE8, 0, 0);
            c.local_get(16);
            c.i32_const(10);
            c.op(OP_I32_DIV_U);
            c.local_set(16);
            c.local_get(22);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(22);
            c.local_get(16);
            c.br_if(0);
        }
        c.op(OP_END);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        {
            c.local_get(22);
            c.op(OP_I32_EQZ);
            c.br_if(1);
            c.local_get(22);
            c.i32_const(1);
            c.op(OP_I32_SUB);
            c.local_set(22);
            c.local_get(1);
            c.local_get(21);
            c.op(OP_I32_ADD);
            c.local_get(14);
            c.i32_const(32);
            c.op(OP_I32_ADD);
            c.local_get(22);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD8_U, 0, 0);
            c.store(OP_I32_STORE8, 0, 0);
            c.local_get(21);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(21);
            c.br(0);
        }
        c.op(OP_END);
        c.op(OP_END);
    }
    c.op(OP_END);

    c.local_get(8);
    c.call(free);
    c.local_get(21);
    c.finish_body(&[(21, TY_I32), (3, TY_I64)])
}

fn emit_alloc_static_text(c: &mut Code, alloc: u32, out_local: u32, bytes: &[u8]) {
    c.i32_const(12 + bytes.len() as i32);
    c.call(alloc);
    c.local_tee(out_local);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(out_local);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(out_local);
    c.i32_const(bytes.len() as i32);
    c.store(OP_I32_STORE, 2, 8);
    for (i, &b) in bytes.iter().enumerate() {
        c.local_get(out_local);
        c.i32_const(i32::from(b));
        c.store(OP_I32_STORE8, 0, (12 + i) as u32);
    }
    c.local_get(out_local);
    c.op(OP_RETURN);
}

/// Exact `text_of_f64_fixed(x, decimals)` matching Rust `format!("{:.*}", decimals, x)` with `-0` normalized.
fn build_text_of_f64_fixed(alloc: u32, free: u32, memcpy: u32, big: BigFns) -> Vec<u8> {
    // params: 0: x (f64), 1: decimals (i64) -> i32 (Text)
    // locals i32:
    //   2: dec, 3: raw_exp, 4: neg, 5: e, 6: work, 7: pN, 8: s, 9: bl,
    //   10: sw, 11: sb, 12: len, 13: new_len, 14: j, 15: half_bit, 16: sticky,
    //   17: lsb_q, 18: hw, 19: hb, 20: pos, 21: end, 22: is_nz, 23: out
    // locals i64:
    //   24: bits, 25: raw_frac, 26: m
    let mut c = Code::new();

    // Check 0 <= decimals <= 17
    c.local_get(1);
    c.i64_const(0);
    c.op(OP_I64_LT_S);
    c.local_get(1);
    c.i64_const(17);
    c.op(OP_I64_GT_S);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);

    c.local_get(1);
    c.op(OP_I32_WRAP_I64);
    c.local_set(2);

    c.local_get(0);
    c.op(OP_I64_REINTERPRET_F64);
    c.local_tee(24);
    c.i64_const(52);
    c.op(OP_I64_SHR_U);
    c.i64_const(0x7ff);
    c.op(OP_I64_AND);
    c.op(OP_I32_WRAP_I64);
    c.local_set(3);

    c.local_get(24);
    c.i64_const(0x000f_ffff_ffff_ffff_u64 as i64);
    c.op(OP_I64_AND);
    c.local_set(25);

    c.local_get(24);
    c.i64_const(63);
    c.op(OP_I64_SHR_U);
    c.op(OP_I32_WRAP_I64);
    c.local_set(4);

    // Non-finite
    c.local_get(3);
    c.i32_const(0x7ff);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(25);
        c.i64_const(0);
        c.op(OP_I64_NE);
        c.if_(TY_VOID);
        emit_alloc_static_text(&mut c, alloc, 23, b"NaN");
        c.op(OP_END);
        c.local_get(4);
        c.if_(TY_VOID);
        emit_alloc_static_text(&mut c, alloc, 23, b"-inf");
        c.op(OP_END);
        emit_alloc_static_text(&mut c, alloc, 23, b"inf");
    }
    c.op(OP_END);

    c.i32_const(WORK_SIZE);
    c.call(alloc);
    c.local_tee(6);
    c.local_set(7); // pN = work + 0

    // Zero check
    c.local_get(3);
    c.op(OP_I32_EQZ);
    c.local_get(25);
    c.i64_const(0);
    c.op(OP_I64_EQ);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    {
        c.local_get(7);
        c.i32_const(0);
        c.store(OP_I32_STORE, 2, 0);
    }
    c.op(OP_ELSE);
    {
        c.local_get(3);
        c.op(OP_I32_EQZ);
        c.if_(TY_VOID);
        {
            c.local_get(25);
            c.local_set(26);
            c.i32_const(-1074);
            c.local_set(5);
        }
        c.op(OP_ELSE);
        {
            c.local_get(25);
            c.i64_const(1i64 << 52);
            c.op(OP_I64_OR);
            c.local_set(26);
            c.local_get(3);
            c.i32_const(1075);
            c.op(OP_I32_SUB);
            c.local_set(5);
        }
        c.op(OP_END);

        c.local_get(7);
        c.local_get(26);
        c.call(big.set_u64);
        c.local_get(2);
        c.if_(TY_VOID);
        {
            c.local_get(7);
            c.local_get(2);
            c.call(big.mul_pow10);
        }
        c.op(OP_END);

        c.local_get(5);
        c.i32_const(0);
        c.op(OP_I32_GE_S);
        c.if_(TY_VOID);
        {
            c.local_get(7);
            c.local_get(5);
            c.call(big.shl);
        }
        c.op(OP_ELSE);
        {
            // s = -e > 0; exact round_to_even(pN / 2^s)
            c.i32_const(0);
            c.local_get(5);
            c.op(OP_I32_SUB);
            c.local_set(8);
            c.local_get(7);
            c.call(big.bitlen);
            c.local_set(9);
            c.local_get(8);
            c.local_get(9);
            c.op(OP_I32_GT_S);
            c.if_(TY_VOID);
            {
                // pN / 2^s < 0.5 strictly
                c.local_get(7);
                c.i32_const(0);
                c.store(OP_I32_STORE, 2, 0);
            }
            c.op(OP_ELSE);
            {
                c.local_get(7);
                c.load(OP_I32_LOAD, 2, 0);
                c.local_set(12);

                // half_bit = bit(pN, s - 1)
                c.local_get(8);
                c.i32_const(1);
                c.op(OP_I32_SUB);
                c.local_tee(14);
                c.i32_const(5);
                c.op(OP_I32_SHR_U);
                c.local_set(18); // hw
                c.local_get(14);
                c.i32_const(31);
                c.op(OP_I32_AND);
                c.local_set(19); // hb
                c.local_get(18);
                c.local_get(12);
                c.op(OP_I32_LT_S);
                c.if_(TY_I32);
                emit_limb_addr(&mut c, 7, 18);
                c.load(OP_I32_LOAD, 2, 0);
                c.local_get(19);
                c.op(OP_I32_SHR_U);
                c.i32_const(1);
                c.op(OP_I32_AND);
                c.op(OP_ELSE);
                c.i32_const(0);
                c.op(OP_END);
                c.local_set(15);

                // sticky = any bit < (s - 1) is 1
                c.i32_const(0);
                c.local_set(16);
                c.i32_const(0);
                c.local_set(14);
                c.block(TY_VOID);
                c.loop_(TY_VOID);
                {
                    c.local_get(14);
                    c.local_get(18);
                    c.op(OP_I32_GE_S);
                    c.local_get(14);
                    c.local_get(12);
                    c.op(OP_I32_GE_S);
                    c.op(OP_I32_OR);
                    c.br_if(1);
                    emit_limb_addr(&mut c, 7, 14);
                    c.load(OP_I32_LOAD, 2, 0);
                    c.if_(TY_VOID);
                    c.i32_const(1);
                    c.local_set(16);
                    c.op(OP_END);
                    c.local_get(14);
                    c.i32_const(1);
                    c.op(OP_I32_ADD);
                    c.local_set(14);
                    c.br(0);
                }
                c.op(OP_END);
                c.op(OP_END);
                c.local_get(19);
                c.i32_const(0);
                c.op(OP_I32_GT_S);
                c.local_get(18);
                c.local_get(12);
                c.op(OP_I32_LT_S);
                c.op(OP_I32_AND);
                c.if_(TY_VOID);
                {
                    emit_limb_addr(&mut c, 7, 18);
                    c.load(OP_I32_LOAD, 2, 0);
                    c.i32_const(1);
                    c.local_get(19);
                    c.op(OP_I32_SHL);
                    c.i32_const(1);
                    c.op(OP_I32_SUB);
                    c.op(OP_I32_AND);
                    c.if_(TY_VOID);
                    c.i32_const(1);
                    c.local_set(16);
                    c.op(OP_END);
                }
                c.op(OP_END);

                // lsb_q = bit(pN, s)
                c.local_get(8);
                c.i32_const(5);
                c.op(OP_I32_SHR_U);
                c.local_set(10); // sw
                c.local_get(8);
                c.i32_const(31);
                c.op(OP_I32_AND);
                c.local_set(11); // sb
                c.local_get(10);
                c.local_get(12);
                c.op(OP_I32_LT_S);
                c.if_(TY_I32);
                emit_limb_addr(&mut c, 7, 10);
                c.load(OP_I32_LOAD, 2, 0);
                c.local_get(11);
                c.op(OP_I32_SHR_U);
                c.i32_const(1);
                c.op(OP_I32_AND);
                c.op(OP_ELSE);
                c.i32_const(0);
                c.op(OP_END);
                c.local_set(17);

                // Shift pN right by s = sw*32 + sb
                c.local_get(12);
                c.local_get(10);
                c.op(OP_I32_SUB);
                c.local_tee(13);
                c.i32_const(0);
                c.op(OP_I32_LE_S);
                c.if_(TY_VOID);
                {
                    c.local_get(7);
                    c.i32_const(0);
                    c.store(OP_I32_STORE, 2, 0);
                }
                c.op(OP_ELSE);
                {
                    c.i32_const(0);
                    c.local_set(14);
                    c.block(TY_VOID);
                    c.loop_(TY_VOID);
                    {
                        c.local_get(14);
                        c.local_get(13);
                        c.op(OP_I32_GE_S);
                        c.br_if(1);
                        c.local_get(14);
                        c.local_get(10);
                        c.op(OP_I32_ADD);
                        c.local_set(18);
                        emit_limb_addr(&mut c, 7, 14);
                        emit_limb_addr(&mut c, 7, 18);
                        c.load(OP_I32_LOAD, 2, 0);
                        c.local_get(11);
                        c.op(OP_I32_SHR_U);
                        c.local_get(11);
                        c.i32_const(0);
                        c.op(OP_I32_GT_S);
                        c.local_get(18);
                        c.i32_const(1);
                        c.op(OP_I32_ADD);
                        c.local_tee(19);
                        c.local_get(12);
                        c.op(OP_I32_LT_S);
                        c.op(OP_I32_AND);
                        c.if_(TY_I32);
                        {
                            emit_limb_addr(&mut c, 7, 19);
                            c.load(OP_I32_LOAD, 2, 0);
                            c.i32_const(32);
                            c.local_get(11);
                            c.op(OP_I32_SUB);
                            c.op(OP_I32_SHL);
                        }
                        c.op(OP_ELSE);
                        c.i32_const(0);
                        c.op(OP_END);
                        c.op(OP_I32_OR);
                        c.store(OP_I32_STORE, 2, 0);
                        c.local_get(14);
                        c.i32_const(1);
                        c.op(OP_I32_ADD);
                        c.local_set(14);
                        c.br(0);
                    }
                    c.op(OP_END);
                    c.op(OP_END);

                    // Strip leading zero limbs
                    c.block(TY_VOID);
                    c.loop_(TY_VOID);
                    {
                        c.local_get(13);
                        c.op(OP_I32_EQZ);
                        c.br_if(1);
                        c.local_get(13);
                        c.i32_const(1);
                        c.op(OP_I32_SUB);
                        c.local_set(14);
                        emit_limb_addr(&mut c, 7, 14);
                        c.load(OP_I32_LOAD, 2, 0);
                        c.if_(TY_VOID);
                        c.br(2);
                        c.op(OP_END);
                        c.local_get(14);
                        c.local_set(13);
                        c.br(0);
                    }
                    c.op(OP_END);
                    c.op(OP_END);
                    c.local_get(7);
                    c.local_get(13);
                    c.store(OP_I32_STORE, 2, 0);
                }
                c.op(OP_END);

                // Round to nearest-even: if half_bit && (sticky || lsb_q) { pN += 1 }
                c.local_get(15);
                c.local_get(16);
                c.local_get(17);
                c.op(OP_I32_OR);
                c.op(OP_I32_AND);
                c.if_(TY_VOID);
                {
                    c.local_get(7);
                    c.i32_const(1);
                    c.call(big.add_u32);
                }
                c.op(OP_END);
            }
            c.op(OP_END);
        }
        c.op(OP_END);
    }
    c.op(OP_END);

    // Record whether rounded integer is non-zero (for -0 normalization)
    c.local_get(7);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(0);
    c.op(OP_I32_NE);
    c.local_set(22);

    // Extract digits backwards from work + 2550
    c.local_get(6);
    c.i32_const(2550);
    c.op(OP_I32_ADD);
    c.local_tee(21);
    c.local_set(20);

    c.local_get(2);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    {
        c.i32_const(0);
        c.local_set(14);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        {
            c.local_get(14);
            c.local_get(2);
            c.op(OP_I32_GE_S);
            c.br_if(1);
            c.local_get(20);
            c.i32_const(1);
            c.op(OP_I32_SUB);
            c.local_tee(20);
            c.local_get(7);
            c.i32_const(10);
            c.call(big.div_u32);
            c.i32_const(b'0' as i32);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE8, 0, 0);
            c.local_get(14);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(14);
            c.br(0);
        }
        c.op(OP_END);
        c.op(OP_END);
        c.local_get(20);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_tee(20);
        c.i32_const(b'.' as i32);
        c.store(OP_I32_STORE8, 0, 0);
    }
    c.op(OP_END);

    // Integer part (at least 1 digit)
    c.loop_(TY_VOID);
    {
        c.local_get(20);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_tee(20);
        c.local_get(7);
        c.i32_const(10);
        c.call(big.div_u32);
        c.i32_const(b'0' as i32);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE8, 0, 0);
        c.local_get(7);
        c.load(OP_I32_LOAD, 2, 0);
        c.br_if(0);
    }
    c.op(OP_END);

    c.local_get(4);
    c.local_get(22);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    {
        c.local_get(20);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_tee(20);
        c.i32_const(b'-' as i32);
        c.store(OP_I32_STORE8, 0, 0);
    }
    c.op(OP_END);

    // Allocate Text and copy
    c.local_get(21);
    c.local_get(20);
    c.op(OP_I32_SUB);
    c.local_set(12);
    c.i32_const(12);
    c.local_get(12);
    c.op(OP_I32_ADD);
    c.call(alloc);
    c.local_tee(23);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(23);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(23);
    c.local_get(12);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(23);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(20);
    c.local_get(12);
    c.call(memcpy);
    c.local_get(6);
    c.call(free);
    c.local_get(23);
    c.finish_body(&[(22, TY_I32), (3, TY_I64)])
}

fn emit_check_ascii_word(c: &mut Code, ptr: u32, start: u32, word: &[u8]) {
    c.i32_const(1);
    for (k, &b) in word.iter().enumerate() {
        c.local_get(ptr);
        c.local_get(start);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, k as u32);
        c.i32_const(0x20);
        c.op(OP_I32_OR);
        c.i32_const(i32::from(b));
        c.op(OP_I32_EQ);
        c.op(OP_I32_AND);
    }
}

/// Exact decimal-to-binary IEEE-754 `F64` parser for `[ptr .. ptr + len]`.
/// When `allow_special != 0`, accepts leading `+`, `inf`, `infinity`, `nan` (any ASCII case).
/// Writes result to `[out_f64_ptr]` and returns 1 on success, 0 on syntax error.
fn build_parse_f64_bytes(alloc: u32, free: u32, big: BigFns) -> Vec<u8> {
    // params: 0: ptr, 1: len, 2: allow_special, 3: out_f64_ptr -> i32
    // locals i32:
    //   4: i, 5: neg, 6: ch, 7: sig_digits, 8: (spare), 9: extra_nz, 10: has_digit,
    //   11: exp_neg, 12: (spare), 13: exp_digits, 14: start_i, 15: work,
    //   16: pNum, 17: pDen, 18: pTmp, 19: total_exp, 20: target_e, 21: shift,
    //   22: chunk, 23: chunk_pow, 24: step, 25: cmp, 26: in_frac
    // locals i64:
    //   27: sig, 28: q, 29: bits, 30: exp10_64, 31: exp_val_64, 32: total_exp_64, 33: sci_exp_64
    // locals f64:
    //   34: p10, 35: val
    let mut c = Code::new();

    c.local_get(1);
    c.i32_const(0);
    c.op(OP_I32_LE_S);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    // Optional sign
    c.i32_const(0);
    c.local_set(4);
    c.i32_const(0);
    c.local_set(5);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_tee(6);
    c.i32_const(b'-' as i32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.i32_const(1);
        c.local_set(5);
        c.i32_const(1);
        c.local_set(4);
    }
    c.op(OP_ELSE);
    {
        c.local_get(6);
        c.i32_const(b'+' as i32);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        {
            c.local_get(2);
            c.op(OP_I32_EQZ);
            c.if_(TY_VOID);
            c.i32_const(0);
            c.op(OP_RETURN);
            c.op(OP_END);
            c.i32_const(1);
            c.local_set(4);
        }
        c.op(OP_END);
    }
    c.op(OP_END);

    c.local_get(4);
    c.local_get(1);
    c.op(OP_I32_GE_S);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(4);
    c.local_set(14); // start_i (right after optional sign)

    // Special values when allow_special != 0: nan, inf, infinity (case-insensitive)
    c.local_get(2);
    c.if_(TY_VOID);
    {
        c.local_get(1);
        c.local_get(4);
        c.op(OP_I32_SUB);
        c.local_set(25); // remaining len
        c.local_get(25);
        c.i32_const(3);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        {
            emit_check_ascii_word(&mut c, 0, 4, b"nan");
            c.if_(TY_VOID);
            {
                c.local_get(3);
                c.f64_const(f64::NAN);
                c.store(OP_F64_STORE, 3, 0);
                c.i32_const(1);
                c.op(OP_RETURN);
            }
            c.op(OP_END);
            emit_check_ascii_word(&mut c, 0, 4, b"inf");
            c.if_(TY_VOID);
            {
                c.local_get(3);
                c.local_get(5);
                c.if_(TY_F64);
                c.f64_const(f64::NEG_INFINITY);
                c.op(OP_ELSE);
                c.f64_const(f64::INFINITY);
                c.op(OP_END);
                c.store(OP_F64_STORE, 3, 0);
                c.i32_const(1);
                c.op(OP_RETURN);
            }
            c.op(OP_END);
        }
        c.op(OP_END);
        c.local_get(25);
        c.i32_const(8);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        {
            emit_check_ascii_word(&mut c, 0, 4, b"infinity");
            c.if_(TY_VOID);
            {
                c.local_get(3);
                c.local_get(5);
                c.if_(TY_F64);
                c.f64_const(f64::NEG_INFINITY);
                c.op(OP_ELSE);
                c.f64_const(f64::INFINITY);
                c.op(OP_END);
                c.store(OP_F64_STORE, 3, 0);
                c.i32_const(1);
                c.op(OP_RETURN);
            }
            c.op(OP_END);
        }
        c.op(OP_END);
    }
    c.op(OP_END);

    // First pass: validate decimal syntax & collect up to 19 significant digits into `sig`
    c.i64_const(0);
    c.local_set(27);
    c.i32_const(0);
    c.local_set(7); // sig_digits
    c.i64_const(0);
    c.local_set(30); // exp10_64
    c.i32_const(0);
    c.local_set(9); // extra_nz
    c.i32_const(0);
    c.local_set(10); // has_digit

    // Integer digits
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(4);
        c.local_get(1);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(0);
        c.local_get(4);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.local_tee(6);
        c.i32_const(b'0' as i32);
        c.op(OP_I32_LT_S);
        c.local_get(6);
        c.i32_const(b'9' as i32);
        c.op(OP_I32_GT_S);
        c.op(OP_I32_OR);
        c.br_if(1);

        c.i32_const(1);
        c.local_set(10);
        c.local_get(6);
        c.i32_const(b'0' as i32);
        c.op(OP_I32_SUB);
        c.local_set(6);

        c.local_get(7);
        c.op(OP_I32_EQZ);
        c.local_get(6);
        c.op(OP_I32_EQZ);
        c.op(OP_I32_AND);
        c.op(OP_I32_EQZ);
        c.if_(TY_VOID);
        {
            c.local_get(7);
            c.i32_const(19);
            c.op(OP_I32_LT_S);
            c.if_(TY_VOID);
            {
                c.local_get(27);
                c.i64_const(10);
                c.op(OP_I64_MUL);
                c.local_get(6);
                c.op(OP_I64_EXTEND_I32_U);
                c.op(OP_I64_ADD);
                c.local_set(27);
                c.local_get(7);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.local_set(7);
            }
            c.op(OP_ELSE);
            {
                c.local_get(30);
                c.i64_const(1);
                c.op(OP_I64_ADD);
                c.local_set(30);
                c.local_get(6);
                c.if_(TY_VOID);
                c.i32_const(1);
                c.local_set(9);
                c.op(OP_END);
            }
            c.op(OP_END);
        }
        c.op(OP_END);

        c.local_get(4);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(4);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Optional fractional part '.'
    c.local_get(4);
    c.local_get(1);
    c.op(OP_I32_LT_S);
    c.if_(TY_VOID);
    c.local_get(0);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.i32_const(b'.' as i32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(4);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(4);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        {
            c.local_get(4);
            c.local_get(1);
            c.op(OP_I32_GE_S);
            c.br_if(1);
            c.local_get(0);
            c.local_get(4);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD8_U, 0, 0);
            c.local_tee(6);
            c.i32_const(b'0' as i32);
            c.op(OP_I32_LT_S);
            c.local_get(6);
            c.i32_const(b'9' as i32);
            c.op(OP_I32_GT_S);
            c.op(OP_I32_OR);
            c.br_if(1);

            c.i32_const(1);
            c.local_set(10);
            c.local_get(6);
            c.i32_const(b'0' as i32);
            c.op(OP_I32_SUB);
            c.local_set(6);

            c.local_get(7);
            c.i32_const(19);
            c.op(OP_I32_LT_S);
            c.if_(TY_VOID);
            {
                c.local_get(30);
                c.i64_const(1);
                c.op(OP_I64_SUB);
                c.local_set(30);
                c.local_get(7);
                c.op(OP_I32_EQZ);
                c.local_get(6);
                c.op(OP_I32_EQZ);
                c.op(OP_I32_AND);
                c.op(OP_I32_EQZ);
                c.if_(TY_VOID);
                {
                    c.local_get(27);
                    c.i64_const(10);
                    c.op(OP_I64_MUL);
                    c.local_get(6);
                    c.op(OP_I64_EXTEND_I32_U);
                    c.op(OP_I64_ADD);
                    c.local_set(27);
                    c.local_get(7);
                    c.i32_const(1);
                    c.op(OP_I32_ADD);
                    c.local_set(7);
                }
                c.op(OP_END);
            }
            c.op(OP_ELSE);
            {
                c.local_get(6);
                c.if_(TY_VOID);
                c.i32_const(1);
                c.local_set(9);
                c.op(OP_END);
            }
            c.op(OP_END);

            c.local_get(4);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(4);
            c.br(0);
        }
        c.op(OP_END);
        c.op(OP_END);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Must have at least one digit
    c.local_get(10);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    // Optional exponent [eE][+-]?[0-9]+
    c.i32_const(0);
    c.local_set(11); // exp_neg
    c.i64_const(0);
    c.local_set(31); // exp_val_64
    c.local_get(4);
    c.local_get(1);
    c.op(OP_I32_LT_S);
    c.if_(TY_VOID);
    c.local_get(0);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_tee(6);
    c.i32_const(b'e' as i32);
    c.op(OP_I32_EQ);
    c.local_get(6);
    c.i32_const(b'E' as i32);
    c.op(OP_I32_EQ);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    {
        c.local_get(4);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_tee(4);
        c.local_get(1);
        c.op(OP_I32_LT_S);
        c.if_(TY_VOID);
        {
            c.local_get(0);
            c.local_get(4);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD8_U, 0, 0);
            c.local_tee(6);
            c.i32_const(b'-' as i32);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            {
                c.i32_const(1);
                c.local_set(11);
                c.local_get(4);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.local_set(4);
            }
            c.op(OP_ELSE);
            {
                c.local_get(6);
                c.i32_const(b'+' as i32);
                c.op(OP_I32_EQ);
                c.if_(TY_VOID);
                c.local_get(4);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.local_set(4);
                c.op(OP_END);
            }
            c.op(OP_END);
        }
        c.op(OP_END);

        c.i32_const(0);
        c.local_set(13); // exp_digits
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        {
            c.local_get(4);
            c.local_get(1);
            c.op(OP_I32_GE_S);
            c.br_if(1);
            c.local_get(0);
            c.local_get(4);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD8_U, 0, 0);
            c.local_tee(6);
            c.i32_const(b'0' as i32);
            c.op(OP_I32_LT_S);
            c.local_get(6);
            c.i32_const(b'9' as i32);
            c.op(OP_I32_GT_S);
            c.op(OP_I32_OR);
            c.br_if(1);
            c.local_get(31);
            c.i64_const(1_000_000_000_000);
            c.op(OP_I64_LT_S);
            c.if_(TY_VOID);
            {
                c.local_get(31);
                c.i64_const(10);
                c.op(OP_I64_MUL);
                c.local_get(6);
                c.i32_const(b'0' as i32);
                c.op(OP_I32_SUB);
                c.op(OP_I64_EXTEND_I32_U);
                c.op(OP_I64_ADD);
                c.local_set(31);
            }
            c.op(OP_END);
            c.i32_const(1);
            c.local_set(13);
            c.local_get(4);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(4);
            c.br(0);
        }
        c.op(OP_END);
        c.op(OP_END);
        c.local_get(13);
        c.op(OP_I32_EQZ);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Must consume entire slice
    c.local_get(4);
    c.local_get(1);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    // Signed parsed exponent into local 31 (i64)
    c.local_get(11);
    c.if_(TY_VOID);
    c.i64_const(0);
    c.local_get(31);
    c.op(OP_I64_SUB);
    c.local_set(31);
    c.op(OP_END);

    // Zero significand -> ±0.0
    c.local_get(27);
    c.i64_const(0);
    c.op(OP_I64_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(3);
        c.local_get(5);
        c.if_(TY_F64);
        c.f64_const(-0.0);
        c.op(OP_ELSE);
        c.f64_const(0.0);
        c.op(OP_END);
        c.store(OP_F64_STORE, 3, 0);
        c.i32_const(1);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // total_exp_64 = exp10_64 + parsed_exp_64
    c.local_get(30);
    c.local_get(31);
    c.op(OP_I64_ADD);
    c.local_set(32);

    // sci_exp_64 = total_exp_64 + sig_digits - 1
    c.local_get(32);
    c.local_get(7);
    c.op(OP_I64_EXTEND_I32_S);
    c.op(OP_I64_ADD);
    c.i64_const(1);
    c.op(OP_I64_SUB);
    c.local_tee(33);
    c.i64_const(309);
    c.op(OP_I64_GT_S);
    c.if_(TY_VOID);
    {
        c.local_get(3);
        c.local_get(5);
        c.if_(TY_F64);
        c.f64_const(f64::NEG_INFINITY);
        c.op(OP_ELSE);
        c.f64_const(f64::INFINITY);
        c.op(OP_END);
        c.store(OP_F64_STORE, 3, 0);
        c.i32_const(1);
        c.op(OP_RETURN);
    }
    c.op(OP_END);
    c.local_get(33);
    c.i64_const(-326);
    c.op(OP_I64_LT_S);
    c.if_(TY_VOID);
    {
        c.local_get(3);
        c.local_get(5);
        c.if_(TY_F64);
        c.f64_const(-0.0);
        c.op(OP_ELSE);
        c.f64_const(0.0);
        c.op(OP_END);
        c.store(OP_F64_STORE, 3, 0);
        c.i32_const(1);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // sci_exp_64 is in [-326, 309] and sig_digits <= 19, so total_exp_64 fits in i32
    c.local_get(32);
    c.op(OP_I32_WRAP_I64);
    c.local_set(19);

    // Tier 1 exact fast path: !extra_nz && sig < 2^53 && -22 <= total_exp <= 22
    c.local_get(9);
    c.op(OP_I32_EQZ);
    c.local_get(27);
    c.i64_const(1i64 << 53);
    c.op(OP_I64_LT_U);
    c.op(OP_I32_AND);
    c.local_get(19);
    c.i32_const(-22);
    c.op(OP_I32_GE_S);
    c.op(OP_I32_AND);
    c.local_get(19);
    c.i32_const(22);
    c.op(OP_I32_LE_S);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    {
        c.local_get(27);
        c.op(OP_F64_CONVERT_I64_U);
        c.local_set(35);
        c.f64_const(1.0);
        c.local_set(34);
        c.local_get(19);
        c.i32_const(0);
        c.op(OP_I32_LT_S);
        c.if_(TY_I32);
        c.i32_const(0);
        c.local_get(19);
        c.op(OP_I32_SUB);
        c.op(OP_ELSE);
        c.local_get(19);
        c.op(OP_END);
        c.local_set(24);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        {
            c.local_get(24);
            c.op(OP_I32_EQZ);
            c.br_if(1);
            c.local_get(34);
            c.f64_const(10.0);
            c.op(OP_F64_MUL);
            c.local_set(34);
            c.local_get(24);
            c.i32_const(1);
            c.op(OP_I32_SUB);
            c.local_set(24);
            c.br(0);
        }
        c.op(OP_END);
        c.op(OP_END);
        c.local_get(19);
        c.i32_const(0);
        c.op(OP_I32_GE_S);
        c.if_(TY_VOID);
        c.local_get(35);
        c.local_get(34);
        c.op(OP_F64_MUL);
        c.local_set(35);
        c.op(OP_ELSE);
        c.local_get(35);
        c.local_get(34);
        c.op(OP_F64_DIV);
        c.local_set(35);
        c.op(OP_END);
        c.local_get(5);
        c.if_(TY_VOID);
        c.local_get(35);
        c.op(OP_F64_NEG);
        c.local_set(35);
        c.op(OP_END);
        c.local_get(3);
        c.local_get(35);
        c.store(OP_F64_STORE, 3, 0);
        c.i32_const(1);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // Tier 2: Exact BigInt conversion
    c.i32_const(WORK_SIZE);
    c.call(alloc);
    c.local_tee(15);
    c.i32_const(SLOT0);
    c.op(OP_I32_ADD);
    c.local_set(16); // pNum
    c.local_get(15);
    c.i32_const(SLOT1);
    c.op(OP_I32_ADD);
    c.local_set(17); // pDen
    c.local_get(15);
    c.i32_const(SLOT2);
    c.op(OP_I32_ADD);
    c.local_set(18); // pTmp

    c.local_get(16);
    c.i64_const(0);
    c.call(big.set_u64);
    c.local_get(17);
    c.i64_const(1);
    c.call(big.set_u64);

    // Re-scan [start_i .. len] collecting up to 768 significant digits into pNum
    c.local_get(14);
    c.local_set(4);
    c.i32_const(0);
    c.local_set(7); // sig_digits
    c.i64_const(0);
    c.local_set(30); // big_exp10_64 (before adding parsed exp local 31)
    c.i32_const(0);
    c.local_set(9); // trunc_nz
    c.i32_const(0);
    c.local_set(22); // chunk
    c.i32_const(1);
    c.local_set(23); // chunk_pow
    c.i32_const(0);
    c.local_set(26); // in_frac

    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(4);
        c.local_get(1);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(0);
        c.local_get(4);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.local_tee(6);
        c.i32_const(b'e' as i32);
        c.op(OP_I32_EQ);
        c.local_get(6);
        c.i32_const(b'E' as i32);
        c.op(OP_I32_EQ);
        c.op(OP_I32_OR);
        c.br_if(1);

        c.local_get(6);
        c.i32_const(b'.' as i32);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        {
            c.i32_const(1);
            c.local_set(26);
        }
        c.op(OP_ELSE);
        {
            c.local_get(6);
            c.i32_const(b'0' as i32);
            c.op(OP_I32_SUB);
            c.local_set(6);

            c.local_get(7);
            c.i32_const(768);
            c.op(OP_I32_LT_S);
            c.if_(TY_VOID);
            {
                c.local_get(26);
                c.if_(TY_VOID);
                c.local_get(30);
                c.i64_const(1);
                c.op(OP_I64_SUB);
                c.local_set(30);
                c.op(OP_END);

                c.local_get(7);
                c.op(OP_I32_EQZ);
                c.local_get(6);
                c.op(OP_I32_EQZ);
                c.op(OP_I32_AND);
                c.op(OP_I32_EQZ);
                c.if_(TY_VOID);
                {
                    c.local_get(22);
                    c.i32_const(10);
                    c.op(OP_I32_MUL);
                    c.local_get(6);
                    c.op(OP_I32_ADD);
                    c.local_set(22);
                    c.local_get(23);
                    c.i32_const(10);
                    c.op(OP_I32_MUL);
                    c.local_set(23);
                    c.local_get(7);
                    c.i32_const(1);
                    c.op(OP_I32_ADD);
                    c.local_set(7);

                    c.local_get(23);
                    c.i32_const(1_000_000_000);
                    c.op(OP_I32_EQ);
                    c.if_(TY_VOID);
                    {
                        c.local_get(16);
                        c.local_get(23);
                        c.call(big.mul_u32);
                        c.local_get(16);
                        c.local_get(22);
                        c.call(big.add_u32);
                        c.i32_const(0);
                        c.local_set(22);
                        c.i32_const(1);
                        c.local_set(23);
                    }
                    c.op(OP_END);
                }
                c.op(OP_END);
            }
            c.op(OP_ELSE);
            {
                c.local_get(26);
                c.op(OP_I32_EQZ);
                c.if_(TY_VOID);
                c.local_get(30);
                c.i64_const(1);
                c.op(OP_I64_ADD);
                c.local_set(30);
                c.op(OP_END);
                c.local_get(6);
                c.if_(TY_VOID);
                c.i32_const(1);
                c.local_set(9);
                c.op(OP_END);
            }
            c.op(OP_END);
        }
        c.op(OP_END);

        c.local_get(4);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(4);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Flush remaining digit chunk
    c.local_get(23);
    c.i32_const(1);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    {
        c.local_get(16);
        c.local_get(23);
        c.call(big.mul_u32);
        c.local_get(16);
        c.local_get(22);
        c.call(big.add_u32);
    }
    c.op(OP_END);

    // Sticky digit if any non-zero digit was truncated past 768
    c.local_get(9);
    c.if_(TY_VOID);
    {
        c.local_get(16);
        c.i32_const(10);
        c.call(big.mul_u32);
        c.local_get(16);
        c.i32_const(1);
        c.call(big.add_u32);
        c.local_get(30);
        c.i64_const(1);
        c.op(OP_I64_SUB);
        c.local_set(30);
    }
    c.op(OP_END);

    // total_exp = (big_exp10_64 + parsed_exp_64) as i32 (in [-1095, 309])
    c.local_get(30);
    c.local_get(31);
    c.op(OP_I64_ADD);
    c.op(OP_I32_WRAP_I64);
    c.local_set(19);

    c.local_get(19);
    c.i32_const(0);
    c.op(OP_I32_GE_S);
    c.if_(TY_VOID);
    {
        c.local_get(16);
        c.local_get(19);
        c.call(big.mul_pow5);
    }
    c.op(OP_ELSE);
    {
        c.local_get(17);
        c.i32_const(0);
        c.local_get(19);
        c.op(OP_I32_SUB);
        c.call(big.mul_pow5);
    }
    c.op(OP_END);

    // target_e = max(bitlen(Num) - bitlen(Den) + total_exp - 53, -1074)
    c.local_get(16);
    c.call(big.bitlen);
    c.local_get(17);
    c.call(big.bitlen);
    c.op(OP_I32_SUB);
    c.local_get(19);
    c.op(OP_I32_ADD);
    c.i32_const(53);
    c.op(OP_I32_SUB);
    c.local_tee(20);
    c.i32_const(-1074);
    c.op(OP_I32_LT_S);
    c.if_(TY_VOID);
    c.i32_const(-1074);
    c.local_set(20);
    c.op(OP_END);

    // shift = total_exp - target_e
    c.local_get(19);
    c.local_get(20);
    c.op(OP_I32_SUB);
    c.local_tee(21);
    c.i32_const(0);
    c.op(OP_I32_GE_S);
    c.if_(TY_VOID);
    {
        c.local_get(16);
        c.local_get(21);
        c.call(big.shl);
    }
    c.op(OP_ELSE);
    {
        c.local_get(17);
        c.i32_const(0);
        c.local_get(21);
        c.op(OP_I32_SUB);
        c.call(big.shl);
    }
    c.op(OP_END);

    // Ensure Num < Den << 53
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(18);
        c.local_get(17);
        c.call(big.copy);
        c.local_get(18);
        c.i32_const(53);
        c.call(big.shl);
        c.local_get(16);
        c.local_get(18);
        c.call(big.cmp);
        c.i32_const(0);
        c.op(OP_I32_LT_S);
        c.br_if(1);
        c.local_get(17);
        c.i32_const(1);
        c.call(big.shl);
        c.local_get(20);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(20);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Ensure target_e == -1074 || Num >= Den << 52
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(20);
        c.i32_const(-1074);
        c.op(OP_I32_LE_S);
        c.br_if(1);
        c.local_get(18);
        c.local_get(17);
        c.call(big.copy);
        c.local_get(18);
        c.i32_const(52);
        c.call(big.shl);
        c.local_get(16);
        c.local_get(18);
        c.call(big.cmp);
        c.i32_const(0);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(16);
        c.i32_const(1);
        c.call(big.shl);
        c.local_get(20);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_set(20);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);

    // 53-step binary long division: q = floor(Num / Den), Num = remainder
    c.i64_const(0);
    c.local_set(28);
    c.local_get(18);
    c.local_get(17);
    c.call(big.copy);
    c.local_get(18);
    c.i32_const(52);
    c.call(big.shl);
    c.i32_const(0);
    c.local_set(24);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(24);
        c.i32_const(53);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(28);
        c.i64_const(1);
        c.op(OP_I64_SHL);
        c.local_set(28);
        c.local_get(16);
        c.local_get(18);
        c.call(big.cmp);
        c.i32_const(0);
        c.op(OP_I32_GE_S);
        c.if_(TY_VOID);
        {
            c.local_get(16);
            c.local_get(18);
            c.call(big.sub);
            c.local_get(28);
            c.i64_const(1);
            c.op(OP_I64_OR);
            c.local_set(28);
        }
        c.op(OP_END);
        c.local_get(18);
        c.call(big.shr1);
        c.local_get(24);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(24);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Round to nearest-even: compare 2*rem vs Den
    c.local_get(16);
    c.i32_const(1);
    c.call(big.shl);
    c.local_get(16);
    c.local_get(17);
    c.call(big.cmp);
    c.local_tee(25);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.local_get(25);
    c.op(OP_I32_EQZ);
    c.local_get(28);
    c.i64_const(1);
    c.op(OP_I64_AND);
    c.i64_const(0);
    c.op(OP_I64_NE);
    c.op(OP_I32_AND);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    {
        c.local_get(28);
        c.i64_const(1);
        c.op(OP_I64_ADD);
        c.local_tee(28);
        c.i64_const(1i64 << 53);
        c.op(OP_I64_EQ);
        c.if_(TY_VOID);
        {
            c.local_get(28);
            c.i64_const(1);
            c.op(OP_I64_SHR_U);
            c.local_set(28);
            c.local_get(20);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(20);
        }
        c.op(OP_END);
    }
    c.op(OP_END);

    // Pack IEEE-754 f64 bits
    c.local_get(5);
    c.op(OP_I64_EXTEND_I32_U);
    c.i64_const(63);
    c.op(OP_I64_SHL);
    c.local_set(29);

    c.local_get(20);
    c.i32_const(971);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    {
        c.local_get(29);
        c.i64_const(0x7ff0_0000_0000_0000_u64 as i64);
        c.op(OP_I64_OR);
        c.local_set(29);
    }
    c.op(OP_ELSE);
    {
        c.local_get(28);
        c.i64_const(0);
        c.op(OP_I64_NE);
        c.if_(TY_VOID);
        {
            c.local_get(20);
            c.i32_const(-1074);
            c.op(OP_I32_EQ);
            c.local_get(28);
            c.i64_const(1i64 << 52);
            c.op(OP_I64_LT_U);
            c.op(OP_I32_AND);
            c.if_(TY_VOID);
            {
                c.local_get(29);
                c.local_get(28);
                c.op(OP_I64_OR);
                c.local_set(29);
            }
            c.op(OP_ELSE);
            {
                c.local_get(29);
                c.local_get(20);
                c.i32_const(1075);
                c.op(OP_I32_ADD);
                c.op(OP_I64_EXTEND_I32_U);
                c.i64_const(52);
                c.op(OP_I64_SHL);
                c.op(OP_I64_OR);
                c.local_get(28);
                c.i64_const(0x000f_ffff_ffff_ffff_u64 as i64);
                c.op(OP_I64_AND);
                c.op(OP_I64_OR);
                c.local_set(29);
            }
            c.op(OP_END);
        }
        c.op(OP_END);
    }
    c.op(OP_END);

    c.local_get(15);
    c.call(free);
    c.local_get(3);
    c.local_get(29);
    c.op(OP_F64_REINTERPRET_I64);
    c.store(OP_F64_STORE, 3, 0);
    c.i32_const(1);
    c.finish_body(&[(23, TY_I32), (7, TY_I64), (2, TY_F64)])
}

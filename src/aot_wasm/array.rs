//! Pure-Wasm IEEE-754 `F64` transcendentals (`f64_exp`, `f64_log`, `f64_sin`, `f64_cos`,
//! `f64_tanh`, `f64_pow`, `f64_of_text`) and dense `Array` kernels (Plan 105), emitted on
//! demand with zero host imports.

use super::encode::*;

pub struct MathDeps {
    pub alloc: u32,
    pub box_i64: u32,
}

#[derive(Clone, Copy)]
pub struct MathHelpers {
    pub f64_exp: u32,
    pub f64_log: u32,
    pub f64_sin: u32,
    pub f64_cos: u32,
    pub f64_tanh: u32,
    pub f64_pow: u32,
    pub f64_atan2: u32,
    pub f64_of_text: u32,
}

pub struct ArrayDeps {
    pub alloc: u32,
    pub dup: u32,
    pub drop: u32,
    pub memcpy: u32,
    pub box_i64: u32,
    pub list_alloc: u32,
    pub concat: u32,
    pub text_of_int: u32,
    pub text_of_f64: u32,
    pub math: MathHelpers,
}

#[derive(Clone, Copy)]
pub struct ArrayHelpers {
    pub zeros: u32,
    pub full: u32,
    pub of_list: u32,
    pub of_rows: u32,
    pub range: u32,
    pub linspace: u32,
    pub identity: u32,
    pub reshape: u32,
    pub transpose: u32,
    pub rows: u32,
    pub at1: u32,
    pub at2: u32,
    pub get: u32,
    pub put1: u32,
    pub put2: u32,
    pub put: u32,
    pub row: u32,
    pub column: u32,
    pub slice: u32,
    pub binop: u32,
    pub scalar_op: u32,
    pub unary_op: u32,
    pub sum: u32,
    pub product: u32,
    pub min: u32,
    pub max: u32,
    pub argmin: u32,
    pub argmax: u32,
    pub dot: u32,
    pub norm: u32,
    pub sum_or_mean_axis: u32,
    pub matmul: u32,
    pub equal: u32,
    pub close: u32,
    pub text_of_array: u32,
}

pub const WAB_ADD: i32 = 0;
pub const WAB_SUB: i32 = 1;
pub const WAB_MUL: i32 = 2;
pub const WAB_DIV: i32 = 3;
pub const WAB_MIN: i32 = 4;
pub const WAB_MAX: i32 = 5;

pub const WAS_ADD: i32 = 0;
pub const WAS_MUL: i32 = 1;
pub const WAS_DIV: i32 = 2;
pub const WAS_POW: i32 = 3;

pub const WAU_NEG: i32 = 0;
pub const WAU_ABS: i32 = 1;
pub const WAU_SQRT: i32 = 2;
pub const WAU_EXP: i32 = 3;
pub const WAU_LOG: i32 = 4;
pub const WAU_SIN: i32 = 5;
pub const WAU_COS: i32 = 6;
pub const WAU_TANH: i32 = 7;
pub const WAU_FLOOR: i32 = 8;
pub const WAU_CEIL: i32 = 9;
pub const WAU_ROUND: i32 = 10;

struct Emitter<'a> {
    types: &'a mut TypePool,
    func_types: &'a mut Vec<u32>,
    func_bodies: &'a mut Vec<Vec<u8>>,
    next_fn_idx: &'a mut u32,
}

impl<'a> Emitter<'a> {
    fn add(&mut self, params: Vec<u8>, results: Vec<u8>, body: Vec<u8>) -> u32 {
        let ty_idx = self.types.intern(params, results);
        self.func_types.push(ty_idx);
        self.func_bodies.push(body);
        let idx = *self.next_fn_idx;
        *self.next_fn_idx += 1;
        idx
    }
}

fn emit_opt_none(c: &mut Code, alloc: u32, tmp: u32) {
    c.i32_const(16);
    c.call(alloc);
    c.local_tee(tmp);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(tmp);
    c.i32_const(TAG_VARIANT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(tmp);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(tmp);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 12);
    c.local_get(tmp);
}

fn emit_opt_some_ptr(c: &mut Code, alloc: u32, tmp: u32, ptr_local: u32) {
    c.i32_const(20);
    c.call(alloc);
    c.local_tee(tmp);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(tmp);
    c.i32_const(TAG_VARIANT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(tmp);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(tmp);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 12);
    c.local_get(tmp);
    c.local_get(ptr_local);
    c.store(OP_I32_STORE, 2, 16);
    c.local_get(tmp);
}

// --- Pure-Wasm IEEE-754 F64 math ---------------------------------------------------------

pub fn emit_math_helpers(
    deps: MathDeps,
    types: &mut TypePool,
    func_types: &mut Vec<u32>,
    func_bodies: &mut Vec<Vec<u8>>,
    next_fn_idx: &mut u32,
) -> MathHelpers {
    let mut e = Emitter {
        types,
        func_types,
        func_bodies,
        next_fn_idx,
    };
    let f64_exp = e.add(vec![TY_F64], vec![TY_F64], build_f64_exp());
    let f64_log = e.add(vec![TY_F64], vec![TY_F64], build_f64_log());
    let trig = e.add(vec![TY_F64, TY_I32], vec![TY_F64], build_f64_trig());
    let f64_sin = e.add(vec![TY_F64], vec![TY_F64], build_trig_wrap(trig, 0));
    let f64_cos = e.add(vec![TY_F64], vec![TY_F64], build_trig_wrap(trig, 1));
    let f64_tanh = e.add(vec![TY_F64], vec![TY_F64], build_f64_tanh(f64_exp));
    let f64_pow = e.add(
        vec![TY_F64, TY_F64],
        vec![TY_F64],
        build_f64_pow(f64_exp, f64_log),
    );
    let f64_atan2 = e.add(vec![TY_F64, TY_F64], vec![TY_F64], build_f64_atan2());
    let f64_of_text = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_f64_of_text(deps.alloc, deps.box_i64, f64_pow),
    );
    MathHelpers {
        f64_exp,
        f64_log,
        f64_sin,
        f64_cos,
        f64_tanh,
        f64_pow,
        f64_atan2,
        f64_of_text,
    }
}

fn emit_horner(c: &mut Code, x_loc: u32, coeffs: &[f64]) {
    // coeffs from highest degree to constant term.
    c.f64_const(coeffs[0]);
    for &coef in &coeffs[1..] {
        c.local_get(x_loc);
        c.op(OP_F64_MUL);
        c.f64_const(coef);
        c.op(OP_F64_ADD);
    }
}

fn build_f64_exp() -> Vec<u8> {
    // param 0: x (f64) -> f64
    // locals: 1: k (i64), 2: kf (f64), 3: r (f64), 4: p (f64)
    let mut c = Code::new();
    // NaN
    c.local_get(0);
    c.local_get(0);
    c.op(OP_F64_NE);
    c.if_(TY_VOID);
    c.local_get(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    // Overflow
    c.local_get(0);
    c.f64_const(709.782_712_893_384);
    c.op(OP_F64_GT);
    c.if_(TY_VOID);
    c.f64_const(f64::INFINITY);
    c.op(OP_RETURN);
    c.op(OP_END);
    // Underflow
    c.local_get(0);
    c.f64_const(-745.133_219_101_941_2);
    c.op(OP_F64_LT);
    c.if_(TY_VOID);
    c.f64_const(0.0);
    c.op(OP_RETURN);
    c.op(OP_END);
    // k = trunc(x * INV_LN2 + copysign(0.5, x)) as i64
    c.local_get(0);
    c.f64_const(std::f64::consts::LOG2_E);
    c.op(OP_F64_MUL);
    c.f64_const(0.5);
    c.local_get(0);
    c.op(OP_F64_COPYSIGN);
    c.op(OP_F64_ADD);
    c.op(OP_I64_TRUNC_F64_S);
    c.local_tee(1);
    c.op(OP_F64_CONVERT_I64_S);
    c.local_set(2);
    // Cody-Waite range reduction: r = (x - kf * LN2_HI) - kf * LN2_LO
    const LN2_HI: f64 = 0.693_147_180_369_123_8;
    const LN2_LO: f64 = 1.908_214_929_270_587_7e-10;
    c.local_get(0);
    c.local_get(2);
    c.f64_const(LN2_HI);
    c.op(OP_F64_MUL);
    c.op(OP_F64_SUB);
    c.local_get(2);
    c.f64_const(LN2_LO);
    c.op(OP_F64_MUL);
    c.op(OP_F64_SUB);
    c.local_set(3);
    // Degree-13 Taylor polynomial for exp(r) on |r| <= 0.35 (< 0.5 ULP)
    emit_horner(
        &mut c,
        3,
        &[
            1.0 / 6_227_020_800.0,
            1.0 / 479_001_600.0,
            1.0 / 39_916_800.0,
            1.0 / 3_628_800.0,
            1.0 / 362_880.0,
            1.0 / 40_320.0,
            1.0 / 5_040.0,
            1.0 / 720.0,
            1.0 / 120.0,
            1.0 / 24.0,
            1.0 / 6.0,
            0.5,
            1.0,
            1.0,
        ],
    );
    c.local_set(4);
    // Scale by 2^k (handle subnormal k < -1022 in two steps)
    c.local_get(1);
    c.i64_const(-1022);
    c.op(OP_I64_GE_S);
    c.if_(TY_F64);
    {
        c.local_get(4);
        c.local_get(1);
        c.i64_const(1023);
        c.op(OP_I64_ADD);
        c.i64_const(52);
        c.op(OP_I64_SHL);
        c.op(OP_F64_REINTERPRET_I64);
        c.op(OP_F64_MUL);
    }
    c.op(OP_ELSE);
    {
        c.local_get(4);
        c.local_get(1);
        c.i64_const(1535); // k + 512 + 1023
        c.op(OP_I64_ADD);
        c.i64_const(52);
        c.op(OP_I64_SHL);
        c.op(OP_F64_REINTERPRET_I64);
        c.op(OP_F64_MUL);
        c.i64_const((1023i64 - 512) << 52);
        c.op(OP_F64_REINTERPRET_I64);
        c.op(OP_F64_MUL);
    }
    c.op(OP_END);
    c.finish_body(&[(1, TY_I64), (3, TY_F64)])
}

fn build_f64_log() -> Vec<u8> {
    // param 0: x (f64) -> f64
    // locals: 1: bits (i64), 2: k (i64), 3: m (f64), 4: u (f64), 5: s (f64)
    let mut c = Code::new();
    // NaN or < 0 -> NaN
    c.local_get(0);
    c.local_get(0);
    c.op(OP_F64_NE);
    c.local_get(0);
    c.f64_const(0.0);
    c.op(OP_F64_LT);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.f64_const(f64::NAN);
    c.op(OP_RETURN);
    c.op(OP_END);
    // == 0 -> -inf
    c.local_get(0);
    c.f64_const(0.0);
    c.op(OP_F64_EQ);
    c.if_(TY_VOID);
    c.f64_const(f64::NEG_INFINITY);
    c.op(OP_RETURN);
    c.op(OP_END);
    // == +inf -> +inf
    c.local_get(0);
    c.f64_const(f64::INFINITY);
    c.op(OP_F64_EQ);
    c.if_(TY_VOID);
    c.f64_const(f64::INFINITY);
    c.op(OP_RETURN);
    c.op(OP_END);
    // Normalize subnormals
    c.i64_const(0);
    c.local_set(2);
    c.local_get(0);
    c.f64_const(2.225_073_858_507_201_4e-308);
    c.op(OP_F64_LT);
    c.if_(TY_VOID);
    c.local_get(0);
    c.f64_const(18_014_398_509_481_984.0); // 2^54
    c.op(OP_F64_MUL);
    c.local_set(0);
    c.i64_const(-54);
    c.local_set(2);
    c.op(OP_END);
    // Extract exponent & mantissa in [1, 2)
    c.local_get(0);
    c.op(OP_I64_REINTERPRET_F64);
    c.local_tee(1);
    c.i64_const(52);
    c.op(OP_I64_SHR_U);
    c.i64_const(0x7ff);
    c.op(OP_I64_AND);
    c.i64_const(1023);
    c.op(OP_I64_SUB);
    c.local_get(2);
    c.op(OP_I64_ADD);
    c.local_set(2);
    c.local_get(1);
    c.i64_const(0x000f_ffff_ffff_ffff);
    c.op(OP_I64_AND);
    c.i64_const(0x3ff0_0000_0000_0000);
    c.op(OP_I64_OR);
    c.op(OP_F64_REINTERPRET_I64);
    c.local_set(3);
    // Shift into [sqrt(0.5), sqrt(2)]
    c.local_get(3);
    c.f64_const(std::f64::consts::SQRT_2);
    c.op(OP_F64_GT);
    c.if_(TY_VOID);
    c.local_get(3);
    c.f64_const(0.5);
    c.op(OP_F64_MUL);
    c.local_set(3);
    c.local_get(2);
    c.i64_const(1);
    c.op(OP_I64_ADD);
    c.local_set(2);
    c.op(OP_END);
    // u = (m - 1) / (m + 1), s = u * u
    c.local_get(3);
    c.f64_const(1.0);
    c.op(OP_F64_SUB);
    c.local_get(3);
    c.f64_const(1.0);
    c.op(OP_F64_ADD);
    c.op(OP_F64_DIV);
    c.local_tee(4);
    c.local_get(4);
    c.op(OP_F64_MUL);
    c.local_set(5);
    // 2*u*(1 + s/3 + s^2/5 + ... + s^8/17) + k * LN2
    c.local_get(4);
    c.f64_const(2.0);
    c.op(OP_F64_MUL);
    emit_horner(
        &mut c,
        5,
        &[
            1.0 / 17.0,
            1.0 / 15.0,
            1.0 / 13.0,
            1.0 / 11.0,
            1.0 / 9.0,
            1.0 / 7.0,
            1.0 / 5.0,
            1.0 / 3.0,
            1.0,
        ],
    );
    c.op(OP_F64_MUL);
    c.local_get(2);
    c.op(OP_F64_CONVERT_I64_S);
    c.f64_const(1.908_214_929_270_587_7e-10);
    c.op(OP_F64_MUL);
    c.op(OP_F64_ADD);
    c.local_get(2);
    c.op(OP_F64_CONVERT_I64_S);
    c.f64_const(0.693_147_180_369_123_8);
    c.op(OP_F64_MUL);
    c.op(OP_F64_ADD);
    c.finish_body(&[(2, TY_I64), (3, TY_F64)])
}

fn build_f64_trig() -> Vec<u8> {
    // params: 0: x (f64), 1: is_cos (i32) -> f64
    // locals: 2: q (i32), 3: n (i64), 4: nf (f64), 5: r (f64), 6: r2 (f64), 7: res (f64)
    let mut c = Code::new();
    // NaN or inf -> NaN
    c.local_get(0);
    c.local_get(0);
    c.op(OP_F64_NE);
    c.local_get(0);
    c.op(OP_F64_ABS);
    c.f64_const(f64::INFINITY);
    c.op(OP_F64_EQ);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.f64_const(f64::NAN);
    c.op(OP_RETURN);
    c.op(OP_END);
    // Reduce mod pi/2: n = trunc(x * (2/pi) + copysign(0.5, x))
    c.local_get(0);
    c.f64_const(std::f64::consts::FRAC_2_PI);
    c.op(OP_F64_MUL);
    c.f64_const(0.5);
    c.local_get(0);
    c.op(OP_F64_COPYSIGN);
    c.op(OP_F64_ADD);
    c.op(OP_I64_TRUNC_F64_S);
    c.local_tee(3);
    c.op(OP_F64_CONVERT_I64_S);
    c.local_set(4);
    // 3-part Cody-Waite split of pi/2
    const PIO2_1: f64 = 1.570_796_326_734_125_6;
    const PIO2_2: f64 = 6.077_100_506_506_192e-11;
    const PIO2_3: f64 = -2.022_266_248_795_950_6e-21;
    c.local_get(0);
    c.local_get(4);
    c.f64_const(PIO2_1);
    c.op(OP_F64_MUL);
    c.op(OP_F64_SUB);
    c.local_get(4);
    c.f64_const(PIO2_2);
    c.op(OP_F64_MUL);
    c.op(OP_F64_SUB);
    c.local_get(4);
    c.f64_const(PIO2_3);
    c.op(OP_F64_MUL);
    c.op(OP_F64_SUB);
    c.local_tee(5);
    c.local_get(5);
    c.op(OP_F64_MUL);
    c.local_set(6);
    // q = ((n as i32) + is_cos) & 3
    c.local_get(3);
    c.op(OP_I32_WRAP_I64);
    c.local_get(1);
    c.op(OP_I32_ADD);
    c.i32_const(3);
    c.op(OP_I32_AND);
    c.local_tee(2);
    c.i32_const(1);
    c.op(OP_I32_AND);
    c.op(OP_I32_EQZ);
    c.if_(TY_F64);
    {
        // sin(r)
        c.local_get(5);
        emit_horner(
            &mut c,
            6,
            &[
                -1.0 / 1_307_674_368_000.0,
                1.0 / 6_227_020_800.0,
                -1.0 / 39_916_800.0,
                1.0 / 362_880.0,
                -1.0 / 5_040.0,
                1.0 / 120.0,
                -1.0 / 6.0,
                1.0,
            ],
        );
        c.op(OP_F64_MUL);
    }
    c.op(OP_ELSE);
    {
        // cos(r)
        emit_horner(
            &mut c,
            6,
            &[
                -1.0 / 87_178_291_200.0,
                1.0 / 479_001_600.0,
                -1.0 / 3_628_800.0,
                1.0 / 40_320.0,
                -1.0 / 720.0,
                1.0 / 24.0,
                -0.5,
                1.0,
            ],
        );
    }
    c.op(OP_END);
    c.local_set(7);
    // Negate for quadrants 2 and 3
    c.local_get(2);
    c.i32_const(2);
    c.op(OP_I32_GE_S);
    c.if_(TY_F64);
    c.local_get(7);
    c.op(OP_F64_NEG);
    c.op(OP_ELSE);
    c.local_get(7);
    c.op(OP_END);
    c.finish_body(&[(1, TY_I32), (1, TY_I64), (4, TY_F64)])
}

fn build_trig_wrap(trig_idx: u32, is_cos: i32) -> Vec<u8> {
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(is_cos);
    c.call(trig_idx);
    c.finish_body(&[])
}

fn build_f64_tanh(exp_idx: u32) -> Vec<u8> {
    // param 0: x (f64) -> f64
    // locals: 1: ax (f64), 2: e2 (f64)
    let mut c = Code::new();
    c.local_get(0);
    c.local_get(0);
    c.op(OP_F64_NE);
    c.if_(TY_VOID);
    c.local_get(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.op(OP_F64_ABS);
    c.local_tee(1);
    c.f64_const(20.0);
    c.op(OP_F64_GE);
    c.if_(TY_VOID);
    c.f64_const(1.0);
    c.local_get(0);
    c.op(OP_F64_COPYSIGN);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(1);
    c.f64_const(1e-4);
    c.op(OP_F64_LT);
    c.if_(TY_VOID);
    // x * (1 - x*x/3)
    c.local_get(0);
    c.f64_const(1.0);
    c.local_get(0);
    c.local_get(0);
    c.op(OP_F64_MUL);
    c.f64_const(3.0);
    c.op(OP_F64_DIV);
    c.op(OP_F64_SUB);
    c.op(OP_F64_MUL);
    c.op(OP_RETURN);
    c.op(OP_END);
    // e2 = exp(2 * |x|); copysign((e2 - 1) / (e2 + 1), x)
    c.local_get(1);
    c.f64_const(2.0);
    c.op(OP_F64_MUL);
    c.call(exp_idx);
    c.local_tee(2);
    c.f64_const(1.0);
    c.op(OP_F64_SUB);
    c.local_get(2);
    c.f64_const(1.0);
    c.op(OP_F64_ADD);
    c.op(OP_F64_DIV);
    c.local_get(0);
    c.op(OP_F64_COPYSIGN);
    c.finish_body(&[(2, TY_F64)])
}

fn build_f64_atan2() -> Vec<u8> {
    // params: 0: y (f64), 1: x (f64) -> f64
    // locals: 2: ay (f64), 3: ax (f64), 4: r (f64), 5: u (f64), 6: u2 (f64), 7: res (f64)
    let mut c = Code::new();
    // NaN check: y != y || x != x -> NaN
    c.local_get(0);
    c.local_get(0);
    c.op(OP_F64_NE);
    c.local_get(1);
    c.local_get(1);
    c.op(OP_F64_NE);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.f64_const(f64::NAN);
    c.op(OP_RETURN);
    c.op(OP_END);

    // ay = |y|, ax = |x|
    c.local_get(0);
    c.op(OP_F64_ABS);
    c.local_set(2);
    c.local_get(1);
    c.op(OP_F64_ABS);
    c.local_set(3);

    // Handle x == 0
    c.local_get(3);
    c.f64_const(0.0);
    c.op(OP_F64_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.f64_const(0.0);
        c.op(OP_F64_GT);
        c.if_(TY_VOID);
        {
            c.f64_const(std::f64::consts::FRAC_PI_2);
            c.local_get(0);
            c.op(OP_F64_COPYSIGN);
            c.op(OP_RETURN);
        }
        c.op(OP_END);
        // y == 0 and x == 0: check sign bit of x
        c.local_get(1);
        c.op(OP_I64_REINTERPRET_F64);
        c.i64_const(0);
        c.op(OP_I64_LT_S);
        c.if_(TY_VOID);
        {
            c.f64_const(std::f64::consts::PI);
            c.local_get(0);
            c.op(OP_F64_COPYSIGN);
            c.op(OP_RETURN);
        }
        c.op(OP_END);
        c.local_get(0);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // Handle infinities
    c.local_get(2);
    c.f64_const(f64::INFINITY);
    c.op(OP_F64_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(3);
        c.f64_const(f64::INFINITY);
        c.op(OP_F64_EQ);
        c.if_(TY_VOID);
        {
            c.local_get(1);
            c.f64_const(0.0);
            c.op(OP_F64_LT);
            c.if_(TY_VOID);
            {
                c.f64_const(3.0 * std::f64::consts::FRAC_PI_4);
                c.local_get(0);
                c.op(OP_F64_COPYSIGN);
                c.op(OP_RETURN);
            }
            c.op(OP_END);
            c.f64_const(std::f64::consts::FRAC_PI_4);
            c.local_get(0);
            c.op(OP_F64_COPYSIGN);
            c.op(OP_RETURN);
        }
        c.op(OP_END);
        c.f64_const(std::f64::consts::FRAC_PI_2);
        c.local_get(0);
        c.op(OP_F64_COPYSIGN);
        c.op(OP_RETURN);
    }
    c.op(OP_END);
    c.local_get(3);
    c.f64_const(f64::INFINITY);
    c.op(OP_F64_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(1);
        c.f64_const(0.0);
        c.op(OP_F64_LT);
        c.if_(TY_VOID);
        {
            c.f64_const(std::f64::consts::PI);
            c.local_get(0);
            c.op(OP_F64_COPYSIGN);
            c.op(OP_RETURN);
        }
        c.op(OP_END);
        c.f64_const(0.0);
        c.local_get(0);
        c.op(OP_F64_COPYSIGN);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // r = min(ay, ax) / max(ay, ax) in [0, 1]
    c.local_get(2);
    c.local_get(3);
    c.op(OP_F64_LE);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.local_get(3);
        c.op(OP_F64_DIV);
        c.local_set(4);
    }
    c.op(OP_ELSE);
    {
        c.local_get(3);
        c.local_get(2);
        c.op(OP_F64_DIV);
        c.local_set(4);
    }
    c.op(OP_END);

    // Range reduce r in [0, 1] into |u| <= tan(pi/12) = 0.2679491924311227
    // If r > tan(pi/12): u = (sqrt(3)*r - 1) / (sqrt(3) + r), offset = pi/6
    c.local_get(4);
    c.f64_const(0.267_949_192_431_122_7);
    c.op(OP_F64_GT);
    c.if_(TY_VOID);
    {
        c.local_get(4);
        c.f64_const(1.732_050_807_568_877_2);
        c.op(OP_F64_MUL);
        c.f64_const(1.0);
        c.op(OP_F64_SUB);
        c.local_get(4);
        c.f64_const(1.732_050_807_568_877_2);
        c.op(OP_F64_ADD);
        c.op(OP_F64_DIV);
        c.local_set(5);
        c.f64_const(std::f64::consts::FRAC_PI_6);
        c.local_set(7);
    }
    c.op(OP_ELSE);
    {
        c.local_get(4);
        c.local_set(5);
        c.f64_const(0.0);
        c.local_set(7);
    }
    c.op(OP_END);

    // u2 = u * u; res += u * (1 - u2/3 + u2^2/5 - ... + u2^12/25)
    c.local_get(5);
    c.local_get(5);
    c.op(OP_F64_MUL);
    c.local_set(6);
    c.local_get(7);
    c.local_get(5);
    emit_horner(
        &mut c,
        6,
        &[
            1.0 / 25.0,
            -1.0 / 23.0,
            1.0 / 21.0,
            -1.0 / 19.0,
            1.0 / 17.0,
            -1.0 / 15.0,
            1.0 / 13.0,
            -1.0 / 11.0,
            1.0 / 9.0,
            -1.0 / 7.0,
            1.0 / 5.0,
            -1.0 / 3.0,
            1.0,
        ],
    );
    c.op(OP_F64_MUL);
    c.op(OP_F64_ADD);
    c.local_set(7);

    // If ay > ax: res = pi/2 - res
    c.local_get(2);
    c.local_get(3);
    c.op(OP_F64_GT);
    c.if_(TY_VOID);
    {
        c.f64_const(std::f64::consts::FRAC_PI_2);
        c.local_get(7);
        c.op(OP_F64_SUB);
        c.local_set(7);
    }
    c.op(OP_END);

    // If x < 0: res = pi - res
    c.local_get(1);
    c.f64_const(0.0);
    c.op(OP_F64_LT);
    c.if_(TY_VOID);
    {
        c.f64_const(std::f64::consts::PI);
        c.local_get(7);
        c.op(OP_F64_SUB);
        c.local_set(7);
    }
    c.op(OP_END);

    // Restore sign of y
    c.local_get(7);
    c.local_get(0);
    c.op(OP_F64_COPYSIGN);
    c.finish_body(&[(6, TY_F64)])
}

fn build_f64_pow(exp_idx: u32, log_idx: u32) -> Vec<u8> {
    // params: 0: x (f64), 1: y (f64) -> f64
    // locals: 2: res (f64), 3: ay (f64)
    let mut c = Code::new();
    // y == 0 -> 1.0
    c.local_get(1);
    c.f64_const(0.0);
    c.op(OP_F64_EQ);
    c.if_(TY_VOID);
    c.f64_const(1.0);
    c.op(OP_RETURN);
    c.op(OP_END);
    // x == 1 -> 1.0
    c.local_get(0);
    c.f64_const(1.0);
    c.op(OP_F64_EQ);
    c.if_(TY_VOID);
    c.f64_const(1.0);
    c.op(OP_RETURN);
    c.op(OP_END);
    // NaN
    c.local_get(0);
    c.local_get(0);
    c.op(OP_F64_NE);
    c.local_get(1);
    c.local_get(1);
    c.op(OP_F64_NE);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.f64_const(f64::NAN);
    c.op(OP_RETURN);
    c.op(OP_END);
    // x == 0
    c.local_get(0);
    c.f64_const(0.0);
    c.op(OP_F64_EQ);
    c.if_(TY_VOID);
    c.local_get(1);
    c.f64_const(0.0);
    c.op(OP_F64_GT);
    c.if_(TY_F64);
    c.f64_const(0.0);
    c.op(OP_ELSE);
    c.f64_const(f64::INFINITY);
    c.op(OP_END);
    c.op(OP_RETURN);
    c.op(OP_END);
    // x < 0
    c.local_get(0);
    c.f64_const(0.0);
    c.op(OP_F64_LT);
    c.if_(TY_VOID);
    {
        c.local_get(1);
        c.local_get(1);
        c.op(OP_F64_TRUNC);
        c.op(OP_F64_NE);
        c.if_(TY_VOID);
        c.f64_const(f64::NAN);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.local_get(1);
        c.local_get(0);
        c.op(OP_F64_NEG);
        c.call(log_idx);
        c.op(OP_F64_MUL);
        c.call(exp_idx);
        c.local_set(2);
        c.local_get(1);
        c.op(OP_F64_ABS);
        c.local_tee(3);
        c.f64_const(9_007_199_254_740_992.0);
        c.op(OP_F64_LT);
        c.if_(TY_VOID);
        c.local_get(3);
        c.op(OP_I64_TRUNC_F64_S);
        c.i64_const(1);
        c.op(OP_I64_AND);
        c.i64_const(0);
        c.op(OP_I64_NE);
        c.if_(TY_VOID);
        c.local_get(2);
        c.op(OP_F64_NEG);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.op(OP_END);
        c.local_get(2);
        c.op(OP_RETURN);
    }
    c.op(OP_END);
    // General positive x: exp(y * log(x))
    c.local_get(1);
    c.local_get(0);
    c.call(log_idx);
    c.op(OP_F64_MUL);
    c.call(exp_idx);
    c.finish_body(&[(2, TY_F64)])
}

fn build_f64_of_text(alloc: u32, box_i64: u32, pow_idx: u32) -> Vec<u8> {
    // param 0: text ptr (i32) -> Option<F64> variant ptr (i32)
    // locals: 1: len (i32), 2: i (i32), 3: b (i32), 4: neg (i32), 5: has_dig (i32),
    //         6: exp_neg (i32), 7: exp_val (i32), 8: tmp (i32), 9: boxp (i32),
    //         10: val (f64), 11: frac_scale (f64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(1);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    emit_opt_none(&mut c, alloc, 8);
    c.op(OP_RETURN);
    c.op(OP_END);
    // Optional sign
    c.i32_const(0);
    c.local_set(2);
    c.i32_const(0);
    c.local_set(4);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 12);
    c.local_tee(3);
    c.i32_const(b'-' as i32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.local_set(4);
    c.i32_const(1);
    c.local_set(2);
    c.op(OP_ELSE);
    c.local_get(3);
    c.i32_const(b'+' as i32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.local_set(2);
    c.op(OP_END);
    c.op(OP_END);

    // Check remaining >= 1
    c.local_get(2);
    c.local_get(1);
    c.op(OP_I32_GE_S);
    c.if_(TY_VOID);
    emit_opt_none(&mut c, alloc, 8);
    c.op(OP_RETURN);
    c.op(OP_END);

    // Integer part
    c.f64_const(0.0);
    c.local_set(10);
    c.i32_const(0);
    c.local_set(5);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(2);
        c.local_get(1);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(0);
        c.local_get(2);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 12);
        c.local_tee(3);
        c.i32_const(b'0' as i32);
        c.op(OP_I32_LT_S);
        c.local_get(3);
        c.i32_const(b'9' as i32);
        c.op(OP_I32_GT_S);
        c.op(OP_I32_OR);
        c.br_if(1);
        c.local_get(10);
        c.f64_const(10.0);
        c.op(OP_F64_MUL);
        c.local_get(3);
        c.i32_const(b'0' as i32);
        c.op(OP_I32_SUB);
        c.op(OP_I64_EXTEND_I32_S);
        c.op(OP_F64_CONVERT_I64_S);
        c.op(OP_F64_ADD);
        c.local_set(10);
        c.i32_const(1);
        c.local_set(5);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(2);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Optional fractional part '.'
    c.local_get(2);
    c.local_get(1);
    c.op(OP_I32_LT_S);
    c.if_(TY_VOID);
    c.local_get(0);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 12);
    c.i32_const(b'.' as i32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(2);
        c.f64_const(0.1);
        c.local_set(11);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        {
            c.local_get(2);
            c.local_get(1);
            c.op(OP_I32_GE_S);
            c.br_if(1);
            c.local_get(0);
            c.local_get(2);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD8_U, 0, 12);
            c.local_tee(3);
            c.i32_const(b'0' as i32);
            c.op(OP_I32_LT_S);
            c.local_get(3);
            c.i32_const(b'9' as i32);
            c.op(OP_I32_GT_S);
            c.op(OP_I32_OR);
            c.br_if(1);
            c.local_get(10);
            c.local_get(3);
            c.i32_const(b'0' as i32);
            c.op(OP_I32_SUB);
            c.op(OP_I64_EXTEND_I32_S);
            c.op(OP_F64_CONVERT_I64_S);
            c.local_get(11);
            c.op(OP_F64_MUL);
            c.op(OP_F64_ADD);
            c.local_set(10);
            c.local_get(11);
            c.f64_const(0.1);
            c.op(OP_F64_MUL);
            c.local_set(11);
            c.i32_const(1);
            c.local_set(5);
            c.local_get(2);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(2);
            c.br(0);
        }
        c.op(OP_END);
        c.op(OP_END);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Must have at least one digit
    c.local_get(5);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    emit_opt_none(&mut c, alloc, 8);
    c.op(OP_RETURN);
    c.op(OP_END);

    // Optional exponent [eE][+-]?\d+
    c.local_get(2);
    c.local_get(1);
    c.op(OP_I32_LT_S);
    c.if_(TY_VOID);
    c.local_get(0);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 12);
    c.local_tee(3);
    c.i32_const(b'e' as i32);
    c.op(OP_I32_EQ);
    c.local_get(3);
    c.i32_const(b'E' as i32);
    c.op(OP_I32_EQ);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(2);
        c.i32_const(0);
        c.local_set(6);
        c.local_get(2);
        c.local_get(1);
        c.op(OP_I32_LT_S);
        c.if_(TY_VOID);
        c.local_get(0);
        c.local_get(2);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 12);
        c.local_tee(3);
        c.i32_const(b'-' as i32);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        c.i32_const(1);
        c.local_set(6);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(2);
        c.op(OP_ELSE);
        c.local_get(3);
        c.i32_const(b'+' as i32);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(2);
        c.op(OP_END);
        c.op(OP_END);
        c.op(OP_END);
        // Must have >= 1 exponent digit
        c.i32_const(0);
        c.local_set(5);
        c.i32_const(0);
        c.local_set(7);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        {
            c.local_get(2);
            c.local_get(1);
            c.op(OP_I32_GE_S);
            c.br_if(1);
            c.local_get(0);
            c.local_get(2);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD8_U, 0, 12);
            c.local_tee(3);
            c.i32_const(b'0' as i32);
            c.op(OP_I32_LT_S);
            c.local_get(3);
            c.i32_const(b'9' as i32);
            c.op(OP_I32_GT_S);
            c.op(OP_I32_OR);
            c.br_if(1);
            c.local_get(7);
            c.i32_const(10000);
            c.op(OP_I32_LT_S);
            c.if_(TY_VOID);
            c.local_get(7);
            c.i32_const(10);
            c.op(OP_I32_MUL);
            c.local_get(3);
            c.i32_const(b'0' as i32);
            c.op(OP_I32_SUB);
            c.op(OP_I32_ADD);
            c.local_set(7);
            c.op(OP_END);
            c.i32_const(1);
            c.local_set(5);
            c.local_get(2);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(2);
            c.br(0);
        }
        c.op(OP_END);
        c.op(OP_END);
        c.local_get(5);
        c.op(OP_I32_EQZ);
        c.if_(TY_VOID);
        emit_opt_none(&mut c, alloc, 8);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.local_get(6);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.local_get(7);
        c.op(OP_I32_SUB);
        c.local_set(7);
        c.op(OP_END);
        c.local_get(10);
        c.f64_const(10.0);
        c.local_get(7);
        c.op(OP_I64_EXTEND_I32_S);
        c.op(OP_F64_CONVERT_I64_S);
        c.call(pow_idx);
        c.op(OP_F64_MUL);
        c.local_set(10);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Must consume entire string
    c.local_get(2);
    c.local_get(1);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    emit_opt_none(&mut c, alloc, 8);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(4);
    c.if_(TY_VOID);
    c.local_get(10);
    c.op(OP_F64_NEG);
    c.local_set(10);
    c.op(OP_END);
    c.local_get(10);
    c.op(OP_I64_REINTERPRET_F64);
    c.call(box_i64);
    c.local_set(9);
    emit_opt_some_ptr(&mut c, alloc, 8, 9);
    c.finish_body(&[(9, TY_I32), (2, TY_F64)])
}

// --- Dense F64 Array kernels (Plan 105) --------------------------------------------------

pub fn emit_array_helpers(
    deps: ArrayDeps,
    types: &mut TypePool,
    data: &mut DataPool,
    func_types: &mut Vec<u32>,
    func_bodies: &mut Vec<Vec<u8>>,
    next_fn_idx: &mut u32,
) -> ArrayHelpers {
    let mut e = Emitter {
        types,
        func_types,
        func_bodies,
        next_fn_idx,
    };

    // Low-level internal helpers
    let arr_make = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_arr_make(deps.alloc),
    );
    let arr_i64_at = e.add(vec![TY_I32, TY_I32], vec![TY_I64], build_arr_i64_at());
    let arr_f64_at = e.add(vec![TY_I32, TY_I32], vec![TY_F64], build_arr_f64_at());
    let arr_validate = e.add(vec![TY_I32], vec![TY_I32], build_arr_validate(arr_i64_at));
    let arr_copy_shape = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_arr_copy_shape(deps.list_alloc, arr_i64_at),
    );
    let arr_shape1 = e.add(
        vec![TY_I64],
        vec![TY_I32],
        build_arr_shape1(deps.list_alloc),
    );
    let arr_shape2 = e.add(
        vec![TY_I64, TY_I64],
        vec![TY_I32],
        build_arr_shape2(deps.list_alloc),
    );
    let arr_shapes_eq = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_arr_shapes_eq(arr_i64_at),
    );
    let arr_min_f64 = e.add(vec![TY_F64, TY_F64], vec![TY_F64], build_arr_min_f64());
    let arr_max_f64 = e.add(vec![TY_F64, TY_F64], vec![TY_F64], build_arr_max_f64());
    let arr_flat_index = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_arr_flat_index(arr_i64_at),
    );
    let arr_cow = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_arr_cow(deps.dup, deps.list_alloc, deps.memcpy, arr_make, arr_f64_at),
    );
    let arr_put_off = e.add(
        vec![TY_I32, TY_I32, TY_F64],
        vec![TY_I32],
        build_arr_put_off(arr_cow),
    );

    // Public kernels
    let zeros = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_array_zeros(deps.list_alloc, arr_validate, arr_copy_shape, arr_make),
    );
    let full = e.add(
        vec![TY_I32, TY_F64],
        vec![TY_I32],
        build_array_full(deps.list_alloc, arr_validate, arr_copy_shape, arr_make),
    );
    let of_list = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_array_of_list(deps.list_alloc, deps.drop, arr_shape1, arr_make, arr_f64_at),
    );
    let of_rows = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_array_of_rows(deps.list_alloc, arr_shape2, arr_make, arr_f64_at),
    );
    let range = e.add(
        vec![TY_F64, TY_F64, TY_F64],
        vec![TY_I32],
        build_array_range(deps.list_alloc, arr_shape1, arr_make),
    );
    let linspace = e.add(
        vec![TY_F64, TY_F64, TY_I64],
        vec![TY_I32],
        build_array_linspace(deps.list_alloc, arr_shape1, arr_make),
    );
    let identity = e.add(
        vec![TY_I64],
        vec![TY_I32],
        build_array_identity(deps.list_alloc, arr_shape2, arr_make),
    );
    let reshape = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_array_reshape(deps.dup, deps.drop, arr_validate, arr_copy_shape, arr_make),
    );
    let transpose = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_array_transpose(
            deps.list_alloc,
            arr_i64_at,
            arr_f64_at,
            arr_shape2,
            arr_make,
        ),
    );
    let rows = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_array_rows(deps.list_alloc, arr_i64_at, arr_f64_at),
    );
    let at1 = e.add(
        vec![TY_I32, TY_I64],
        vec![TY_F64],
        build_array_at1(arr_i64_at, arr_f64_at),
    );
    let at2 = e.add(
        vec![TY_I32, TY_I64, TY_I64],
        vec![TY_F64],
        build_array_at2(arr_i64_at, arr_f64_at),
    );
    let get = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_F64],
        build_array_get(arr_flat_index, arr_f64_at),
    );
    let put1 = e.add(
        vec![TY_I32, TY_I64, TY_F64],
        vec![TY_I32],
        build_array_put1(arr_i64_at, arr_put_off),
    );
    let put2 = e.add(
        vec![TY_I32, TY_I64, TY_I64, TY_F64],
        vec![TY_I32],
        build_array_put2(arr_i64_at, arr_put_off),
    );
    let put = e.add(
        vec![TY_I32, TY_I32, TY_F64],
        vec![TY_I32],
        build_array_put(arr_flat_index, arr_put_off),
    );
    let row = e.add(
        vec![TY_I32, TY_I64],
        vec![TY_I32],
        build_array_row(
            deps.list_alloc,
            arr_i64_at,
            arr_f64_at,
            arr_shape1,
            arr_make,
        ),
    );
    let column = e.add(
        vec![TY_I32, TY_I64],
        vec![TY_I32],
        build_array_column(
            deps.list_alloc,
            arr_i64_at,
            arr_f64_at,
            arr_shape1,
            arr_make,
        ),
    );
    let slice = e.add(
        vec![TY_I32, TY_I64, TY_I64, TY_I64],
        vec![TY_I32],
        build_array_slice(deps.list_alloc, arr_i64_at, arr_f64_at, arr_make),
    );
    let binop = e.add(
        vec![TY_I32, TY_I32, TY_I32],
        vec![TY_I32],
        build_array_binop(arr_shapes_eq, arr_cow, arr_f64_at, arr_min_f64, arr_max_f64),
    );
    let scalar_op = e.add(
        vec![TY_I32, TY_F64, TY_I32],
        vec![TY_I32],
        build_array_scalar_op(arr_cow, arr_f64_at, deps.math.f64_pow),
    );
    let unary_op = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_array_unary_op(arr_cow, arr_f64_at, deps.math),
    );
    let sum = e.add(vec![TY_I32], vec![TY_F64], build_array_sum(arr_f64_at));
    let product = e.add(vec![TY_I32], vec![TY_F64], build_array_product(arr_f64_at));
    let min = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_array_minmax(deps.alloc, deps.box_i64, arr_f64_at, arr_min_f64),
    );
    let max = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_array_minmax(deps.alloc, deps.box_i64, arr_f64_at, arr_max_f64),
    );
    let argmin = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_array_argminmax(deps.alloc, deps.box_i64, arr_f64_at, true),
    );
    let argmax = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_array_argminmax(deps.alloc, deps.box_i64, arr_f64_at, false),
    );
    let dot = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_F64],
        build_array_dot(arr_i64_at, arr_f64_at),
    );
    let norm = e.add(vec![TY_I32], vec![TY_F64], build_array_norm(arr_f64_at));
    let sum_or_mean_axis = e.add(
        vec![TY_I32, TY_I64, TY_I32],
        vec![TY_I32],
        build_array_sum_or_mean_axis(deps.list_alloc, arr_i64_at, arr_f64_at, arr_make),
    );
    let matmul = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_array_matmul(
            deps.list_alloc,
            arr_i64_at,
            arr_f64_at,
            arr_shape1,
            arr_shape2,
            arr_make,
        ),
    );
    let equal = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_array_equal(arr_shapes_eq, arr_f64_at),
    );
    let close = e.add(
        vec![TY_I32, TY_I32, TY_F64],
        vec![TY_I32],
        build_array_close(arr_shapes_eq, arr_f64_at),
    );
    let t_prefix = data.intern_text("Array([");
    let t_comma = data.intern_text(", ");
    let t_mid = data.intern_text("], [");
    let t_end = data.intern_text("])");
    let t_nan = data.intern_text("NaN");
    let t_inf = data.intern_text("inf");
    let t_ninf = data.intern_text("-inf");
    let text_of_array = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_text_of_array(
            deps.alloc,
            deps.memcpy,
            deps.concat,
            deps.text_of_int,
            deps.text_of_f64,
            arr_i64_at,
            arr_f64_at,
            t_prefix,
            t_comma,
            t_mid,
            t_end,
            t_nan,
            t_inf,
            t_ninf,
        ),
    );

    ArrayHelpers {
        zeros,
        full,
        of_list,
        of_rows,
        range,
        linspace,
        identity,
        reshape,
        transpose,
        rows,
        at1,
        at2,
        get,
        put1,
        put2,
        put,
        row,
        column,
        slice,
        binop,
        scalar_op,
        unary_op,
        sum,
        product,
        min,
        max,
        argmin,
        argmax,
        dot,
        norm,
        sum_or_mean_axis,
        matmul,
        equal,
        close,
        text_of_array,
    }
}

fn build_arr_make(alloc: u32) -> Vec<u8> {
    // params: 0: shape (i32), 1: data (i32) -> i32 (TAG_RECORD)
    // local 2: rec
    let mut c = Code::new();
    c.i32_const(24);
    c.call(alloc);
    c.local_tee(2);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(2);
    c.i32_const(TAG_RECORD);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(2);
    c.i32_const(2);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(2);
    c.local_get(0);
    c.store(OP_I32_STORE, 2, 16);
    c.local_get(2);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 20);
    c.local_get(2);
    c.finish_body(&[(1, TY_I32)])
}

fn build_arr_i64_at() -> Vec<u8> {
    // params: 0: list (i32), 1: idx (i32) -> i64
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.i32_const(LK_I64);
    c.op(OP_I32_EQ);
    c.if_(TY_I64);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(1);
        c.i32_const(3);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I64_LOAD, 3, 0);
    }
    c.op(OP_ELSE);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(1);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 2, 0);
        c.load(OP_I64_LOAD, 3, 8);
    }
    c.op(OP_END);
    c.finish_body(&[])
}

fn build_arr_f64_at() -> Vec<u8> {
    // params: 0: list (i32), 1: idx (i32) -> f64
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.i32_const(LK_F64);
    c.op(OP_I32_EQ);
    c.if_(TY_F64);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(1);
        c.i32_const(3);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_F64_LOAD, 3, 0);
    }
    c.op(OP_ELSE);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(1);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 2, 0);
        c.load(OP_I64_LOAD, 3, 8);
        c.op(OP_F64_REINTERPRET_I64);
    }
    c.op(OP_END);
    c.finish_body(&[])
}

fn build_arr_validate(arr_i64_at: u32) -> Vec<u8> {
    // param 0: shape (i32) -> i32 (total elements; traps if invalid)
    // locals: 1: rank (i32), 2: i (i32), 3: has_zero (i32), 4: d (i64), 5: total (i64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(1);
    c.i32_const(1);
    c.op(OP_I32_LT_S);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.i32_const(0);
    c.local_set(2);
    c.i32_const(0);
    c.local_set(3);
    c.i64_const(1);
    c.local_set(5);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(2);
        c.local_get(1);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(0);
        c.local_get(2);
        c.call(arr_i64_at);
        c.local_tee(4);
        c.i64_const(0);
        c.op(OP_I64_LT_S);
        c.if_(TY_VOID);
        c.op(OP_UNREACHABLE);
        c.op(OP_END);
        c.local_get(4);
        c.i64_const(0);
        c.op(OP_I64_EQ);
        c.if_(TY_VOID);
        c.i32_const(1);
        c.local_set(3);
        c.op(OP_END);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(2);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(3);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.i32_const(0);
    c.local_set(2);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(2);
        c.local_get(1);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(0);
        c.local_get(2);
        c.call(arr_i64_at);
        c.local_tee(4);
        c.i64_const(134_217_728); // 128M elements max in 32-bit wasm
        c.local_get(5);
        c.op(OP_I64_DIV_S);
        c.op(OP_I64_GT_S);
        c.if_(TY_VOID);
        c.op(OP_UNREACHABLE);
        c.op(OP_END);
        c.local_get(5);
        c.local_get(4);
        c.op(OP_I64_MUL);
        c.local_set(5);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(2);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(5);
    c.op(OP_I32_WRAP_I64);
    c.finish_body(&[(3, TY_I32), (2, TY_I64)])
}

fn build_arr_copy_shape(list_alloc: u32, arr_i64_at: u32) -> Vec<u8> {
    // param 0: shape (i32) -> i32 (fresh LK_I64 list)
    // locals: 1: rank, 2: out, 3: dst, 4: i
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(1);
    c.i32_const(LK_I64);
    c.local_get(1);
    c.call(list_alloc);
    c.local_tee(2);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(3);
    c.i32_const(0);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(4);
        c.local_get(1);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(3);
        c.local_get(4);
        c.i32_const(3);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.local_get(0);
        c.local_get(4);
        c.call(arr_i64_at);
        c.store(OP_I64_STORE, 3, 0);
        c.local_get(4);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(4);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(2);
    c.finish_body(&[(4, TY_I32)])
}

fn build_arr_shape1(list_alloc: u32) -> Vec<u8> {
    // param 0: d0 (i64) -> i32
    // local 1: l
    let mut c = Code::new();
    c.i32_const(LK_I64);
    c.i32_const(1);
    c.call(list_alloc);
    c.local_tee(1);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(0);
    c.store(OP_I64_STORE, 3, 0);
    c.local_get(1);
    c.finish_body(&[(1, TY_I32)])
}

fn build_arr_shape2(list_alloc: u32) -> Vec<u8> {
    // params: 0: d0 (i64), 1: d1 (i64) -> i32
    // local 2: l, 3: buf
    let mut c = Code::new();
    c.i32_const(LK_I64);
    c.i32_const(2);
    c.call(list_alloc);
    c.local_tee(2);
    c.i32_const(2);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(3);
    c.local_get(0);
    c.store(OP_I64_STORE, 3, 0);
    c.local_get(3);
    c.local_get(1);
    c.store(OP_I64_STORE, 3, 8);
    c.local_get(2);
    c.finish_body(&[(2, TY_I32)])
}

fn build_arr_shapes_eq(arr_i64_at: u32) -> Vec<u8> {
    // params: 0: sa, 1: sb -> i32 (bool)
    // locals: 2: len, 3: i
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.i32_const(0);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(3);
        c.local_get(2);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(0);
        c.local_get(3);
        c.call(arr_i64_at);
        c.local_get(1);
        c.local_get(3);
        c.call(arr_i64_at);
        c.op(OP_I64_NE);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.local_get(3);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(3);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.i32_const(1);
    c.finish_body(&[(2, TY_I32)])
}

fn build_arr_min_f64() -> Vec<u8> {
    // params: 0: x, 1: y -> f64 (IEEE-754 minimum: NaN propagates, -0.0 < +0.0)
    let mut c = Code::new();
    c.local_get(0);
    c.local_get(0);
    c.op(OP_F64_NE);
    c.if_(TY_VOID);
    c.local_get(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(1);
    c.local_get(1);
    c.op(OP_F64_NE);
    c.if_(TY_VOID);
    c.local_get(1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.local_get(1);
    c.op(OP_F64_LT);
    c.if_(TY_VOID);
    c.local_get(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(1);
    c.local_get(0);
    c.op(OP_F64_LT);
    c.if_(TY_VOID);
    c.local_get(1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.op(OP_I64_REINTERPRET_F64);
    c.i64_const(0);
    c.op(OP_I64_LT_S);
    c.if_(TY_F64);
    c.local_get(0);
    c.op(OP_ELSE);
    c.local_get(1);
    c.op(OP_END);
    c.finish_body(&[])
}

fn build_arr_max_f64() -> Vec<u8> {
    // params: 0: x, 1: y -> f64 (IEEE-754 maximum: NaN propagates, +0.0 > -0.0)
    let mut c = Code::new();
    c.local_get(0);
    c.local_get(0);
    c.op(OP_F64_NE);
    c.if_(TY_VOID);
    c.local_get(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(1);
    c.local_get(1);
    c.op(OP_F64_NE);
    c.if_(TY_VOID);
    c.local_get(1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.local_get(1);
    c.op(OP_F64_GT);
    c.if_(TY_VOID);
    c.local_get(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(1);
    c.local_get(0);
    c.op(OP_F64_GT);
    c.if_(TY_VOID);
    c.local_get(1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.op(OP_I64_REINTERPRET_F64);
    c.i64_const(0);
    c.op(OP_I64_GE_S);
    c.if_(TY_F64);
    c.local_get(0);
    c.op(OP_ELSE);
    c.local_get(1);
    c.op(OP_END);
    c.finish_body(&[])
}

fn build_arr_flat_index(arr_i64_at: u32) -> Vec<u8> {
    // params: 0: shape, 1: index -> i32 (flat offset; traps on mismatch/oob)
    // locals: 2: rank, 3: i, 4: off, 5: idx (i64), 6: dim (i64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.i32_const(0);
    c.local_set(3);
    c.i32_const(0);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(3);
        c.local_get(2);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(1);
        c.local_get(3);
        c.call(arr_i64_at);
        c.local_set(5);
        c.local_get(0);
        c.local_get(3);
        c.call(arr_i64_at);
        c.local_set(6);
        c.local_get(5);
        c.i64_const(0);
        c.op(OP_I64_LT_S);
        c.local_get(5);
        c.local_get(6);
        c.op(OP_I64_GE_S);
        c.op(OP_I32_OR);
        c.if_(TY_VOID);
        c.op(OP_UNREACHABLE);
        c.op(OP_END);
        c.local_get(4);
        c.local_get(6);
        c.op(OP_I32_WRAP_I64);
        c.op(OP_I32_MUL);
        c.local_get(5);
        c.op(OP_I32_WRAP_I64);
        c.op(OP_I32_ADD);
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
    c.finish_body(&[(3, TY_I32), (2, TY_I64)])
}

fn build_arr_cow(
    dup: u32,
    list_alloc: u32,
    memcpy: u32,
    arr_make: u32,
    arr_f64_at: u32,
) -> Vec<u8> {
    // params: 0: a (i32), 1: copy_data (i32) -> i32 (unique Array with LK_F64 data)
    // locals: 2: dl, 3: len, 4: nl, 5: i, 6: dst
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(2);
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    // In-place fast path: a.rc <= 1 && dl.rc <= 1 && (dl.kind == LK_F64 || len == 0)
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(1);
    c.op(OP_I32_LE_S);
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(1);
    c.op(OP_I32_LE_S);
    c.op(OP_I32_AND);
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 16);
    c.i32_const(LK_F64);
    c.op(OP_I32_EQ);
    c.local_get(3);
    c.op(OP_I32_EQZ);
    c.op(OP_I32_OR);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.local_get(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    // Allocate fresh LK_F64 list
    c.i32_const(LK_F64);
    c.local_get(3);
    c.call(list_alloc);
    c.local_tee(4);
    c.local_get(3);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(1);
    c.local_get(3);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    {
        c.local_get(4);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_set(6);
        c.local_get(2);
        c.load(OP_I32_LOAD, 2, 16);
        c.i32_const(LK_F64);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        {
            c.local_get(6);
            c.local_get(2);
            c.load(OP_I32_LOAD, 2, 20);
            c.local_get(3);
            c.i32_const(3);
            c.op(OP_I32_SHL);
            c.call(memcpy);
        }
        c.op(OP_ELSE);
        {
            c.i32_const(0);
            c.local_set(5);
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            c.local_get(5);
            c.local_get(3);
            c.op(OP_I32_GE_S);
            c.br_if(1);
            c.local_get(6);
            c.local_get(5);
            c.i32_const(3);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.local_get(2);
            c.local_get(5);
            c.call(arr_f64_at);
            c.store(OP_F64_STORE, 3, 0);
            c.local_get(5);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(5);
            c.br(0);
            c.op(OP_END);
            c.op(OP_END);
        }
        c.op(OP_END);
    }
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.call(dup);
    c.local_get(4);
    c.call(arr_make);
    c.finish_body(&[(5, TY_I32)])
}

fn build_arr_put_off(arr_cow: u32) -> Vec<u8> {
    // params: 0: a, 1: off (i32), 2: val (f64) -> i32
    // local 3: out
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(1);
    c.call(arr_cow);
    c.local_tee(3);
    c.load(OP_I32_LOAD, 2, 20);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(1);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(2);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(3);
    c.finish_body(&[(1, TY_I32)])
}

fn build_array_zeros(list_alloc: u32, validate: u32, copy_shape: u32, arr_make: u32) -> Vec<u8> {
    // param 0: shape -> i32
    // locals: 1: len, 2: dl, 3: buf, 4: i
    let mut c = Code::new();
    c.local_get(0);
    c.call(validate);
    c.local_set(1);
    c.i32_const(LK_F64);
    c.local_get(1);
    c.call(list_alloc);
    c.local_tee(2);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(3);
    c.i32_const(0);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(4);
    c.local_get(1);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(3);
    c.local_get(4);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.f64_const(0.0);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(4);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(0);
    c.call(copy_shape);
    c.local_get(2);
    c.call(arr_make);
    c.finish_body(&[(4, TY_I32)])
}

fn build_array_full(list_alloc: u32, validate: u32, copy_shape: u32, arr_make: u32) -> Vec<u8> {
    // params: 0: shape, 1: val (f64) -> i32
    // locals: 2: len, 3: dl, 4: buf, 5: i
    let mut c = Code::new();
    c.local_get(0);
    c.call(validate);
    c.local_set(2);
    c.i32_const(LK_F64);
    c.local_get(2);
    c.call(list_alloc);
    c.local_tee(3);
    c.local_get(2);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(3);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(4);
    c.i32_const(0);
    c.local_set(5);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(5);
    c.local_get(2);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(4);
    c.local_get(5);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(0);
    c.call(copy_shape);
    c.local_get(3);
    c.call(arr_make);
    c.finish_body(&[(4, TY_I32)])
}

fn build_array_of_list(
    list_alloc: u32,
    drop: u32,
    shape1: u32,
    arr_make: u32,
    f64_at: u32,
) -> Vec<u8> {
    // param 0: items -> i32
    // locals: 1: len, 2: dl, 3: buf, 4: i
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(1);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.i32_const(LK_F64);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(1);
        c.op(OP_I64_EXTEND_I32_S);
        c.call(shape1);
        c.local_get(0);
        c.call(arr_make);
        c.op(OP_RETURN);
    }
    c.op(OP_END);
    c.i32_const(LK_F64);
    c.local_get(1);
    c.call(list_alloc);
    c.local_tee(2);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(3);
    c.i32_const(0);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(4);
    c.local_get(1);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(3);
    c.local_get(4);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(0);
    c.local_get(4);
    c.call(f64_at);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(4);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(0);
    c.call(drop);
    c.local_get(1);
    c.op(OP_I64_EXTEND_I32_S);
    c.call(shape1);
    c.local_get(2);
    c.call(arr_make);
    c.finish_body(&[(4, TY_I32)])
}

fn build_array_of_rows(list_alloc: u32, shape2: u32, arr_make: u32, f64_at: u32) -> Vec<u8> {
    // param 0: rows (List<List<F64>>) -> i32
    // locals: 1: nr, 2: nc, 3: r, 4: c_i, 5: rbuf, 6: row, 7: dl, 8: dst, 9: total
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(1);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.i64_const(0);
    c.i64_const(0);
    c.call(shape2);
    c.i32_const(LK_F64);
    c.i32_const(0);
    c.call(list_alloc);
    c.call(arr_make);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(5);
    c.load(OP_I32_LOAD, 2, 0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    // Validate rectangular
    c.i32_const(1);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(1);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(5);
    c.local_get(3);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD, 2, 0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_get(2);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(1);
    c.local_get(2);
    c.op(OP_I32_MUL);
    c.local_set(9);
    c.i32_const(LK_F64);
    c.local_get(9);
    c.call(list_alloc);
    c.local_tee(7);
    c.local_get(9);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(7);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(8);
    c.i32_const(0);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(1);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(5);
    c.local_get(3);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_set(6);
    c.i32_const(0);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(4);
    c.local_get(2);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(8);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_MUL);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(6);
    c.local_get(4);
    c.call(f64_at);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(4);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(1);
    c.op(OP_I64_EXTEND_I32_S);
    c.local_get(2);
    c.op(OP_I64_EXTEND_I32_S);
    c.call(shape2);
    c.local_get(7);
    c.call(arr_make);
    c.finish_body(&[(9, TY_I32)])
}

fn emit_is_finite(c: &mut Code, loc: u32) {
    // Leaves i32 1 if finite, 0 if NaN/inf
    c.local_get(loc);
    c.local_get(loc);
    c.op(OP_F64_EQ);
    c.local_get(loc);
    c.op(OP_F64_ABS);
    c.f64_const(f64::INFINITY);
    c.op(OP_F64_LT);
    c.op(OP_I32_AND);
}

fn build_array_range(list_alloc: u32, shape1: u32, arr_make: u32) -> Vec<u8> {
    // params: 0: start, 1: end, 2: step (all f64) -> i32
    // locals: 3: count, 4: dl, 5: buf, 6: i, 7: est (f64), 8: v (f64)
    let mut c = Code::new();
    emit_is_finite(&mut c, 0);
    emit_is_finite(&mut c, 1);
    c.op(OP_I32_AND);
    emit_is_finite(&mut c, 2);
    c.op(OP_I32_AND);
    c.local_get(2);
    c.f64_const(0.0);
    c.op(OP_F64_NE);
    c.op(OP_I32_AND);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    // Empty direction check
    c.local_get(2);
    c.f64_const(0.0);
    c.op(OP_F64_GT);
    c.local_get(0);
    c.local_get(1);
    c.op(OP_F64_GE);
    c.op(OP_I32_AND);
    c.local_get(2);
    c.f64_const(0.0);
    c.op(OP_F64_LT);
    c.local_get(0);
    c.local_get(1);
    c.op(OP_F64_LE);
    c.op(OP_I32_AND);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.i64_const(0);
    c.call(shape1);
    c.i32_const(LK_F64);
    c.i32_const(0);
    c.call(list_alloc);
    c.call(arr_make);
    c.op(OP_RETURN);
    c.op(OP_END);
    // est = ceil((end - start) / step)
    c.local_get(1);
    c.local_get(0);
    c.op(OP_F64_SUB);
    c.local_get(2);
    c.op(OP_F64_DIV);
    c.op(OP_F64_CEIL);
    c.local_tee(7);
    c.f64_const(0.0);
    c.op(OP_F64_LT);
    c.local_get(7);
    c.f64_const(134_217_728.0);
    c.op(OP_F64_GT);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(7);
    c.op(OP_I64_TRUNC_F64_S);
    c.op(OP_I32_WRAP_I64);
    c.local_set(3);
    // Adjust down
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.i32_const(0);
    c.op(OP_I32_LE_S);
    c.br_if(1);
    c.local_get(0);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.op(OP_I64_EXTEND_I32_S);
    c.op(OP_F64_CONVERT_I64_S);
    c.local_get(2);
    c.op(OP_F64_MUL);
    c.op(OP_F64_ADD);
    c.local_set(8);
    c.local_get(2);
    c.f64_const(0.0);
    c.op(OP_F64_GT);
    c.if_(TY_I32);
    c.local_get(8);
    c.local_get(1);
    c.op(OP_F64_LT);
    c.op(OP_ELSE);
    c.local_get(8);
    c.local_get(1);
    c.op(OP_F64_GT);
    c.op(OP_END);
    c.br_if(1);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    // Adjust up
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(0);
    c.local_get(3);
    c.op(OP_I64_EXTEND_I32_S);
    c.op(OP_F64_CONVERT_I64_S);
    c.local_get(2);
    c.op(OP_F64_MUL);
    c.op(OP_F64_ADD);
    c.local_set(8);
    c.local_get(2);
    c.f64_const(0.0);
    c.op(OP_F64_GT);
    c.if_(TY_I32);
    c.local_get(8);
    c.local_get(1);
    c.op(OP_F64_LT);
    c.op(OP_ELSE);
    c.local_get(8);
    c.local_get(1);
    c.op(OP_F64_GT);
    c.op(OP_END);
    c.op(OP_I32_EQZ);
    c.br_if(1);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    // Fill
    c.i32_const(LK_F64);
    c.local_get(3);
    c.call(list_alloc);
    c.local_tee(4);
    c.local_get(3);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(4);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(5);
    c.i32_const(0);
    c.local_set(6);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(6);
    c.local_get(3);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(5);
    c.local_get(6);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(0);
    c.local_get(6);
    c.op(OP_I64_EXTEND_I32_S);
    c.op(OP_F64_CONVERT_I64_S);
    c.local_get(2);
    c.op(OP_F64_MUL);
    c.op(OP_F64_ADD);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(6);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(6);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(3);
    c.op(OP_I64_EXTEND_I32_S);
    c.call(shape1);
    c.local_get(4);
    c.call(arr_make);
    c.finish_body(&[(4, TY_I32), (2, TY_F64)])
}

fn build_array_linspace(list_alloc: u32, shape1: u32, arr_make: u32) -> Vec<u8> {
    // params: 0: start (f64), 1: end (f64), 2: count (i64) -> i32
    // locals: 3: n, 4: dl, 5: buf, 6: i, 7: denom (f64), 8: span (f64)
    let mut c = Code::new();
    emit_is_finite(&mut c, 0);
    emit_is_finite(&mut c, 1);
    c.op(OP_I32_AND);
    c.local_get(2);
    c.i64_const(0);
    c.op(OP_I64_GE_S);
    c.op(OP_I32_AND);
    c.local_get(2);
    c.i64_const(134_217_728);
    c.op(OP_I64_LE_S);
    c.op(OP_I32_AND);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(2);
    c.op(OP_I32_WRAP_I64);
    c.local_set(3);
    c.i32_const(LK_F64);
    c.local_get(3);
    c.call(list_alloc);
    c.local_tee(4);
    c.local_get(3);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(4);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(5);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(5);
    c.local_get(0);
    c.store(OP_F64_STORE, 3, 0);
    c.op(OP_ELSE);
    c.local_get(3);
    c.i32_const(2);
    c.op(OP_I32_GE_S);
    c.if_(TY_VOID);
    {
        c.local_get(3);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.op(OP_I64_EXTEND_I32_S);
        c.op(OP_F64_CONVERT_I64_S);
        c.local_set(7);
        c.local_get(1);
        c.local_get(0);
        c.op(OP_F64_SUB);
        c.local_set(8);
        c.i32_const(0);
        c.local_set(6);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(6);
        c.local_get(3);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(5);
        c.local_get(6);
        c.i32_const(3);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.local_get(6);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_get(3);
        c.op(OP_I32_EQ);
        c.if_(TY_F64);
        c.local_get(1);
        c.op(OP_ELSE);
        c.local_get(0);
        c.local_get(8);
        c.local_get(6);
        c.op(OP_I64_EXTEND_I32_S);
        c.op(OP_F64_CONVERT_I64_S);
        c.op(OP_F64_MUL);
        c.local_get(7);
        c.op(OP_F64_DIV);
        c.op(OP_F64_ADD);
        c.op(OP_END);
        c.store(OP_F64_STORE, 3, 0);
        c.local_get(6);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(6);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(2);
    c.call(shape1);
    c.local_get(4);
    c.call(arr_make);
    c.finish_body(&[(4, TY_I32), (2, TY_F64)])
}

fn build_array_identity(list_alloc: u32, shape2: u32, arr_make: u32) -> Vec<u8> {
    // param 0: n (i64) -> i32
    // locals: 1: dim, 2: total, 3: dl, 4: buf, 5: i
    let mut c = Code::new();
    c.local_get(0);
    c.i64_const(0);
    c.op(OP_I64_LT_S);
    c.local_get(0);
    c.i64_const(11_585); // sqrt(128M)
    c.op(OP_I64_GT_S);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(0);
    c.op(OP_I32_WRAP_I64);
    c.local_tee(1);
    c.local_get(1);
    c.op(OP_I32_MUL);
    c.local_set(2);
    c.i32_const(LK_F64);
    c.local_get(2);
    c.call(list_alloc);
    c.local_tee(3);
    c.local_get(2);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(3);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(4);
    // Zero
    c.i32_const(0);
    c.local_set(5);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(5);
    c.local_get(2);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(4);
    c.local_get(5);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.f64_const(0.0);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    // Diagonal 1.0
    c.i32_const(0);
    c.local_set(5);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(5);
    c.local_get(1);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(4);
    c.local_get(5);
    c.local_get(1);
    c.op(OP_I32_MUL);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.f64_const(1.0);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(0);
    c.local_get(0);
    c.call(shape2);
    c.local_get(3);
    c.call(arr_make);
    c.finish_body(&[(5, TY_I32)])
}

fn build_array_reshape(
    dup: u32,
    drop: u32,
    validate: u32,
    copy_shape: u32,
    arr_make: u32,
) -> Vec<u8> {
    // params: 0: a, 1: new_shape -> i32
    // locals: 2: new_len, 3: ns, 4: dl
    let mut c = Code::new();
    c.local_get(1);
    c.call(validate);
    c.local_set(2);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(4);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_get(2);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(1);
    c.call(copy_shape);
    c.local_set(3);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(1);
    c.op(OP_I32_LE_S);
    c.if_(TY_VOID);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.call(drop);
    c.local_get(0);
    c.local_get(3);
    c.store(OP_I32_STORE, 2, 16);
    c.local_get(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(3);
    c.local_get(4);
    c.call(dup);
    c.call(arr_make);
    c.local_set(3);
    c.local_get(0);
    c.call(drop);
    c.local_get(3);
    c.finish_body(&[(3, TY_I32)])
}

fn build_array_transpose(
    list_alloc: u32,
    i64_at: u32,
    f64_at: u32,
    shape2: u32,
    arr_make: u32,
) -> Vec<u8> {
    // param 0: a -> i32
    // locals: 1: sh, 2: dl, 3: rows, 4: cols, 5: out, 6: dst, 7: r, 8: c_i
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_tee(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.i32_const(2);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(2);
    c.local_get(1);
    c.i32_const(0);
    c.call(i64_at);
    c.op(OP_I32_WRAP_I64);
    c.local_set(3);
    c.local_get(1);
    c.i32_const(1);
    c.call(i64_at);
    c.op(OP_I32_WRAP_I64);
    c.local_set(4);
    c.i32_const(LK_F64);
    c.local_get(3);
    c.local_get(4);
    c.op(OP_I32_MUL);
    c.call(list_alloc);
    c.local_tee(5);
    c.local_get(3);
    c.local_get(4);
    c.op(OP_I32_MUL);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(5);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(6);
    c.i32_const(0);
    c.local_set(7);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(7);
    c.local_get(3);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.i32_const(0);
    c.local_set(8);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(8);
    c.local_get(4);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(6);
    c.local_get(8);
    c.local_get(3);
    c.op(OP_I32_MUL);
    c.local_get(7);
    c.op(OP_I32_ADD);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(2);
    c.local_get(7);
    c.local_get(4);
    c.op(OP_I32_MUL);
    c.local_get(8);
    c.op(OP_I32_ADD);
    c.call(f64_at);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(8);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(8);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(7);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(7);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(4);
    c.op(OP_I64_EXTEND_I32_S);
    c.local_get(3);
    c.op(OP_I64_EXTEND_I32_S);
    c.call(shape2);
    c.local_get(5);
    c.call(arr_make);
    c.finish_body(&[(8, TY_I32)])
}

fn build_array_rows(list_alloc: u32, i64_at: u32, f64_at: u32) -> Vec<u8> {
    // param 0: a -> i32 (List<List<F64>>)
    // locals: 1: sh, 2: dl, 3: rows, 4: cols, 5: out, 6: obuf, 7: r, 8: row, 9: rbuf, 10: c_i
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_tee(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.i32_const(2);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(2);
    c.local_get(1);
    c.i32_const(0);
    c.call(i64_at);
    c.op(OP_I32_WRAP_I64);
    c.local_set(3);
    c.local_get(1);
    c.i32_const(1);
    c.call(i64_at);
    c.op(OP_I32_WRAP_I64);
    c.local_set(4);
    c.i32_const(LK_VAL);
    c.local_get(3);
    c.call(list_alloc);
    c.local_tee(5);
    c.local_get(3);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(5);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(6);
    c.i32_const(0);
    c.local_set(7);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(7);
    c.local_get(3);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.i32_const(LK_F64);
    c.local_get(4);
    c.call(list_alloc);
    c.local_tee(8);
    c.local_get(4);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(8);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(9);
    c.i32_const(0);
    c.local_set(10);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(10);
    c.local_get(4);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(9);
    c.local_get(10);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(2);
    c.local_get(7);
    c.local_get(4);
    c.op(OP_I32_MUL);
    c.local_get(10);
    c.op(OP_I32_ADD);
    c.call(f64_at);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(10);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(10);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(6);
    c.local_get(7);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(8);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(7);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(7);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(5);
    c.finish_body(&[(10, TY_I32)])
}

fn build_array_at1(i64_at: u32, f64_at: u32) -> Vec<u8> {
    // params: 0: a, 1: i (i64) -> f64
    // local 2: sh
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_tee(2);
    c.load(OP_I32_LOAD, 2, 8);
    c.i32_const(1);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(1);
    c.local_get(2);
    c.i32_const(0);
    c.call(i64_at);
    c.op(OP_I64_GE_U);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(1);
    c.op(OP_I32_WRAP_I64);
    c.call(f64_at);
    c.finish_body(&[(1, TY_I32)])
}

fn build_array_at2(i64_at: u32, f64_at: u32) -> Vec<u8> {
    // params: 0: a, 1: i (i64), 2: j (i64) -> f64
    // locals: 3: sh, 4: cols (i64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_tee(3);
    c.load(OP_I32_LOAD, 2, 8);
    c.i32_const(2);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(1);
    c.local_get(3);
    c.i32_const(0);
    c.call(i64_at);
    c.op(OP_I64_GE_U);
    c.local_get(2);
    c.local_get(3);
    c.i32_const(1);
    c.call(i64_at);
    c.local_tee(4);
    c.op(OP_I64_GE_U);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(1);
    c.local_get(4);
    c.op(OP_I64_MUL);
    c.local_get(2);
    c.op(OP_I64_ADD);
    c.op(OP_I32_WRAP_I64);
    c.call(f64_at);
    c.finish_body(&[(1, TY_I32), (1, TY_I64)])
}

fn build_array_get(flat_index: u32, f64_at: u32) -> Vec<u8> {
    // params: 0: a, 1: idx_list -> f64
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_get(1);
    c.call(flat_index);
    c.call(f64_at);
    c.finish_body(&[])
}

fn build_array_put1(i64_at: u32, put_off: u32) -> Vec<u8> {
    // params: 0: a, 1: i (i64), 2: val (f64) -> i32
    // local 3: sh
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_tee(3);
    c.load(OP_I32_LOAD, 2, 8);
    c.i32_const(1);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(1);
    c.local_get(3);
    c.i32_const(0);
    c.call(i64_at);
    c.op(OP_I64_GE_U);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(0);
    c.local_get(1);
    c.op(OP_I32_WRAP_I64);
    c.local_get(2);
    c.call(put_off);
    c.finish_body(&[(1, TY_I32)])
}

fn build_array_put2(i64_at: u32, put_off: u32) -> Vec<u8> {
    // params: 0: a, 1: i (i64), 2: j (i64), 3: val (f64) -> i32
    // locals: 4: sh, 5: cols (i64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_tee(4);
    c.load(OP_I32_LOAD, 2, 8);
    c.i32_const(2);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(1);
    c.local_get(4);
    c.i32_const(0);
    c.call(i64_at);
    c.op(OP_I64_GE_U);
    c.local_get(2);
    c.local_get(4);
    c.i32_const(1);
    c.call(i64_at);
    c.local_tee(5);
    c.op(OP_I64_GE_U);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(0);
    c.local_get(1);
    c.local_get(5);
    c.op(OP_I64_MUL);
    c.local_get(2);
    c.op(OP_I64_ADD);
    c.op(OP_I32_WRAP_I64);
    c.local_get(3);
    c.call(put_off);
    c.finish_body(&[(1, TY_I32), (1, TY_I64)])
}

fn build_array_put(flat_index: u32, put_off: u32) -> Vec<u8> {
    // params: 0: a, 1: idx_list, 2: val (f64) -> i32
    let mut c = Code::new();
    c.local_get(0);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_get(1);
    c.call(flat_index);
    c.local_get(2);
    c.call(put_off);
    c.finish_body(&[])
}

fn build_array_row(
    list_alloc: u32,
    i64_at: u32,
    f64_at: u32,
    shape1: u32,
    arr_make: u32,
) -> Vec<u8> {
    // params: 0: a, 1: row_idx (i64) -> i32
    // locals: 2: sh, 3: dl, 4: cols, 5: out, 6: dst, 7: j, 8: base
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_tee(2);
    c.load(OP_I32_LOAD, 2, 8);
    c.i32_const(2);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(1);
    c.local_get(2);
    c.i32_const(0);
    c.call(i64_at);
    c.op(OP_I64_GE_U);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(3);
    c.local_get(2);
    c.i32_const(1);
    c.call(i64_at);
    c.op(OP_I32_WRAP_I64);
    c.local_set(4);
    c.i32_const(LK_F64);
    c.local_get(4);
    c.call(list_alloc);
    c.local_tee(5);
    c.local_get(4);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(5);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(6);
    c.local_get(1);
    c.op(OP_I32_WRAP_I64);
    c.local_get(4);
    c.op(OP_I32_MUL);
    c.local_set(8);
    c.i32_const(0);
    c.local_set(7);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(7);
    c.local_get(4);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(6);
    c.local_get(7);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(3);
    c.local_get(8);
    c.local_get(7);
    c.op(OP_I32_ADD);
    c.call(f64_at);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(7);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(7);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(4);
    c.op(OP_I64_EXTEND_I32_S);
    c.call(shape1);
    c.local_get(5);
    c.call(arr_make);
    c.finish_body(&[(7, TY_I32)])
}

fn build_array_column(
    list_alloc: u32,
    i64_at: u32,
    f64_at: u32,
    shape1: u32,
    arr_make: u32,
) -> Vec<u8> {
    // params: 0: a, 1: col_idx (i64) -> i32
    // locals: 2: sh, 3: dl, 4: rows, 5: cols, 6: out, 7: dst, 8: r, 9: col
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_tee(2);
    c.load(OP_I32_LOAD, 2, 8);
    c.i32_const(2);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(1);
    c.local_get(2);
    c.i32_const(1);
    c.call(i64_at);
    c.op(OP_I64_GE_U);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(3);
    c.local_get(2);
    c.i32_const(0);
    c.call(i64_at);
    c.op(OP_I32_WRAP_I64);
    c.local_set(4);
    c.local_get(2);
    c.i32_const(1);
    c.call(i64_at);
    c.op(OP_I32_WRAP_I64);
    c.local_set(5);
    c.local_get(1);
    c.op(OP_I32_WRAP_I64);
    c.local_set(9);
    c.i32_const(LK_F64);
    c.local_get(4);
    c.call(list_alloc);
    c.local_tee(6);
    c.local_get(4);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(6);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(7);
    c.i32_const(0);
    c.local_set(8);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(8);
    c.local_get(4);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(7);
    c.local_get(8);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(3);
    c.local_get(8);
    c.local_get(5);
    c.op(OP_I32_MUL);
    c.local_get(9);
    c.op(OP_I32_ADD);
    c.call(f64_at);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(8);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(8);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(4);
    c.op(OP_I64_EXTEND_I32_S);
    c.call(shape1);
    c.local_get(6);
    c.call(arr_make);
    c.finish_body(&[(8, TY_I32)])
}

fn build_array_slice(list_alloc: u32, i64_at: u32, f64_at: u32, arr_make: u32) -> Vec<u8> {
    // params: 0: a, 1: axis (i64), 2: start (i64), 3: end (i64) -> i32
    // locals: 4: sh, 5: dl, 6: rank, 7: ax, 8: dim, 9: span, 10: outer, 11: inner,
    //         12: nsh, 13: nsh_buf, 14: k, 15: out, 16: dst, 17: o, 18: strip, 19: j, 20: src_base,
    //         21: d (i64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_tee(4);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(6);
    c.local_get(1);
    c.local_get(6);
    c.op(OP_I64_EXTEND_I32_S);
    c.op(OP_I64_GE_U);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(1);
    c.op(OP_I32_WRAP_I64);
    c.local_set(7);
    c.local_get(4);
    c.local_get(7);
    c.call(i64_at);
    c.local_set(21);
    c.local_get(2);
    c.i64_const(0);
    c.op(OP_I64_LT_S);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I64_LT_S);
    c.op(OP_I32_OR);
    c.local_get(3);
    c.local_get(21);
    c.op(OP_I64_GT_S);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(21);
    c.op(OP_I32_WRAP_I64);
    c.local_set(8);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I64_SUB);
    c.op(OP_I32_WRAP_I64);
    c.local_set(9);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(5);
    // Build new shape + compute outer/inner
    c.i32_const(LK_I64);
    c.local_get(6);
    c.call(list_alloc);
    c.local_tee(12);
    c.local_get(6);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(12);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(13);
    c.i32_const(1);
    c.local_set(10);
    c.i32_const(1);
    c.local_set(11);
    c.i32_const(0);
    c.local_set(14);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(14);
    c.local_get(6);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(4);
    c.local_get(14);
    c.call(i64_at);
    c.local_set(21);
    c.local_get(13);
    c.local_get(14);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(14);
    c.local_get(7);
    c.op(OP_I32_EQ);
    c.if_(TY_I64);
    c.local_get(9);
    c.op(OP_I64_EXTEND_I32_S);
    c.op(OP_ELSE);
    c.local_get(21);
    c.op(OP_END);
    c.store(OP_I64_STORE, 3, 0);
    c.local_get(14);
    c.local_get(7);
    c.op(OP_I32_LT_S);
    c.if_(TY_VOID);
    c.local_get(10);
    c.local_get(21);
    c.op(OP_I32_WRAP_I64);
    c.op(OP_I32_MUL);
    c.local_set(10);
    c.op(OP_ELSE);
    c.local_get(14);
    c.local_get(7);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    c.local_get(11);
    c.local_get(21);
    c.op(OP_I32_WRAP_I64);
    c.op(OP_I32_MUL);
    c.local_set(11);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(14);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(14);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    // Copy strips
    c.local_get(9);
    c.local_get(11);
    c.op(OP_I32_MUL);
    c.local_set(18);
    c.i32_const(LK_F64);
    c.local_get(10);
    c.local_get(18);
    c.op(OP_I32_MUL);
    c.call(list_alloc);
    c.local_tee(15);
    c.local_get(10);
    c.local_get(18);
    c.op(OP_I32_MUL);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(15);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(16);
    c.i32_const(0);
    c.local_set(17);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(17);
    c.local_get(10);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(17);
    c.local_get(8);
    c.op(OP_I32_MUL);
    c.local_get(2);
    c.op(OP_I32_WRAP_I64);
    c.op(OP_I32_ADD);
    c.local_get(11);
    c.op(OP_I32_MUL);
    c.local_set(20);
    c.i32_const(0);
    c.local_set(19);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(19);
    c.local_get(18);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(16);
    c.local_get(17);
    c.local_get(18);
    c.op(OP_I32_MUL);
    c.local_get(19);
    c.op(OP_I32_ADD);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(5);
    c.local_get(20);
    c.local_get(19);
    c.op(OP_I32_ADD);
    c.call(f64_at);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(19);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(19);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(17);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(17);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(12);
    c.local_get(15);
    c.call(arr_make);
    c.finish_body(&[(17, TY_I32), (1, TY_I64)])
}

fn build_array_binop(
    shapes_eq: u32,
    arr_cow: u32,
    f64_at: u32,
    min_f64: u32,
    max_f64: u32,
) -> Vec<u8> {
    // params: 0: a, 1: b, 2: op -> i32
    // locals: 3: adl, 4: bdl, 5: len, 6: out, 7: dst, 8: i, 9: x (f64), 10: y (f64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 16);
    c.call(shapes_eq);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(3);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(4);
    c.local_get(3);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(5);
    c.local_get(0);
    c.i32_const(0);
    c.call(arr_cow);
    c.local_tee(6);
    c.load(OP_I32_LOAD, 2, 20);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(7);
    c.i32_const(0);
    c.local_set(8);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(8);
    c.local_get(5);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(3);
    c.local_get(8);
    c.call(f64_at);
    c.local_set(9);
    c.local_get(4);
    c.local_get(8);
    c.call(f64_at);
    c.local_set(10);
    c.local_get(7);
    c.local_get(8);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    // Dispatch op
    c.local_get(2);
    c.i32_const(WAB_ADD);
    c.op(OP_I32_EQ);
    c.if_(TY_F64);
    c.local_get(9);
    c.local_get(10);
    c.op(OP_F64_ADD);
    c.op(OP_ELSE);
    c.local_get(2);
    c.i32_const(WAB_SUB);
    c.op(OP_I32_EQ);
    c.if_(TY_F64);
    c.local_get(9);
    c.local_get(10);
    c.op(OP_F64_SUB);
    c.op(OP_ELSE);
    c.local_get(2);
    c.i32_const(WAB_MUL);
    c.op(OP_I32_EQ);
    c.if_(TY_F64);
    c.local_get(9);
    c.local_get(10);
    c.op(OP_F64_MUL);
    c.op(OP_ELSE);
    c.local_get(2);
    c.i32_const(WAB_DIV);
    c.op(OP_I32_EQ);
    c.if_(TY_F64);
    c.local_get(9);
    c.local_get(10);
    c.op(OP_F64_DIV);
    c.op(OP_ELSE);
    c.local_get(2);
    c.i32_const(WAB_MIN);
    c.op(OP_I32_EQ);
    c.if_(TY_F64);
    c.local_get(9);
    c.local_get(10);
    c.call(min_f64);
    c.op(OP_ELSE);
    c.local_get(9);
    c.local_get(10);
    c.call(max_f64);
    c.op(OP_END);
    c.op(OP_END);
    c.op(OP_END);
    c.op(OP_END);
    c.op(OP_END);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(8);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(8);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(6);
    c.finish_body(&[(6, TY_I32), (2, TY_F64)])
}

fn build_array_scalar_op(arr_cow: u32, f64_at: u32, pow_idx: u32) -> Vec<u8> {
    // params: 0: a, 1: s (f64), 2: op (i32) -> i32
    // locals: 3: adl, 4: len, 5: out, 6: dst, 7: i, 8: x (f64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(3);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(4);
    c.local_get(0);
    c.i32_const(0);
    c.call(arr_cow);
    c.local_tee(5);
    c.load(OP_I32_LOAD, 2, 20);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(6);
    c.i32_const(0);
    c.local_set(7);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(7);
    c.local_get(4);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(3);
    c.local_get(7);
    c.call(f64_at);
    c.local_set(8);
    c.local_get(6);
    c.local_get(7);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(2);
    c.i32_const(WAS_ADD);
    c.op(OP_I32_EQ);
    c.if_(TY_F64);
    c.local_get(8);
    c.local_get(1);
    c.op(OP_F64_ADD);
    c.op(OP_ELSE);
    c.local_get(2);
    c.i32_const(WAS_MUL);
    c.op(OP_I32_EQ);
    c.if_(TY_F64);
    c.local_get(8);
    c.local_get(1);
    c.op(OP_F64_MUL);
    c.op(OP_ELSE);
    c.local_get(2);
    c.i32_const(WAS_DIV);
    c.op(OP_I32_EQ);
    c.if_(TY_F64);
    c.local_get(8);
    c.local_get(1);
    c.op(OP_F64_DIV);
    c.op(OP_ELSE);
    c.local_get(8);
    c.local_get(1);
    c.call(pow_idx);
    c.op(OP_END);
    c.op(OP_END);
    c.op(OP_END);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(7);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(7);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(5);
    c.finish_body(&[(5, TY_I32), (1, TY_F64)])
}

fn build_array_unary_op(arr_cow: u32, f64_at: u32, math: MathHelpers) -> Vec<u8> {
    // params: 0: a, 1: op (i32) -> i32
    // locals: 2: adl, 3: len, 4: out, 5: dst, 6: i, 7: x (f64), 8: t (f64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(2);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.local_get(0);
    c.i32_const(0);
    c.call(arr_cow);
    c.local_tee(4);
    c.load(OP_I32_LOAD, 2, 20);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(5);
    c.i32_const(0);
    c.local_set(6);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(6);
    c.local_get(3);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(2);
    c.local_get(6);
    c.call(f64_at);
    c.local_set(7);
    c.local_get(5);
    c.local_get(6);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    // Dispatch 11 unary ops
    type UnaryEmit<'a> = Box<dyn Fn(&mut Code) + 'a>;
    let ops: &[(i32, UnaryEmit<'_>)] = &[
        (
            WAU_NEG,
            Box::new(|c| {
                c.local_get(7);
                c.op(OP_F64_NEG);
            }),
        ),
        (
            WAU_ABS,
            Box::new(|c| {
                c.local_get(7);
                c.op(OP_F64_ABS);
            }),
        ),
        (
            WAU_SQRT,
            Box::new(|c| {
                c.local_get(7);
                c.op(OP_F64_SQRT);
            }),
        ),
        (
            WAU_EXP,
            Box::new(|c| {
                c.local_get(7);
                c.call(math.f64_exp);
            }),
        ),
        (
            WAU_LOG,
            Box::new(|c| {
                c.local_get(7);
                c.call(math.f64_log);
            }),
        ),
        (
            WAU_SIN,
            Box::new(|c| {
                c.local_get(7);
                c.call(math.f64_sin);
            }),
        ),
        (
            WAU_COS,
            Box::new(|c| {
                c.local_get(7);
                c.call(math.f64_cos);
            }),
        ),
        (
            WAU_TANH,
            Box::new(|c| {
                c.local_get(7);
                c.call(math.f64_tanh);
            }),
        ),
        (
            WAU_FLOOR,
            Box::new(|c| {
                c.local_get(7);
                c.op(OP_F64_FLOOR);
            }),
        ),
        (
            WAU_CEIL,
            Box::new(|c| {
                c.local_get(7);
                c.op(OP_F64_CEIL);
            }),
        ),
    ];
    for (tag, emit) in ops {
        c.local_get(1);
        c.i32_const(*tag);
        c.op(OP_I32_EQ);
        c.if_(TY_F64);
        emit(&mut c);
        c.op(OP_ELSE);
    }
    // WAU_ROUND: halfway away from zero (matching Rust f64::round)
    c.local_get(7);
    c.op(OP_F64_TRUNC);
    c.local_set(8);
    c.local_get(7);
    c.local_get(8);
    c.op(OP_F64_SUB);
    c.op(OP_F64_ABS);
    c.f64_const(0.5);
    c.op(OP_F64_GE);
    c.if_(TY_F64);
    c.local_get(8);
    c.f64_const(1.0);
    c.local_get(7);
    c.op(OP_F64_COPYSIGN);
    c.op(OP_F64_ADD);
    c.op(OP_ELSE);
    c.local_get(8);
    c.op(OP_END);
    for _ in ops {
        c.op(OP_END);
    }
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(6);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(6);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(4);
    c.finish_body(&[(5, TY_I32), (2, TY_F64)])
}

fn build_array_sum(f64_at: u32) -> Vec<u8> {
    // param 0: a -> f64
    // locals: 1: dl, 2: len, 3: i, 4: acc (f64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.f64_const(0.0);
    c.local_set(4);
    c.i32_const(0);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(4);
    c.local_get(1);
    c.local_get(3);
    c.call(f64_at);
    c.op(OP_F64_ADD);
    c.local_set(4);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(4);
    c.finish_body(&[(3, TY_I32), (1, TY_F64)])
}

fn build_array_product(f64_at: u32) -> Vec<u8> {
    // param 0: a -> f64
    // locals: 1: dl, 2: len, 3: i, 4: acc (f64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.f64_const(1.0);
    c.local_set(4);
    c.i32_const(0);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(4);
    c.local_get(1);
    c.local_get(3);
    c.call(f64_at);
    c.op(OP_F64_MUL);
    c.local_set(4);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(4);
    c.finish_body(&[(3, TY_I32), (1, TY_F64)])
}

fn build_array_minmax(alloc: u32, box_i64: u32, f64_at: u32, cmp_fn: u32) -> Vec<u8> {
    // param 0: a -> Option<F64>
    // locals: 1: dl, 2: len, 3: i, 4: tmp, 5: boxp, 6: best (f64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(2);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    emit_opt_none(&mut c, alloc, 4);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(1);
    c.i32_const(0);
    c.call(f64_at);
    c.local_set(6);
    c.i32_const(1);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(6);
    c.local_get(1);
    c.local_get(3);
    c.call(f64_at);
    c.call(cmp_fn);
    c.local_set(6);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(6);
    c.op(OP_I64_REINTERPRET_F64);
    c.call(box_i64);
    c.local_set(5);
    emit_opt_some_ptr(&mut c, alloc, 4, 5);
    c.finish_body(&[(5, TY_I32), (1, TY_F64)])
}

fn build_array_argminmax(alloc: u32, box_i64: u32, f64_at: u32, is_min: bool) -> Vec<u8> {
    // param 0: a -> Option<I64>
    // locals: 1: dl, 2: len, 3: i, 4: best_idx, 5: tmp, 6: boxp, 7: best (f64), 8: x (f64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(2);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    emit_opt_none(&mut c, alloc, 5);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(1);
    c.i32_const(0);
    c.call(f64_at);
    c.local_tee(7);
    c.local_get(7);
    c.op(OP_F64_NE);
    c.if_(TY_VOID);
    c.i64_const(0);
    c.call(box_i64);
    c.local_set(6);
    emit_opt_some_ptr(&mut c, alloc, 5, 6);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.i32_const(0);
    c.local_set(4);
    c.i32_const(1);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(1);
    c.local_get(3);
    c.call(f64_at);
    c.local_tee(8);
    c.local_get(8);
    c.op(OP_F64_NE);
    c.if_(TY_VOID);
    c.local_get(3);
    c.op(OP_I64_EXTEND_I32_S);
    c.call(box_i64);
    c.local_set(6);
    emit_opt_some_ptr(&mut c, alloc, 5, 6);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(8);
    c.local_get(7);
    c.op(if is_min { OP_F64_LT } else { OP_F64_GT });
    c.if_(TY_VOID);
    c.local_get(8);
    c.local_set(7);
    c.local_get(3);
    c.local_set(4);
    c.op(OP_END);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(4);
    c.op(OP_I64_EXTEND_I32_S);
    c.call(box_i64);
    c.local_set(6);
    emit_opt_some_ptr(&mut c, alloc, 5, 6);
    c.finish_body(&[(6, TY_I32), (2, TY_F64)])
}

fn build_array_dot(i64_at: u32, f64_at: u32) -> Vec<u8> {
    // params: 0: a, 1: b -> f64
    // locals: 2: sa, 3: sb, 4: da, 5: db, 6: len, 7: i, 8: acc (f64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_tee(2);
    c.load(OP_I32_LOAD, 2, 8);
    c.i32_const(1);
    c.op(OP_I32_NE);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_tee(3);
    c.load(OP_I32_LOAD, 2, 8);
    c.i32_const(1);
    c.op(OP_I32_NE);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(2);
    c.i32_const(0);
    c.call(i64_at);
    c.local_get(3);
    c.i32_const(0);
    c.call(i64_at);
    c.op(OP_I64_NE);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(4);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(6);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(5);
    c.f64_const(0.0);
    c.local_set(8);
    c.i32_const(0);
    c.local_set(7);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(7);
    c.local_get(6);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(8);
    c.local_get(4);
    c.local_get(7);
    c.call(f64_at);
    c.local_get(5);
    c.local_get(7);
    c.call(f64_at);
    c.op(OP_F64_MUL);
    c.op(OP_F64_ADD);
    c.local_set(8);
    c.local_get(7);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(7);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(8);
    c.finish_body(&[(6, TY_I32), (1, TY_F64)])
}

fn build_array_norm(f64_at: u32) -> Vec<u8> {
    // param 0: a -> f64
    // locals: 1: dl, 2: len, 3: i, 4: acc (f64), 5: x (f64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.f64_const(0.0);
    c.local_set(4);
    c.i32_const(0);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(4);
    c.local_get(1);
    c.local_get(3);
    c.call(f64_at);
    c.local_tee(5);
    c.local_get(5);
    c.op(OP_F64_MUL);
    c.op(OP_F64_ADD);
    c.local_set(4);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(4);
    c.op(OP_F64_SQRT);
    c.finish_body(&[(3, TY_I32), (2, TY_F64)])
}

fn build_array_sum_or_mean_axis(
    list_alloc: u32,
    i64_at: u32,
    f64_at: u32,
    arr_make: u32,
) -> Vec<u8> {
    // params: 0: a, 1: axis (i64), 2: is_mean (i32) -> i32
    // locals: 3: sh, 4: dl, 5: rank, 6: ax, 7: axis_len, 8: outer, 9: inner,
    //         10: out_rank, 11: nsh, 12: nsh_buf, 13: k, 14: pos,
    //         15: out_len, 16: out, 17: dst, 18: o, 19: j, 20: addr,
    //         21: d (i64), 22: denom (f64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_tee(3);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(5);
    c.local_get(1);
    c.local_get(5);
    c.op(OP_I64_EXTEND_I32_S);
    c.op(OP_I64_GE_U);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(1);
    c.op(OP_I32_WRAP_I64);
    c.local_set(6);
    c.local_get(3);
    c.local_get(6);
    c.call(i64_at);
    c.op(OP_I32_WRAP_I64);
    c.local_set(7);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(4);
    // out_rank = rank == 1 ? 1 : rank - 1
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_EQ);
    c.if_(TY_I32);
    c.i32_const(1);
    c.op(OP_ELSE);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.op(OP_END);
    c.local_set(10);
    c.i32_const(LK_I64);
    c.local_get(10);
    c.call(list_alloc);
    c.local_tee(11);
    c.local_get(10);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(11);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(12);
    c.i32_const(1);
    c.local_set(8);
    c.i32_const(1);
    c.local_set(9);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(12);
        c.i64_const(1);
        c.store(OP_I64_STORE, 3, 0);
    }
    c.op(OP_ELSE);
    {
        c.i32_const(0);
        c.local_set(13);
        c.i32_const(0);
        c.local_set(14);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(13);
        c.local_get(5);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(3);
        c.local_get(13);
        c.call(i64_at);
        c.local_set(21);
        c.local_get(13);
        c.local_get(6);
        c.op(OP_I32_NE);
        c.if_(TY_VOID);
        {
            c.local_get(12);
            c.local_get(14);
            c.i32_const(3);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.local_get(21);
            c.store(OP_I64_STORE, 3, 0);
            c.local_get(14);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(14);
            c.local_get(13);
            c.local_get(6);
            c.op(OP_I32_LT_S);
            c.if_(TY_VOID);
            c.local_get(8);
            c.local_get(21);
            c.op(OP_I32_WRAP_I64);
            c.op(OP_I32_MUL);
            c.local_set(8);
            c.op(OP_ELSE);
            c.local_get(9);
            c.local_get(21);
            c.op(OP_I32_WRAP_I64);
            c.op(OP_I32_MUL);
            c.local_set(9);
            c.op(OP_END);
        }
        c.op(OP_END);
        c.local_get(13);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(13);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
    }
    c.op(OP_END);
    // Zero-init out buffer
    c.local_get(8);
    c.local_get(9);
    c.op(OP_I32_MUL);
    c.local_set(15);
    c.i32_const(LK_F64);
    c.local_get(15);
    c.call(list_alloc);
    c.local_tee(16);
    c.local_get(15);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(16);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(17);
    c.i32_const(0);
    c.local_set(13);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(13);
    c.local_get(15);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(17);
    c.local_get(13);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.f64_const(0.0);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(13);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(13);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    // Accumulate: o in 0..outer, k in 0..axis_len, j in 0..inner
    c.i32_const(0);
    c.local_set(18);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(18);
    c.local_get(8);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.i32_const(0);
    c.local_set(13);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(13);
    c.local_get(7);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.i32_const(0);
    c.local_set(19);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(19);
    c.local_get(9);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(17);
    c.local_get(18);
    c.local_get(9);
    c.op(OP_I32_MUL);
    c.local_get(19);
    c.op(OP_I32_ADD);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_tee(20);
    c.local_get(20);
    c.load(OP_F64_LOAD, 3, 0);
    c.local_get(4);
    c.local_get(18);
    c.local_get(7);
    c.op(OP_I32_MUL);
    c.local_get(13);
    c.op(OP_I32_ADD);
    c.local_get(9);
    c.op(OP_I32_MUL);
    c.local_get(19);
    c.op(OP_I32_ADD);
    c.call(f64_at);
    c.op(OP_F64_ADD);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(19);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(19);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(13);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(13);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(18);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(18);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    // Divide by axis_len if is_mean
    c.local_get(2);
    c.if_(TY_VOID);
    {
        c.local_get(7);
        c.op(OP_I64_EXTEND_I32_S);
        c.op(OP_F64_CONVERT_I64_S);
        c.local_set(22);
        c.i32_const(0);
        c.local_set(13);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(13);
        c.local_get(15);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(17);
        c.local_get(13);
        c.i32_const(3);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.local_tee(20);
        c.local_get(20);
        c.load(OP_F64_LOAD, 3, 0);
        c.local_get(22);
        c.op(OP_F64_DIV);
        c.store(OP_F64_STORE, 3, 0);
        c.local_get(13);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(13);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
    }
    c.op(OP_END);
    c.local_get(11);
    c.local_get(16);
    c.call(arr_make);
    c.finish_body(&[(18, TY_I32), (1, TY_I64), (1, TY_F64)])
}

fn build_array_matmul(
    list_alloc: u32,
    i64_at: u32,
    f64_at: u32,
    shape1: u32,
    shape2: u32,
    arr_make: u32,
) -> Vec<u8> {
    // params: 0: a, 1: b -> i32
    // locals: 2: sa, 3: sb, 4: da, 5: db, 6: n, 7: k, 8: m, 9: is_vec, 10: out_len,
    //         11: out, 12: dst, 13: i, 14: p, 15: j, 16: addr, 17: a_ip (f64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_tee(2);
    c.load(OP_I32_LOAD, 2, 8);
    c.i32_const(2);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_tee(3);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(9); // temporarily rank_b
    c.i32_const(1);
    c.op(OP_I32_NE);
    c.local_get(9);
    c.i32_const(2);
    c.op(OP_I32_NE);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(9);
    c.i32_const(1);
    c.op(OP_I32_EQ);
    c.local_set(9);
    c.local_get(2);
    c.i32_const(0);
    c.call(i64_at);
    c.op(OP_I32_WRAP_I64);
    c.local_set(6);
    c.local_get(2);
    c.i32_const(1);
    c.call(i64_at);
    c.op(OP_I32_WRAP_I64);
    c.local_set(7);
    c.local_get(7);
    c.local_get(3);
    c.i32_const(0);
    c.call(i64_at);
    c.op(OP_I32_WRAP_I64);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(9);
    c.if_(TY_I32);
    c.i32_const(1);
    c.op(OP_ELSE);
    c.local_get(3);
    c.i32_const(1);
    c.call(i64_at);
    c.op(OP_I32_WRAP_I64);
    c.op(OP_END);
    c.local_set(8);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(4);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(5);
    c.local_get(6);
    c.local_get(8);
    c.op(OP_I32_MUL);
    c.local_set(10);
    c.i32_const(LK_F64);
    c.local_get(10);
    c.call(list_alloc);
    c.local_tee(11);
    c.local_get(10);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(11);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(12);
    // Zero output
    c.i32_const(0);
    c.local_set(13);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(13);
    c.local_get(10);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(12);
    c.local_get(13);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.f64_const(0.0);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(13);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(13);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    // i-p-j order (exact p = 0..k order, non-FMA bit-exact)
    c.i32_const(0);
    c.local_set(13);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(13);
    c.local_get(6);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.i32_const(0);
    c.local_set(14);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(14);
    c.local_get(7);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(4);
    c.local_get(13);
    c.local_get(7);
    c.op(OP_I32_MUL);
    c.local_get(14);
    c.op(OP_I32_ADD);
    c.call(f64_at);
    c.local_set(17);
    c.i32_const(0);
    c.local_set(15);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(15);
    c.local_get(8);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(12);
    c.local_get(13);
    c.local_get(8);
    c.op(OP_I32_MUL);
    c.local_get(15);
    c.op(OP_I32_ADD);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_tee(16);
    c.local_get(16);
    c.load(OP_F64_LOAD, 3, 0);
    c.local_get(17);
    c.local_get(5);
    c.local_get(14);
    c.local_get(8);
    c.op(OP_I32_MUL);
    c.local_get(15);
    c.op(OP_I32_ADD);
    c.call(f64_at);
    c.op(OP_F64_MUL);
    c.op(OP_F64_ADD);
    c.store(OP_F64_STORE, 3, 0);
    c.local_get(15);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(15);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(14);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(14);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(13);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(13);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(9);
    c.if_(TY_I32);
    c.local_get(6);
    c.op(OP_I64_EXTEND_I32_S);
    c.call(shape1);
    c.op(OP_ELSE);
    c.local_get(6);
    c.op(OP_I64_EXTEND_I32_S);
    c.local_get(8);
    c.op(OP_I64_EXTEND_I32_S);
    c.call(shape2);
    c.op(OP_END);
    c.local_get(11);
    c.call(arr_make);
    c.finish_body(&[(15, TY_I32), (1, TY_F64)])
}

fn build_array_equal(shapes_eq: u32, f64_at: u32) -> Vec<u8> {
    // params: 0: a, 1: b -> i32 (bool)
    // locals: 2: da, 3: db, 4: len, 5: i
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 16);
    c.call(shapes_eq);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(2);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(4);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(3);
    c.i32_const(0);
    c.local_set(5);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(5);
    c.local_get(4);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(2);
    c.local_get(5);
    c.call(f64_at);
    c.local_get(3);
    c.local_get(5);
    c.call(f64_at);
    c.op(OP_F64_EQ);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.i32_const(1);
    c.finish_body(&[(4, TY_I32)])
}

fn build_array_close(shapes_eq: u32, f64_at: u32) -> Vec<u8> {
    // params: 0: a, 1: b, 2: tol (f64) -> i32 (bool)
    // locals: 3: da, 4: db, 5: len, 6: i
    let mut c = Code::new();
    c.local_get(2);
    c.local_get(2);
    c.op(OP_F64_NE);
    c.local_get(2);
    c.f64_const(0.0);
    c.op(OP_F64_LT);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 16);
    c.call(shapes_eq);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(3);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(5);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(4);
    c.i32_const(0);
    c.local_set(6);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(6);
    c.local_get(5);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(3);
    c.local_get(6);
    c.call(f64_at);
    c.local_get(4);
    c.local_get(6);
    c.call(f64_at);
    c.op(OP_F64_SUB);
    c.op(OP_F64_ABS);
    c.local_get(2);
    c.op(OP_F64_LE);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(6);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(6);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.i32_const(1);
    c.finish_body(&[(4, TY_I32)])
}

#[allow(clippy::too_many_arguments)]
fn build_text_of_array(
    alloc: u32,
    memcpy: u32,
    concat: u32,
    text_of_int: u32,
    text_of_f64: u32,
    i64_at: u32,
    f64_at: u32,
    t_prefix: i32,
    t_comma: i32,
    t_mid: i32,
    t_end: i32,
    t_nan: i32,
    t_inf: i32,
    t_ninf: i32,
) -> Vec<u8> {
    // param 0: a -> Text (i32)
    // locals: 1: sh, 2: dl, 3: n, 4: i, 5: acc, 6: ft, 7: flen, 8: nt, 9: x (f64)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_set(1);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(2);
    c.i32_const(t_prefix);
    c.local_set(5);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.i32_const(0);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(4);
    c.local_get(3);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(4);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    c.local_get(5);
    c.i32_const(t_comma);
    c.call(concat);
    c.local_set(5);
    c.op(OP_END);
    c.local_get(5);
    c.local_get(1);
    c.local_get(4);
    c.call(i64_at);
    c.call(text_of_int);
    c.call(concat);
    c.local_set(5);
    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(4);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(5);
    c.i32_const(t_mid);
    c.call(concat);
    c.local_set(5);
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.i32_const(0);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(4);
    c.local_get(3);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(4);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    c.local_get(5);
    c.i32_const(t_comma);
    c.call(concat);
    c.local_set(5);
    c.op(OP_END);
    c.local_get(2);
    c.local_get(4);
    c.call(f64_at);
    c.local_tee(9);
    c.local_get(9);
    c.op(OP_F64_NE);
    c.if_(TY_I32);
    c.i32_const(t_nan);
    c.op(OP_ELSE);
    c.local_get(9);
    c.f64_const(f64::INFINITY);
    c.op(OP_F64_EQ);
    c.if_(TY_I32);
    c.i32_const(t_inf);
    c.op(OP_ELSE);
    c.local_get(9);
    c.f64_const(f64::NEG_INFINITY);
    c.op(OP_F64_EQ);
    c.if_(TY_I32);
    c.i32_const(t_ninf);
    c.op(OP_ELSE);
    {
        c.local_get(9);
        c.call(text_of_f64);
        c.local_tee(6);
        c.load(OP_I32_LOAD, 2, 8);
        c.local_set(7);
        // Strip trailing ".0" to match Rust Display `{x}` in `src/array.rs` (`1` instead of `1.0`)
        c.local_get(7);
        c.i32_const(2);
        c.op(OP_I32_GT_S);
        c.if_(TY_VOID);
        c.local_get(6);
        c.local_get(7);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 10); // byte at len - 2
        c.i32_const(b'.' as i32);
        c.op(OP_I32_EQ);
        c.local_get(6);
        c.local_get(7);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 11); // byte at len - 1
        c.i32_const(b'0' as i32);
        c.op(OP_I32_EQ);
        c.op(OP_I32_AND);
        c.if_(TY_VOID);
        {
            c.local_get(7);
            c.i32_const(2);
            c.op(OP_I32_SUB);
            c.local_set(7);
            c.i32_const(12);
            c.local_get(7);
            c.op(OP_I32_ADD);
            c.call(alloc);
            c.local_tee(8);
            c.i32_const(1);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(8);
            c.i32_const(TAG_TEXT);
            c.store(OP_I32_STORE, 2, 4);
            c.local_get(8);
            c.local_get(7);
            c.store(OP_I32_STORE, 2, 8);
            c.local_get(8);
            c.i32_const(12);
            c.op(OP_I32_ADD);
            c.local_get(6);
            c.i32_const(12);
            c.op(OP_I32_ADD);
            c.local_get(7);
            c.call(memcpy);
            c.local_get(8);
            c.local_set(6);
        }
        c.op(OP_END);
        c.op(OP_END);
        c.local_get(6);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.op(OP_END);
    c.local_set(6);
    c.local_get(5);
    c.local_get(6);
    c.call(concat);
    c.local_set(5);
    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(4);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(5);
    c.i32_const(t_end);
    c.call(concat);
    c.finish_body(&[(8, TY_I32), (1, TY_F64)])
}

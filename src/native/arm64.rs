//! An arm64 encoder for the instructions that native loops use. Each method appends one
//! 32-bit instruction word. Branches name a `Label`, and `finish` writes their offsets.

/// A 64-bit general register. Register 31 is `xzr` or `sp`, by instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct X(pub u8);

/// A 64-bit floating-point register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct D(pub u8);

pub const XZR: X = X(31);

/// The load and store forms take an offset of at most `INDEX_LIMIT - 1` 8-byte words.
pub const INDEX_LIMIT: u32 = 4096;
const SP: X = X(31);

/// A branch condition, by its 4-bit code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cond {
    Eq = 0,
    Ne = 1,
    Vs = 6,
    Pl = 5,
    Hi = 8,
    Ge = 10,
    Lt = 11,
    Gt = 12,
    Le = 13,
}

/// A position in the code that branches can name before it is bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Label(usize);

/// How a branch holds its offset.
#[derive(Clone, Copy)]
enum Field {
    /// 26 bits at bit 0: `b`.
    Imm26,
    /// 19 bits at bit 5: `b.cond` and `cbz`.
    Imm19,
}

#[derive(Default)]
pub struct Asm {
    words: Vec<u32>,
    labels: Vec<Option<usize>>,
    fixups: Vec<(usize, Label, Field)>,
}

fn x(r: X) -> u32 {
    debug_assert!(r.0 < 32);
    r.0 as u32
}

fn d(r: D) -> u32 {
    debug_assert!(r.0 < 32);
    r.0 as u32
}

impl Asm {
    pub fn new() -> Asm {
        Asm::default()
    }

    /// The position of the next word.
    pub fn position(&self) -> usize {
        self.words.len()
    }

    fn put(&mut self, word: u32) {
        self.words.push(word);
    }

    pub fn label(&mut self) -> Label {
        self.labels.push(None);
        Label(self.labels.len() - 1)
    }

    /// Binds `l` to the position of the next word.
    pub fn bind(&mut self, l: Label) {
        debug_assert!(self.labels[l.0].is_none(), "a label is bound once");
        self.labels[l.0] = Some(self.words.len());
    }

    /// The words with every branch offset written, or `None` when a branch is too far
    /// for its instruction.
    pub fn finish(mut self) -> Option<Vec<u32>> {
        for &(at, label, field) in &self.fixups {
            let to = self.labels[label.0].expect("every label a branch names is bound");
            let delta = to as i64 - at as i64;
            let (bits, shift) = match field {
                Field::Imm26 => (26, 0),
                Field::Imm19 => (19, 5),
            };
            let limit = 1i64 << (bits - 1);
            if !(-limit..limit).contains(&delta) {
                return None;
            }
            let mask = (1u32 << bits) - 1;
            self.words[at] |= ((delta as u32) & mask) << shift;
        }
        Some(self.words)
    }

    fn branch(&mut self, word: u32, to: Label, field: Field) {
        self.fixups.push((self.words.len(), to, field));
        self.put(word);
    }

    // ---- Loads and stores ----
    //
    // Each takes the offset as a count of 8-byte words, below `INDEX_LIMIT`.

    /// `ldr rt, [rn, #8*index]`.
    pub fn ldr_x(&mut self, rt: X, rn: X, index: u32) {
        assert!(
            index < INDEX_LIMIT,
            "the offset does not fit in the instruction"
        );
        self.put(0xF940_0000 | index << 10 | x(rn) << 5 | x(rt));
    }

    /// `str rt, [rn, #8*index]`.
    pub fn str_x(&mut self, rt: X, rn: X, index: u32) {
        assert!(
            index < INDEX_LIMIT,
            "the offset does not fit in the instruction"
        );
        self.put(0xF900_0000 | index << 10 | x(rn) << 5 | x(rt));
    }

    /// `ldr dt, [rn, #8*index]`.
    pub fn ldr_d(&mut self, dt: D, rn: X, index: u32) {
        assert!(
            index < INDEX_LIMIT,
            "the offset does not fit in the instruction"
        );
        self.put(0xFD40_0000 | index << 10 | x(rn) << 5 | d(dt));
    }

    /// `str dt, [rn, #8*index]`.
    pub fn str_d(&mut self, dt: D, rn: X, index: u32) {
        assert!(
            index < INDEX_LIMIT,
            "the offset does not fit in the instruction"
        );
        self.put(0xFD00_0000 | index << 10 | x(rn) << 5 | d(dt));
    }

    /// `stp r1, r2, [sp, #-16]!`.
    pub fn push_x(&mut self, r1: X, r2: X) {
        self.put(0xA9BF_0000 | x(r2) << 10 | x(SP) << 5 | x(r1));
    }

    /// `ldp r1, r2, [sp], #16`.
    pub fn pop_x(&mut self, r1: X, r2: X) {
        self.put(0xA8C1_0000 | x(r2) << 10 | x(SP) << 5 | x(r1));
    }

    /// `stp d1, d2, [sp, #-16]!`.
    pub fn push_d(&mut self, d1: D, d2: D) {
        self.put(0x6DBF_0000 | d(d2) << 10 | x(SP) << 5 | d(d1));
    }

    /// `ldp d1, d2, [sp], #16`.
    pub fn pop_d(&mut self, d1: D, d2: D) {
        self.put(0x6CC1_0000 | d(d2) << 10 | x(SP) << 5 | d(d1));
    }

    // ---- Moves ----

    /// `movz rd, #imm, lsl #(16*hw)`.
    pub fn movz(&mut self, rd: X, imm: u16, hw: u32) {
        assert!(hw < 4);
        self.put(0xD280_0000 | hw << 21 | (imm as u32) << 5 | x(rd));
    }

    /// `movk rd, #imm, lsl #(16*hw)`.
    pub fn movk(&mut self, rd: X, imm: u16, hw: u32) {
        assert!(hw < 4);
        self.put(0xF280_0000 | hw << 21 | (imm as u32) << 5 | x(rd));
    }

    /// Puts the 64-bit `value` in `rd` with one `movz` and a `movk` for each other
    /// 16-bit part that is not zero.
    pub fn mov_imm(&mut self, rd: X, value: u64) {
        let part = |hw: u32| (value >> (16 * hw)) as u16;
        let first = (0..4).find(|&hw| part(hw) != 0).unwrap_or(0);
        self.movz(rd, part(first), first);
        for hw in first + 1..4 {
            if part(hw) != 0 {
                self.movk(rd, part(hw), hw);
            }
        }
    }

    /// `mov rd, rm`, which is `orr rd, xzr, rm`.
    pub fn mov(&mut self, rd: X, rm: X) {
        self.put(0xAA00_03E0 | x(rm) << 16 | x(rd));
    }

    /// `mov rd, sp`, which is `add rd, sp, #0`.
    pub fn mov_from_sp(&mut self, rd: X) {
        self.put(0x9100_0000 | x(SP) << 5 | x(rd));
    }

    /// `fmov dd, dn`.
    pub fn fmov(&mut self, dd: D, dn: D) {
        self.put(0x1E60_4000 | d(dn) << 5 | d(dd));
    }

    /// `fmov dd, xn`: the bits of `xn` into `dd`.
    pub fn fmov_from_x(&mut self, dd: D, xn: X) {
        self.put(0x9E67_0000 | x(xn) << 5 | d(dd));
    }

    // ---- Integer arithmetic ----

    /// `adds rd, rn, rm`.
    pub fn adds(&mut self, rd: X, rn: X, rm: X) {
        self.put(0xAB00_0000 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `subs rd, rn, rm`.
    pub fn subs(&mut self, rd: X, rn: X, rm: X) {
        self.put(0xEB00_0000 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `subs rd, rn, #imm`.
    pub fn subs_imm(&mut self, rd: X, rn: X, imm: u32) {
        assert!(imm < 4096, "the immediate does not fit in the instruction");
        self.put(0xF100_0000 | imm << 10 | x(rn) << 5 | x(rd));
    }

    /// `cmn rn, #imm`, which is `adds xzr, rn, #imm`.
    pub fn cmn_imm(&mut self, rn: X, imm: u32) {
        assert!(imm < 4096, "the immediate does not fit in the instruction");
        self.put(0xB100_0000 | imm << 10 | x(rn) << 5 | x(XZR));
    }

    /// `cmp rn, rm`, which is `subs xzr, rn, rm`.
    pub fn cmp(&mut self, rn: X, rm: X) {
        self.subs(XZR, rn, rm);
    }

    /// `negs rd, rm`, which is `subs rd, xzr, rm`.
    pub fn negs(&mut self, rd: X, rm: X) {
        self.subs(rd, XZR, rm);
    }

    /// `mul rd, rn, rm`: the low 64 bits of the product.
    pub fn mul(&mut self, rd: X, rn: X, rm: X) {
        self.put(0x9B00_7C00 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `smulh rd, rn, rm`: the high 64 bits of the signed product.
    pub fn smulh(&mut self, rd: X, rn: X, rm: X) {
        self.put(0x9B40_7C00 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `sdiv rd, rn, rm`.
    pub fn sdiv(&mut self, rd: X, rn: X, rm: X) {
        self.put(0x9AC0_0C00 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `msub rd, rn, rm, ra`: `rd = ra - rn * rm`.
    pub fn msub(&mut self, rd: X, rn: X, rm: X, ra: X) {
        self.put(0x9B00_8000 | x(rm) << 16 | x(ra) << 10 | x(rn) << 5 | x(rd));
    }

    /// `asr rd, rn, #shift`, which is `sbfm rd, rn, #shift, #63`.
    pub fn asr(&mut self, rd: X, rn: X, shift: u32) {
        assert!(shift < 64);
        self.put(0x9340_FC00 | shift << 16 | x(rn) << 5 | x(rd));
    }

    // ---- Floating-point arithmetic ----

    pub fn fadd(&mut self, dd: D, dn: D, dm: D) {
        self.put(0x1E60_2800 | d(dm) << 16 | d(dn) << 5 | d(dd));
    }

    pub fn fsub(&mut self, dd: D, dn: D, dm: D) {
        self.put(0x1E60_3800 | d(dm) << 16 | d(dn) << 5 | d(dd));
    }

    pub fn fmul(&mut self, dd: D, dn: D, dm: D) {
        self.put(0x1E60_0800 | d(dm) << 16 | d(dn) << 5 | d(dd));
    }

    pub fn fdiv(&mut self, dd: D, dn: D, dm: D) {
        self.put(0x1E60_1800 | d(dm) << 16 | d(dn) << 5 | d(dd));
    }

    pub fn fneg(&mut self, dd: D, dn: D) {
        self.put(0x1E61_4000 | d(dn) << 5 | d(dd));
    }

    pub fn fcmp(&mut self, dn: D, dm: D) {
        self.put(0x1E60_2000 | d(dm) << 16 | d(dn) << 5);
    }

    // ---- Branches ----

    pub fn b(&mut self, to: Label) {
        self.branch(0x1400_0000, to, Field::Imm26);
    }

    pub fn b_cond(&mut self, cond: Cond, to: Label) {
        self.branch(0x5400_0000 | cond as u32, to, Field::Imm19);
    }

    pub fn cbz(&mut self, rt: X, to: Label) {
        self.branch(0xB400_0000 | x(rt), to, Field::Imm19);
    }

    pub fn cbnz(&mut self, rt: X, to: Label) {
        self.branch(0xB500_0000 | x(rt), to, Field::Imm19);
    }

    /// `br rn`: jumps to the address in `rn`.
    pub fn br(&mut self, rn: X) {
        self.put(0xD61F_0000 | x(rn) << 5);
    }

    /// `blr rn`: calls the function at the address in `rn`.
    pub fn blr(&mut self, rn: X) {
        self.put(0xD63F_0000 | x(rn) << 5);
    }

    pub fn ret(&mut self) {
        self.put(0xD65F_03C0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words that one call to `f` appends.
    fn one(f: impl FnOnce(&mut Asm)) -> Vec<u32> {
        let mut a = Asm::new();
        f(&mut a);
        a.finish().expect("no branch is too far")
    }

    // Every expected word below comes from the system assembler (`clang -c` of the
    // assembly text beside it, then `otool -t`).

    #[test]
    fn loads_and_stores_encode() {
        assert_eq!(one(|a| a.ldr_x(X(3), X(9), 2)), [0xf9400923]); // ldr x3, [x9, #16]
        assert_eq!(one(|a| a.ldr_x(X(28), X(0), 4095)), [0xf97ffc1c]); // ldr x28, [x0, #32760]
        assert_eq!(one(|a| a.str_x(X(3), X(9), 2)), [0xf9000923]); // str x3, [x9, #16]
        assert_eq!(one(|a| a.str_x(X(28), X(0), 4095)), [0xf93ffc1c]); // str x28, [x0, #32760]
        assert_eq!(one(|a| a.ldr_d(D(2), X(9), 2)), [0xfd400922]); // ldr d2, [x9, #16]
        assert_eq!(one(|a| a.ldr_d(D(31), X(0), 4095)), [0xfd7ffc1f]); // ldr d31, [x0, #32760]
        assert_eq!(one(|a| a.str_d(D(2), X(9), 2)), [0xfd000922]); // str d2, [x9, #16]
        assert_eq!(one(|a| a.str_d(D(31), X(0), 4095)), [0xfd3ffc1f]); // str d31, [x0, #32760]
    }

    #[test]
    fn moves_encode() {
        assert_eq!(one(|a| a.movz(X(5), 0, 0)), [0xd2800005]); // movz x5, #0
        assert_eq!(one(|a| a.movz(X(5), 0xabcd, 1)), [0xd2b579a5]); // movz x5, #0xabcd, lsl #16
        assert_eq!(one(|a| a.movz(X(28), 0xffff, 3)), [0xd2fffffc]); // movz x28, #0xffff, lsl #48
        assert_eq!(one(|a| a.movk(X(5), 0x1234, 0)), [0xf2824685]); // movk x5, #0x1234
        assert_eq!(one(|a| a.movk(X(5), 0x8000, 3)), [0xf2f00005]); // movk x5, #0x8000, lsl #48
        assert_eq!(one(|a| a.movk(X(28), 0xffff, 2)), [0xf2dffffc]); // movk x28, #0xffff, lsl #32
        assert_eq!(one(|a| a.fmov_from_x(D(3), X(12))), [0x9e670183]); // fmov d3, x12
        assert_eq!(one(|a| a.fmov_from_x(D(31), X(28))), [0x9e67039f]); // fmov d31, x28
        assert_eq!(one(|a| a.mov(X(9), X(0))), [0xaa0003e9]); // mov x9, x0
        assert_eq!(one(|a| a.mov(X(28), X(1))), [0xaa0103fc]); // mov x28, x1
        assert_eq!(one(|a| a.fmov(D(8), D(2))), [0x1e604048]); // fmov d8, d2
        assert_eq!(one(|a| a.fmov(D(15), D(31))), [0x1e6043ef]); // fmov d15, d31
    }

    #[test]
    fn pairs_encode() {
        assert_eq!(one(|a| a.push_x(X(19), X(20))), [0xa9bf53f3]); // stp x19, x20, [sp, #-16]!
        assert_eq!(one(|a| a.pop_x(X(19), X(20))), [0xa8c153f3]); // ldp x19, x20, [sp], #16
        assert_eq!(one(|a| a.push_x(X(29), X(30))), [0xa9bf7bfd]); // stp x29, x30, [sp, #-16]!
        assert_eq!(one(|a| a.pop_x(X(29), X(30))), [0xa8c17bfd]); // ldp x29, x30, [sp], #16
        assert_eq!(one(|a| a.push_d(D(8), D(9))), [0x6dbf27e8]); // stp d8, d9, [sp, #-16]!
        assert_eq!(one(|a| a.pop_d(D(8), D(9))), [0x6cc127e8]); // ldp d8, d9, [sp], #16
        assert_eq!(one(|a| a.push_d(D(14), D(15))), [0x6dbf3fee]); // stp d14, d15, [sp, #-16]!
        assert_eq!(one(|a| a.pop_d(D(14), D(15))), [0x6cc13fee]); // ldp d14, d15, [sp], #16
    }

    #[test]
    fn a_constant_takes_one_movz_and_a_movk_per_other_part() {
        assert_eq!(one(|a| a.mov_imm(X(5), 0)), [0xd2800005]); // movz x5, #0
        // movz x5, #0xabcd, lsl #16
        assert_eq!(one(|a| a.mov_imm(X(5), 0xabcd_0000)), [0xd2b579a5]);
        // movz x5, #0x1234; movk x5, #0x8000, lsl #48
        assert_eq!(
            one(|a| a.mov_imm(X(5), 0x8000_0000_0000_1234)),
            [0xd2824685, 0xf2f00005]
        );
    }

    #[test]
    fn integer_arithmetic_encodes() {
        assert_eq!(one(|a| a.adds(X(11), X(9), X(10))), [0xab0a012b]); // adds x11, x9, x10
        assert_eq!(one(|a| a.adds(X(0), X(28), X(1))), [0xab010380]); // adds x0, x28, x1
        assert_eq!(one(|a| a.subs(X(11), X(9), X(10))), [0xeb0a012b]); // subs x11, x9, x10
        assert_eq!(one(|a| a.subs_imm(X(10), X(10), 1)), [0xf100054a]); // subs x10, x10, #1
        assert_eq!(one(|a| a.subs_imm(X(0), X(28), 4095)), [0xf13fff80]); // subs x0, x28, #4095
        assert_eq!(one(|a| a.cmn_imm(X(10), 1)), [0xb100055f]); // cmn x10, #1
        assert_eq!(one(|a| a.cmp(X(12), X(13))), [0xeb0d019f]); // cmp x12, x13
        assert_eq!(one(|a| a.negs(X(11), X(9))), [0xeb0903eb]); // negs x11, x9
        assert_eq!(one(|a| a.negs(XZR, X(9))), [0xeb0903ff]); // negs xzr, x9
        assert_eq!(one(|a| a.mul(X(11), X(9), X(10))), [0x9b0a7d2b]); // mul x11, x9, x10
        assert_eq!(one(|a| a.smulh(X(12), X(9), X(10))), [0x9b4a7d2c]); // smulh x12, x9, x10
        assert_eq!(one(|a| a.sdiv(X(11), X(9), X(10))), [0x9aca0d2b]); // sdiv x11, x9, x10
        // msub x11, x11, x10, x9
        assert_eq!(one(|a| a.msub(X(11), X(11), X(10), X(9))), [0x9b0aa56b]);
        assert_eq!(one(|a| a.asr(X(13), X(11), 63)), [0x937ffd6d]); // asr x13, x11, #63
        assert_eq!(one(|a| a.asr(X(1), X(28), 1)), [0x9341ff81]); // asr x1, x28, #1
    }

    #[test]
    fn floating_point_arithmetic_encodes() {
        assert_eq!(one(|a| a.fadd(D(2), D(0), D(1))), [0x1e612802]); // fadd d2, d0, d1
        assert_eq!(one(|a| a.fsub(D(2), D(0), D(1))), [0x1e613802]); // fsub d2, d0, d1
        assert_eq!(one(|a| a.fmul(D(2), D(0), D(1))), [0x1e610802]); // fmul d2, d0, d1
        assert_eq!(one(|a| a.fdiv(D(2), D(0), D(1))), [0x1e611802]); // fdiv d2, d0, d1
        assert_eq!(one(|a| a.fadd(D(31), D(8), D(15))), [0x1e6f291f]); // fadd d31, d8, d15
        assert_eq!(one(|a| a.fneg(D(2), D(0))), [0x1e614002]); // fneg d2, d0
        assert_eq!(one(|a| a.fcmp(D(0), D(1))), [0x1e612000]); // fcmp d0, d1
        assert_eq!(one(|a| a.fcmp(D(15), D(31))), [0x1e7f21e0]); // fcmp d15, d31
        assert_eq!(one(|a| a.ret()), [0xd65f03c0]); // ret
    }

    /// The same code as this assembly, whose words the assembler gave:
    ///
    /// ```text
    /// back:
    ///   b fwd
    ///   b back
    ///   b.eq fwd
    ///   b.ne back
    ///   b.vs fwd
    ///   b.ge fwd
    ///   b.lt fwd
    ///   b.gt fwd
    ///   b.le fwd
    ///   b.pl fwd
    ///   b.hi fwd
    ///   cbz x10, fwd
    ///   cbz x3, back
    /// fwd:
    ///   ret
    /// ```
    #[test]
    fn branches_encode_forward_and_backward() {
        let mut a = Asm::new();
        let back = a.label();
        let fwd = a.label();
        a.bind(back);
        a.b(fwd);
        a.b(back);
        a.b_cond(Cond::Eq, fwd);
        a.b_cond(Cond::Ne, back);
        for cond in [
            Cond::Vs,
            Cond::Ge,
            Cond::Lt,
            Cond::Gt,
            Cond::Le,
            Cond::Pl,
            Cond::Hi,
        ] {
            a.b_cond(cond, fwd);
        }
        a.cbz(X(10), fwd);
        a.cbz(X(3), back);
        a.bind(fwd);
        a.ret();
        assert_eq!(
            a.finish().unwrap(),
            [
                0x1400000d, 0x17ffffff, 0x54000160, 0x54ffffa1, 0x54000126, 0x5400010a, 0x540000eb,
                0x540000cc, 0x540000ad, 0x54000085, 0x54000068, 0xb400004a, 0xb4fffe83, 0xd65f03c0,
            ]
        );
    }

    /// The forms that code for whole functions uses, as this assembly, whose words the
    /// assembler gave:
    ///
    /// ```text
    /// back:
    ///   blr x16
    ///   blr x9
    ///   br x1
    ///   br x17
    ///   cbnz x0, fwd
    ///   cbnz x0, back
    ///   cbnz x13, fwd
    ///   mov x29, sp
    ///   mov x0, x19
    ///   ldr x16, [x20, #8]
    ///   ldr x17, [x20, #200]
    /// fwd:
    ///   ret
    /// ```
    #[test]
    fn calls_indirect_jumps_and_cbnz_encode() {
        let mut a = Asm::new();
        let back = a.label();
        let fwd = a.label();
        a.bind(back);
        a.blr(X(16));
        a.blr(X(9));
        a.br(X(1));
        a.br(X(17));
        a.cbnz(X(0), fwd);
        a.cbnz(X(0), back);
        a.cbnz(X(13), fwd);
        a.mov_from_sp(X(29));
        a.mov(X(0), X(19));
        a.ldr_x(X(16), X(20), 1);
        a.ldr_x(X(17), X(20), 25);
        a.bind(fwd);
        a.ret();
        assert_eq!(
            a.finish().unwrap(),
            [
                0xd63f0200, 0xd63f0120, 0xd61f0020, 0xd61f0220, 0xb50000e0, 0xb5ffff60, 0xb50000ad,
                0x910003fd, 0xaa1303e0, 0xf9400690, 0xf9406691, 0xd65f03c0,
            ]
        );
    }

    #[test]
    fn a_branch_that_is_too_far_fails_to_finish() {
        let mut a = Asm::new();
        let far = a.label();
        a.cbz(X(0), far);
        for _ in 0..(1 << 18) {
            a.ret();
        }
        a.bind(far);
        a.ret();
        assert!(a.finish().is_none());
    }
}

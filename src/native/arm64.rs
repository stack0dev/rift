//! An arm64 encoder for the instructions that typed code uses. Each method appends one
//! 32-bit instruction word. Branches name a `Label`, and `finish` writes their offsets.

/// A 64-bit general register. Register 31 is `xzr` or `sp`, by instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct X(pub u8);

/// A 64-bit floating-point register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct D(pub u8);

pub const XZR: X = X(31);
/// The stack pointer, in the forms whose register 31 is `sp`: loads and stores, `add`
/// and `sub` with an immediate, and the pair forms.
pub const SP: X = X(31);

/// The load and store forms take an offset of at most `INDEX_LIMIT - 1` 8-byte words.
pub const INDEX_LIMIT: u32 = 4096;

/// A branch condition, by its 4-bit code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cond {
    Eq = 0,
    Ne = 1,
    /// Carry set: unsigned higher or same after `cmp`, and an unsigned carry out of
    /// `adds`.
    Hs = 2,
    /// Carry clear: unsigned lower after `cmp`, and a borrow out of `subs`.
    Lo = 3,
    Mi = 4,
    Pl = 5,
    Vs = 6,
    Vc = 7,
    Hi = 8,
    Ls = 9,
    Ge = 10,
    Lt = 11,
    Gt = 12,
    Le = 13,
}

impl Cond {
    /// The condition that holds exactly when `self` does not, for every state of the
    /// flags: the code with its low bit flipped.
    pub fn inverse(self) -> Cond {
        match self {
            Cond::Eq => Cond::Ne,
            Cond::Ne => Cond::Eq,
            Cond::Hs => Cond::Lo,
            Cond::Lo => Cond::Hs,
            Cond::Mi => Cond::Pl,
            Cond::Pl => Cond::Mi,
            Cond::Vs => Cond::Vc,
            Cond::Vc => Cond::Vs,
            Cond::Hi => Cond::Ls,
            Cond::Ls => Cond::Hi,
            Cond::Ge => Cond::Lt,
            Cond::Lt => Cond::Ge,
            Cond::Gt => Cond::Le,
            Cond::Le => Cond::Gt,
        }
    }
}

/// The immediate of `add`, `sub`, `cmp`, and `cmn`: a number below 4,096, or a multiple
/// of 4,096 below 4,096 times 4,096.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Imm12 {
    bits: u32,
    shifted: bool,
}

impl Imm12 {
    /// The immediate that is `value`, when there is one.
    pub fn of(value: u64) -> Option<Imm12> {
        if value < 4096 {
            Some(Imm12 {
                bits: value as u32,
                shifted: false,
            })
        } else if value & 0xfff == 0 && value < 1 << 24 {
            Some(Imm12 {
                bits: (value >> 12) as u32,
                shifted: true,
            })
        } else {
            None
        }
    }

    /// The `sh` and `imm12` fields of the instruction.
    fn field(self) -> u32 {
        (self.shifted as u32) << 22 | self.bits << 10
    }
}

/// How `cmp_extended` widens the low bits of its second register to 64 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extend {
    /// The low 8 bits, with zeros above.
    Uxtb = 0b000,
    /// The low 32 bits, with zeros above.
    Uxtw = 0b010,
    /// The low 32 bits, with copies of bit 31 above.
    Sxtw = 0b110,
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
    /// The general registers known to hold a word of the frame (plan 102): each with the
    /// index of the 8-byte word at `sp + 8 * index` that `ldr_x` loaded into it, while
    /// nothing written since can have changed the register, that word, or `sp`
    /// (`keeps`), and no label was bound. At most `MOST_LOADED`.
    loaded: Vec<(u8, u32)>,
    /// How many of `labels`, the first, are the labels of every part (`Asm::part`).
    shared: usize,
}

/// The code of one part of a batch, for `join`.
pub struct Part {
    pub words: Vec<u32>,
    /// Where the part binds each label that the parts share.
    shared: Vec<Option<usize>>,
    /// The branches to the labels it does not bind.
    open: Vec<(usize, Label, Field)>,
}

/// The words of `parts` one after the other, with the offset of each branch from one to
/// another written, or `None` when one is too far for its instruction. The parts have the
/// same shared labels.
pub fn join(mut parts: Vec<Part>) -> Option<Vec<u32>> {
    if parts.len() == 1 && parts[0].open.is_empty() {
        return parts.pop().map(|p| p.words);
    }
    let mut bound: Vec<Option<usize>> = vec![None; parts.first()?.shared.len()];
    let mut words = Vec::with_capacity(parts.iter().map(|p| p.words.len()).sum());
    for p in &parts {
        for (all, own) in bound.iter_mut().zip(&p.shared) {
            if let Some(at) = own {
                debug_assert!(all.is_none(), "one part binds a label");
                *all = Some(words.len() + at);
            }
        }
        words.extend_from_slice(&p.words);
    }
    let mut start = 0;
    for p in parts {
        for (at, label, field) in p.open {
            let to = bound[label.0].expect("every label a branch names is bound");
            aim(&mut words[start + at], start + at, to, field)?;
        }
        start += p.words.len();
    }
    Some(words)
}

/// Writes into the branch `word`, at position `at`, its offset to position `to`. `None`
/// when that is too far for the instruction.
fn aim(word: &mut u32, at: usize, to: usize, field: Field) -> Option<()> {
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
    *word |= ((delta as u32) & mask) << shift;
    Some(())
}

/// The most registers `Asm::loaded` follows. The oldest is forgotten first.
const MOST_LOADED: usize = 4;

/// Whether the instruction `w` leaves general register `r`, the 8-byte word at
/// `sp + 8 * index`, and `sp` as they are, and runs on to the next word or branches to a
/// label. The answer is read from the word, by the encoding tables of the Arm
/// architecture, not from which method of `Asm` wrote it, and it is `false` for every
/// word this function does not know. So an instruction added to `Asm` ends what is
/// known unless it is of a kind listed here, and the test
/// `every_instruction_that_writes_a_register_ends_what_is_known_of_it` writes each
/// method's instruction over a known register.
///
/// What it knows, by the top-level groups of the A64 encodings (bits 28 to 25):
///
/// - Data processing with an immediate (`100x`: add, subtract, logical, move wide,
///   bitfield, extract) and with registers (`x101`: add, subtract, logical, multiply,
///   divide, shift, conditional select) write the register in bits 0 to 4 and nothing
///   else. Register 31 there is `sp` for some of them; it is the zero register, so that
///   nothing is written, only in an add or subtract that sets the flags (`cmp`, `cmn`).
/// - Scalar floating-point instructions (`x111` with bits 30, 29, 28 to 24, and 21 as
///   `0`, `0`, `11110`, `1`) write floating-point registers and flags, but for the
///   conversions between a floating-point and a general register (bits 15 to 10 zero),
///   which are taken to write the general register in bits 0 to 4.
/// - Loads and stores (`x1x0`) with an unsigned offset or a register offset: a load
///   writes the register in bits 0 to 4, when that is a general register; a store with
///   `sp` as its base of 8 bytes changes the word at its offset; a store through any
///   other base is taken to change the word, since the base may hold an address in the
///   frame. Every other load and store, the pairs, the forms that write their base back,
///   and the atomic ones among them, is not known.
/// - Of the branches (`101x`), `b`, `b.cond`, `cbz`, and `cbnz` go to a label or on, and
///   write nothing. A call, a `ret`, and a `br` are not known: a callee may change every
///   scratch register.
fn keeps(w: u32, r: u8, index: u32) -> bool {
    let rd = (w & 31) as u8;
    let rn = (w >> 5 & 31) as u8;
    let sets_flags = w >> 29 & 1 == 1;
    if w >> 26 & 7 == 0b100 {
        let add_or_sub = w & 0x1F80_0000 == 0x1100_0000;
        return rd != r && (rd != 31 || add_or_sub && sets_flags);
    }
    if w >> 25 & 7 == 0b101 {
        let add_or_sub = w & 0x1F00_0000 == 0x0B00_0000;
        return rd != r && (rd != 31 || add_or_sub && sets_flags);
    }
    if w >> 25 & 7 == 0b111 {
        let scalar = w & 0x7F20_0000 == 0x1E20_0000;
        let converts = w >> 10 & 0x3F == 0;
        return scalar && (!converts || rd != r);
    }
    if w >> 25 & 5 == 0b100 {
        let unsigned_offset = w & 0x3B00_0000 == 0x3900_0000;
        let register_offset = w & 0x3B20_0C00 == 0x3820_0800;
        let float = w >> 26 & 1 == 1;
        let load = w >> 22 & 3 == 1;
        let store = w >> 22 & 3 == 0;
        if (unsigned_offset || register_offset) && load {
            return float || rd != r;
        }
        let eight_bytes = w >> 30 == 3;
        return unsigned_offset && store && rn == 31 && eight_bytes && w >> 10 & 0xFFF != index;
    }
    let b = w & 0xFC00_0000 == 0x1400_0000;
    let b_cond = w & 0xFF00_0010 == 0x5400_0000;
    let cbz = w & 0x7E00_0000 == 0x3400_0000;
    b || b_cond || cbz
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
    #[cfg(test)]
    pub fn new() -> Asm {
        Asm::default()
    }

    /// An assembler with room for `words` words before its buffer grows.
    pub fn with_capacity(words: usize) -> Asm {
        Asm {
            words: Vec::with_capacity(words),
            ..Asm::default()
        }
    }

    /// The position of the next word.
    pub fn position(&self) -> usize {
        self.words.len()
    }

    fn put(&mut self, word: u32) {
        self.words.push(word);
        if !self.loaded.is_empty() {
            self.loaded.retain(|&(r, index)| keeps(word, r, index));
        }
    }

    /// Whether `r` holds the 8-byte word at `sp + 8 * index` here: `ldr_x` loaded it
    /// there, and no instruction written since can have changed `r`, that word, or `sp`,
    /// and no label was bound since, so every path to here ran that load (`keeps`). A
    /// load of the same word into `r` here would change nothing.
    pub fn holds(&self, r: X, index: u32) -> bool {
        self.loaded.contains(&(r.0, index))
    }

    pub fn label(&mut self) -> Label {
        self.labels.push(None);
        Label(self.labels.len() - 1)
    }

    /// Binds `l` to the position of the next word.
    pub fn bind(&mut self, l: Label) {
        debug_assert!(self.labels[l.0].is_none(), "a label is bound once");
        self.labels[l.0] = Some(self.words.len());
        // Another path joins here, with other words in the registers.
        self.loaded.clear();
    }

    /// The words with every branch offset written, or `None` when a branch is too far
    /// for its instruction.
    pub fn finish(self) -> Option<Vec<u32>> {
        join(vec![self.finish_part()?])
    }

    /// An assembler for one part of a batch that `join` puts together, with room for
    /// `words` words. It begins with the labels of `self`, each to bind in one part and to
    /// name in any.
    pub fn part(&self, words: usize) -> Asm {
        let mut a = Asm::with_capacity(words);
        a.labels = vec![None; self.labels.len()];
        a.shared = self.labels.len();
        a
    }

    /// The words of a part with the offset of each branch to a label it binds written, or
    /// `None` when one is too far for its instruction.
    pub fn finish_part(mut self) -> Option<Part> {
        let mut open = Vec::new();
        for (at, label, field) in self.fixups {
            match self.labels[label.0] {
                Some(to) => aim(&mut self.words[at], at, to, field)?,
                None => {
                    assert!(label.0 < self.shared, "every label a branch names is bound");
                    open.push((at, label, field));
                }
            }
        }
        self.labels.truncate(self.shared);
        Some(Part {
            words: self.words,
            shared: self.labels,
            open,
        })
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
        // `put` ended what was known of `rt`. `sp` is never loaded into: register 31 of
        // a load is the zero register.
        if rn == SP && rt != XZR {
            if self.loaded.len() == MOST_LOADED {
                self.loaded.remove(0);
            }
            self.loaded.push((rt.0, index));
        }
    }

    /// `str rt, [rn, #8*index]`.
    pub fn str_x(&mut self, rt: X, rn: X, index: u32) {
        assert!(
            index < INDEX_LIMIT,
            "the offset does not fit in the instruction"
        );
        self.put(0xF900_0000 | index << 10 | x(rn) << 5 | x(rt));
    }

    /// `ldur rt, [rn, #offset]`: the 64-bit word at `rn + offset`, an offset in bytes
    /// from -256 to 255, which may be negative.
    pub fn ldur_x(&mut self, rt: X, rn: X, offset: i32) {
        assert!((-256..256).contains(&offset), "the offset fits in 9 bits");
        self.put(0xF840_0000 | (offset as u32 & 0x1FF) << 12 | x(rn) << 5 | x(rt));
    }

    /// `stur rt, [rn, #offset]`, as `ldur_x`.
    pub fn stur_x(&mut self, rt: X, rn: X, offset: i32) {
        assert!((-256..256).contains(&offset), "the offset fits in 9 bits");
        self.put(0xF800_0000 | (offset as u32 & 0x1FF) << 12 | x(rn) << 5 | x(rt));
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

    /// `ldrb wt, [rn, #offset]`: the byte at `rn + offset`, zero-extended into `rt`. The
    /// offset is in bytes, below `INDEX_LIMIT`.
    pub fn ldrb(&mut self, rt: X, rn: X, offset: u32) {
        assert!(
            offset < INDEX_LIMIT,
            "the offset does not fit in the instruction"
        );
        self.put(0x3940_0000 | offset << 10 | x(rn) << 5 | x(rt));
    }

    /// `ldrh wt, [rn, #offset]`: the 16 bits at `rn + offset`, zero-extended into `rt`.
    /// The offset is in bytes, even, and below `2 * INDEX_LIMIT`.
    pub fn ldrh(&mut self, rt: X, rn: X, offset: u32) {
        assert!(
            offset.is_multiple_of(2) && offset / 2 < INDEX_LIMIT,
            "the offset does not fit in the instruction"
        );
        self.put(0x7940_0000 | (offset / 2) << 10 | x(rn) << 5 | x(rt));
    }

    /// `ldr rt, [rn, rm, lsl #3]`: the 64-bit word at `rn + 8 * rm`.
    pub fn ldr_x_scaled(&mut self, rt: X, rn: X, rm: X) {
        self.put(0xF860_7800 | x(rm) << 16 | x(rn) << 5 | x(rt));
    }

    /// `str rt, [rn, rm, lsl #3]`.
    pub fn str_x_scaled(&mut self, rt: X, rn: X, rm: X) {
        self.put(0xF820_7800 | x(rm) << 16 | x(rn) << 5 | x(rt));
    }

    /// `ldr dt, [rn, rm, lsl #3]`.
    pub fn ldr_d_scaled(&mut self, dt: D, rn: X, rm: X) {
        self.put(0xFC60_7800 | x(rm) << 16 | x(rn) << 5 | d(dt));
    }

    /// `str dt, [rn, rm, lsl #3]`.
    pub fn str_d_scaled(&mut self, dt: D, rn: X, rm: X) {
        self.put(0xFC20_7800 | x(rm) << 16 | x(rn) << 5 | d(dt));
    }

    /// `ldrb wt, [rn, rm]`: the byte at `rn + rm`, zero-extended into `rt`.
    pub fn ldrb_indexed(&mut self, rt: X, rn: X, rm: X) {
        self.put(0x3860_6800 | x(rm) << 16 | x(rn) << 5 | x(rt));
    }

    /// `ldrh wt, [rn, rm]`: the 16-bit halfword at `rn + rm`, zero-extended into `rt`.
    pub fn ldrh_indexed(&mut self, rt: X, rn: X, rm: X) {
        self.put(0x7860_6800 | x(rm) << 16 | x(rn) << 5 | x(rt));
    }

    /// `ldr wt, [rn, rm]`: the 32-bit word at `rn + rm`, zero-extended into `rt`.
    pub fn ldr_w_indexed(&mut self, rt: X, rn: X, rm: X) {
        self.put(0xB860_6800 | x(rm) << 16 | x(rn) << 5 | x(rt));
    }

    /// `ldr xt, [rn, rm]`: the 64-bit word at `rn + rm`.
    pub fn ldr_x_indexed(&mut self, rt: X, rn: X, rm: X) {
        self.put(0xF860_6800 | x(rm) << 16 | x(rn) << 5 | x(rt));
    }

    /// `strb wt, [rn, rm]`: the low byte of `rt` at `rn + rm`.
    pub fn strb_indexed(&mut self, rt: X, rn: X, rm: X) {
        self.put(0x3820_6800 | x(rm) << 16 | x(rn) << 5 | x(rt));
    }

    // ---- Atomics ----
    //
    // The arm64 macOS target has the `lse` atomics (`ldadd`), as every Apple arm64 CPU
    // does; Rust compiles `fetch_add` there to `ldadd` too.

    /// `ldadd rs, rt, [rn]`: adds `rs` to the 64-bit word at `rn` atomically, with no
    /// ordering, and puts the old word in `rt`.
    pub fn ldadd(&mut self, rs: X, rt: X, rn: X) {
        self.put(0xF820_0000 | x(rs) << 16 | x(rn) << 5 | x(rt));
    }

    /// `ldxr rt, [rn]`: loads the 64-bit word at `rn` and marks it for `stlxr`.
    pub fn ldxr(&mut self, rt: X, rn: X) {
        self.put(0xC85F_7C00 | x(rn) << 5 | x(rt));
    }

    /// `stlxr ws, rt, [rn]`: stores `rt` at `rn` with release ordering if nothing wrote
    /// the word since the `ldxr` that marked it, and puts 0 in `ws` if it stored, else 1.
    pub fn stlxr(&mut self, ws: X, rt: X, rn: X) {
        debug_assert!(
            ws != rt && ws != rn,
            "the status register differs from the others"
        );
        self.put(0xC800_FC00 | x(ws) << 16 | x(rn) << 5 | x(rt));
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

    /// Puts `address` in `rd` in three words, whatever its parts are, so the length of
    /// the code does not depend on where the allocator put a value. An address with a bit
    /// at 48 or above takes a fourth word.
    pub fn mov_address(&mut self, rd: X, address: u64) {
        let part = |hw: u32| (address >> (16 * hw)) as u16;
        self.movz(rd, part(0), 0);
        self.movk(rd, part(1), 1);
        self.movk(rd, part(2), 2);
        if part(3) != 0 {
            self.movk(rd, part(3), 3);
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

    /// `fmov xd, dn`: the bits of `dn` into `xd`.
    pub fn fmov_to_x(&mut self, xd: X, dn: D) {
        self.put(0x9E66_0000 | d(dn) << 5 | x(xd));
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

    /// `cmp rn, #imm`, which is `subs xzr, rn, #imm`.
    pub fn cmp_imm(&mut self, rn: X, imm: u32) {
        self.subs_imm(XZR, rn, imm);
    }

    /// `cmn rn, #imm`, which is `adds xzr, rn, #imm`.
    pub fn cmn_imm(&mut self, rn: X, imm: u32) {
        assert!(imm < 4096, "the immediate does not fit in the instruction");
        self.put(0xB100_0000 | imm << 10 | x(rn) << 5 | x(XZR));
    }

    /// `adds rd, rn, #imm`.
    pub fn adds_imm12(&mut self, rd: X, rn: X, imm: Imm12) {
        self.put(0xB100_0000 | imm.field() | x(rn) << 5 | x(rd));
    }

    /// `subs rd, rn, #imm`.
    pub fn subs_imm12(&mut self, rd: X, rn: X, imm: Imm12) {
        self.put(0xF100_0000 | imm.field() | x(rn) << 5 | x(rd));
    }

    /// `add wd, wn, #imm`: the low 32 bits of the sum, with zeros above.
    pub fn add_w_imm12(&mut self, rd: X, rn: X, imm: Imm12) {
        self.put(0x1100_0000 | imm.field() | x(rn) << 5 | x(rd));
    }

    /// `sub wd, wn, #imm`: the low 32 bits of the difference, with zeros above.
    pub fn sub_w_imm12(&mut self, rd: X, rn: X, imm: Imm12) {
        self.put(0x5100_0000 | imm.field() | x(rn) << 5 | x(rd));
    }

    /// `cmp rn, #imm`, which is `subs xzr, rn, #imm`.
    pub fn cmp_imm12(&mut self, rn: X, imm: Imm12) {
        self.subs_imm12(XZR, rn, imm);
    }

    /// `cmn rn, #imm`, which is `adds xzr, rn, #imm`: the flags of `cmp rn, #-imm` when
    /// `imm` is not zero.
    pub fn cmn_imm12(&mut self, rn: X, imm: Imm12) {
        self.adds_imm12(XZR, rn, imm);
    }

    /// `cmp rn, rm, asr #shift`, which is `subs xzr, rn, rm, asr #shift`.
    pub fn cmp_asr(&mut self, rn: X, rm: X, shift: u32) {
        assert!(shift < 64);
        self.put(0xEB80_0000 | x(rm) << 16 | shift << 10 | x(rn) << 5 | x(XZR));
    }

    /// `cmp rn, rm`, which is `subs xzr, rn, rm`.
    pub fn cmp(&mut self, rn: X, rm: X) {
        self.subs(XZR, rn, rm);
    }

    /// `cmp xn, wm, <extend>`: compares `rn` with the low bits of `rm` widened by
    /// `extend`, which is `subs xzr, xn, wm, <extend>`. Register 31 is `sp` as `rn`.
    pub fn cmp_extended(&mut self, rn: X, rm: X, extend: Extend) {
        self.put(0xEB20_0000 | x(rm) << 16 | (extend as u32) << 13 | x(rn) << 5 | x(XZR));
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

    /// `umulh rd, rn, rm`: the high 64 bits of the unsigned product.
    pub fn umulh(&mut self, rd: X, rn: X, rm: X) {
        self.put(0x9BC0_7C00 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `udiv rd, rn, rm`: the unsigned quotient.
    pub fn udiv(&mut self, rd: X, rn: X, rm: X) {
        self.put(0x9AC0_0800 | x(rm) << 16 | x(rn) << 5 | x(rd));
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

    /// `add rd, rn, #imm`. Register 31 is `sp` in both places.
    pub fn add_imm(&mut self, rd: X, rn: X, imm: u32) {
        assert!(imm < 4096, "the immediate does not fit in the instruction");
        self.put(0x9100_0000 | imm << 10 | x(rn) << 5 | x(rd));
    }

    /// `add rd, rn, #imm, lsl #12`: adds `imm * 4096`.
    pub fn add_imm_lsl12(&mut self, rd: X, rn: X, imm: u32) {
        assert!(imm < 4096, "the immediate does not fit in the instruction");
        self.put(0x9140_0000 | imm << 10 | x(rn) << 5 | x(rd));
    }

    /// `sub rd, rn, #imm`. Register 31 is `sp` in both places.
    pub fn sub_imm(&mut self, rd: X, rn: X, imm: u32) {
        assert!(imm < 4096, "the immediate does not fit in the instruction");
        self.put(0xD100_0000 | imm << 10 | x(rn) << 5 | x(rd));
    }

    /// `sub rd, rn, #imm, lsl #12`: subtracts `imm * 4096`.
    pub fn sub_imm_lsl12(&mut self, rd: X, rn: X, imm: u32) {
        assert!(imm < 4096, "the immediate does not fit in the instruction");
        self.put(0xD140_0000 | imm << 10 | x(rn) << 5 | x(rd));
    }

    /// `mov sp, rn`, which is `add sp, rn, #0`.
    pub fn mov_to_sp(&mut self, rn: X) {
        self.add_imm(SP, rn, 0);
    }

    /// `cset rd, cond`, which is `csinc rd, xzr, xzr, !cond`: 1 when `cond` holds, else 0.
    pub fn cset(&mut self, rd: X, cond: Cond) {
        let inverse = cond as u32 ^ 1;
        self.put(0x9A9F_07E0 | inverse << 12 | x(rd));
    }

    /// Select rn when the condition holds and rm otherwise.
    pub fn csel(&mut self, rd: X, rn: X, rm: X, cond: Cond) {
        self.put(0x9A80_0000 | x(rm) << 16 | (cond as u32) << 12 | x(rn) << 5 | x(rd));
    }

    /// `orr rd, rn, rm, lsl #shift`.
    pub fn orr_lsl(&mut self, rd: X, rn: X, rm: X, shift: u32) {
        assert!(shift < 64);
        self.put(0xAA00_0000 | x(rm) << 16 | shift << 10 | x(rn) << 5 | x(rd));
    }

    /// `add rd, rn, rm, lsl #shift`. Register 31 is `xzr`, not `sp`.
    pub fn add_lsl(&mut self, rd: X, rn: X, rm: X, shift: u32) {
        assert!(shift < 64);
        self.put(0x8B00_0000 | x(rm) << 16 | shift << 10 | x(rn) << 5 | x(rd));
    }

    /// `and wd, wn, #mask`, which writes zero to the upper 32 bits of `xd`, for the 32-bit
    /// logical immediate whose fields are `immr` and `imms` (`N` is 0): `imms` gives
    /// the size of the element and its run of ones, `immr` the rotation to the right.
    pub fn and_w_mask(&mut self, rd: X, rn: X, immr: u32, imms: u32) {
        assert!(immr < 32 && imms < 32 && imms != 31);
        self.put(0x1200_0000 | immr << 16 | imms << 10 | x(rn) << 5 | x(rd));
    }

    /// `and rd, rn, #mask` for the mask of the low `bits` bits, from 1 to 63: the 64-bit
    /// logical immediate with no rotation and a run of `bits` ones.
    pub fn and_low(&mut self, rd: X, rn: X, bits: u32) {
        assert!((1..64).contains(&bits));
        self.put(0x9240_0000 | (bits - 1) << 10 | x(rn) << 5 | x(rd));
    }

    /// `eor rd, rn, #1`.
    pub fn eor_one(&mut self, rd: X, rn: X) {
        self.put(0xD240_0000 | x(rn) << 5 | x(rd));
    }

    /// `and rd, rn, rm`.
    pub fn and(&mut self, rd: X, rn: X, rm: X) {
        self.put(0x8A00_0000 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `bic rd, rn, rm`: `rn & ~rm`.
    pub fn bic(&mut self, rd: X, rn: X, rm: X) {
        self.put(0x8A20_0000 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `bic wd, wn, wm`: the low 32 bits of `rn & ~rm`, with zeros above.
    pub fn bic_w(&mut self, rd: X, rn: X, rm: X) {
        self.put(0x0A20_0000 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `eor rd, rn, rm`.
    pub fn eor(&mut self, rd: X, rn: X, rm: X) {
        self.put(0xCA00_0000 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `mvn rd, rm`, which is `orn rd, xzr, rm`: every bit of `rm` flipped.
    pub fn mvn(&mut self, rd: X, rm: X) {
        self.put(0xAA20_03E0 | x(rm) << 16 | x(rd));
    }

    /// `lsl rd, rn, rm`: `rn` shifted left by `rm` modulo 64.
    pub fn lslv(&mut self, rd: X, rn: X, rm: X) {
        self.put(0x9AC0_2000 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `lsr rd, rn, rm`: `rn` shifted right by `rm` modulo 64, with zeros.
    pub fn lsrv(&mut self, rd: X, rn: X, rm: X) {
        self.put(0x9AC0_2400 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `asr rd, rn, rm`: `rn` shifted right by `rm` modulo 64, with copies of bit 63.
    pub fn asrv(&mut self, rd: X, rn: X, rm: X) {
        self.put(0x9AC0_2800 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `lsl rd, rn, #shift`, which is `ubfm rd, rn, #(-shift % 64), #(63 - shift)`.
    pub fn lsl(&mut self, rd: X, rn: X, shift: u32) {
        assert!(shift < 64);
        let immr = (64 - shift) % 64;
        self.put(0xD340_0000 | immr << 16 | (63 - shift) << 10 | x(rn) << 5 | x(rd));
    }

    /// `lsr rd, rn, #shift`, which is `ubfm rd, rn, #shift, #63`.
    pub fn lsr(&mut self, rd: X, rn: X, shift: u32) {
        assert!(shift < 64);
        self.put(0xD340_FC00 | shift << 16 | x(rn) << 5 | x(rd));
    }

    /// `add wd, wn, wm`: the low 32 bits of the sum, with zeros above.
    pub fn add_w(&mut self, rd: X, rn: X, rm: X) {
        self.put(0x0B00_0000 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `sub wd, wn, wm`: the low 32 bits of the difference, with zeros above.
    pub fn sub_w(&mut self, rd: X, rn: X, rm: X) {
        self.put(0x4B00_0000 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `mul wd, wn, wm`: the low 32 bits of the product, with zeros above.
    pub fn mul_w(&mut self, rd: X, rn: X, rm: X) {
        self.put(0x1B00_7C00 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `mvn wd, wm`: the low 32 bits of `rm` flipped, with zeros above.
    pub fn mvn_w(&mut self, rd: X, rm: X) {
        self.put(0x2A20_03E0 | x(rm) << 16 | x(rd));
    }

    /// `lsl wd, wn, #shift`, which is `ubfm wd, wn, #(-shift % 32), #(31 - shift)`: zeros
    /// above bit 31.
    pub fn lsl_w(&mut self, rd: X, rn: X, shift: u32) {
        assert!(shift < 32);
        let immr = (32 - shift) % 32;
        self.put(0x5300_0000 | immr << 16 | (31 - shift) << 10 | x(rn) << 5 | x(rd));
    }

    /// `lsl wd, wn, wm`: `rn` shifted left by `rm` modulo 32, with zeros above bit 31.
    pub fn lslv_w(&mut self, rd: X, rn: X, rm: X) {
        self.put(0x1AC0_2000 | x(rm) << 16 | x(rn) << 5 | x(rd));
    }

    /// `ror wd, wn, #shift`, which is `extr wd, wn, wn, #shift`: zeros above bit 31.
    pub fn ror_w(&mut self, rd: X, rn: X, shift: u32) {
        assert!(shift < 32);
        self.put(0x1380_0000 | x(rn) << 16 | shift << 10 | x(rn) << 5 | x(rd));
    }

    /// `ror xd, xn, #shift`, which is `extr xd, xn, xn, #shift`.
    pub fn ror(&mut self, rd: X, rn: X, shift: u32) {
        assert!(shift < 64);
        self.put(0x93C0_0000 | x(rn) << 16 | shift << 10 | x(rn) << 5 | x(rd));
    }

    /// `rev16 wd, wn`: reverses the bytes of each 16-bit halfword of `wn`, with zeros above.
    pub fn rev16_w(&mut self, rd: X, rn: X) {
        self.put(0x5AC0_0400 | x(rn) << 5 | x(rd));
    }

    /// `rev wd, wn`: reverses the 4 bytes of `wn`, with zeros above.
    pub fn rev_w(&mut self, rd: X, rn: X) {
        self.put(0x5AC0_0800 | x(rn) << 5 | x(rd));
    }

    /// `rev xd, xn`: reverses the 8 bytes of `xn`.
    pub fn rev(&mut self, rd: X, rn: X) {
        self.put(0xDAC0_0C00 | x(rn) << 5 | x(rd));
    }

    /// `sxtw rd, wn`: the low 32 bits of `rn`, with copies of bit 31 above.
    pub fn sxtw(&mut self, rd: X, rn: X) {
        self.put(0x9340_7C00 | x(rn) << 5 | x(rd));
    }

    /// `mov wd, wn`: the low 32 bits of `rn`, with zeros above.
    pub fn uxtw(&mut self, rd: X, rn: X) {
        self.put(0x2A00_03E0 | x(rn) << 16 | x(rd));
    }

    /// `and wd, wn, #0xff`: the low 8 bits of `rn`, with zeros above.
    pub fn uxtb(&mut self, rd: X, rn: X) {
        self.and_w_mask(rd, rn, 0, 7);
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

    pub fn fsqrt(&mut self, dd: D, dn: D) {
        self.put(0x1E61_C000 | d(dn) << 5 | d(dd));
    }

    pub fn fabs(&mut self, dd: D, dn: D) {
        self.put(0x1E60_C000 | d(dn) << 5 | d(dd));
    }

    /// `frintm dd, dn`: rounds toward minus infinity.
    pub fn frintm(&mut self, dd: D, dn: D) {
        self.put(0x1E65_4000 | d(dn) << 5 | d(dd));
    }

    /// `frintp dd, dn`: rounds toward plus infinity.
    pub fn frintp(&mut self, dd: D, dn: D) {
        self.put(0x1E64_C000 | d(dn) << 5 | d(dd));
    }

    /// `frinta dd, dn`: rounds to the nearest, with halves away from zero.
    pub fn frinta(&mut self, dd: D, dn: D) {
        self.put(0x1E66_4000 | d(dn) << 5 | d(dd));
    }

    /// `scvtf dd, xn`: the signed integer in `xn` as an `F64`, rounded to the nearest.
    pub fn scvtf(&mut self, dd: D, xn: X) {
        self.put(0x9E62_0000 | x(xn) << 5 | d(dd));
    }

    // ---- Branches ----

    pub fn b(&mut self, to: Label) {
        self.branch(0x1400_0000, to, Field::Imm26);
    }

    /// `bl to`: calls the code at `to`.
    pub fn bl(&mut self, to: Label) {
        self.branch(0x9400_0000, to, Field::Imm26);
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

    /// `blr rn`: calls the function at the address in `rn`.
    pub fn blr(&mut self, rn: X) {
        self.put(0xD63F_0000 | x(rn) << 5);
    }

    /// `br rn`: branches to the address in `rn`, leaving `x30` as it is.
    pub fn br(&mut self, rn: X) {
        self.put(0xD61F_0000 | x(rn) << 5);
    }

    pub fn ret(&mut self) {
        self.put(0xD65F_03C0);
    }

    /// `brk #imm`: traps. Placed where control never arrives.
    pub fn brk(&mut self, imm: u16) {
        self.put(0xD420_0000 | (imm as u32) << 5);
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
    fn atomics_encode() {
        assert_eq!(one(|a| a.ldadd(X(13), X(14), X(12))), [0xf82d018e]); // ldadd x13, x14, [x12]
        assert_eq!(one(|a| a.ldadd(X(0), X(28), X(9))), [0xf820013c]); // ldadd x0, x28, [x9]
        assert_eq!(one(|a| a.ldxr(X(14), X(13))), [0xc85f7dae]); // ldxr x14, [x13]
        assert_eq!(one(|a| a.ldxr(X(0), X(28))), [0xc85f7f80]); // ldxr x0, [x28]
        assert_eq!(one(|a| a.stlxr(X(15), X(14), X(13))), [0xc80ffdae]); // stlxr w15, x14, [x13]
        assert_eq!(one(|a| a.stlxr(X(0), X(28), X(9))), [0xc800fd3c]); // stlxr w0, x28, [x9]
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
        assert_eq!(one(|a| a.fmov_to_x(X(17), D(3))), [0x9e660071]); // fmov x17, d3
        assert_eq!(one(|a| a.fmov_to_x(X(16), D(31))), [0x9e6603f0]); // fmov x16, d31
        assert_eq!(one(|a| a.fmov_to_x(X(0), D(8))), [0x9e660100]); // fmov x0, d8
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
    fn an_address_takes_three_words_when_a_part_is_zero_too() {
        // movz x5, #0; movk x5, #0xabcd, lsl #16; movk x5, #0x1, lsl #32
        assert_eq!(
            one(|a| a.mov_address(X(5), 0x1_abcd_0000)),
            [0xd2800005, 0xf2b579a5, 0xf2c00025]
        );
    }

    #[test]
    fn immediate_forms_encode() {
        let imm = |v: u64| Imm12::of(v).expect("the number fits");
        assert_eq!(one(|a| a.adds_imm12(X(11), X(9), imm(1))), [0xb100052b]); // adds x11, x9, #1
        // adds x0, x28, #4095
        assert_eq!(one(|a| a.adds_imm12(X(0), X(28), imm(4095))), [0xb13fff80]);
        // adds x11, x9, #1, lsl #12
        assert_eq!(one(|a| a.adds_imm12(X(11), X(9), imm(4096))), [0xb140052b]);
        // adds x0, x28, #4095, lsl #12
        assert_eq!(
            one(|a| a.adds_imm12(X(0), X(28), imm(4095 << 12))),
            [0xb17fff80]
        );
        assert_eq!(one(|a| a.subs_imm12(X(10), X(10), imm(1))), [0xf100054a]); // subs x10, x10, #1
        // subs x11, x9, #1, lsl #12
        assert_eq!(one(|a| a.subs_imm12(X(11), X(9), imm(4096))), [0xf140052b]);
        // subs x0, x28, #4095, lsl #12
        assert_eq!(
            one(|a| a.subs_imm12(X(0), X(28), imm(4095 << 12))),
            [0xf17fff80]
        );
        assert_eq!(one(|a| a.add_w_imm12(X(11), X(9), imm(1))), [0x1100052b]); // add w11, w9, #1
        // add w0, w28, #4095, lsl #12
        assert_eq!(
            one(|a| a.add_w_imm12(X(0), X(28), imm(4095 << 12))),
            [0x117fff80]
        );
        assert_eq!(one(|a| a.sub_w_imm12(X(11), X(9), imm(1))), [0x5100052b]); // sub w11, w9, #1
        // sub w0, w28, #4095, lsl #12
        assert_eq!(
            one(|a| a.sub_w_imm12(X(0), X(28), imm(4095 << 12))),
            [0x517fff80]
        );
        assert_eq!(one(|a| a.cmp_imm12(X(9), imm(4096))), [0xf140053f]); // cmp x9, #1, lsl #12
        assert_eq!(one(|a| a.cmp_imm12(X(28), imm(4095))), [0xf13fff9f]); // cmp x28, #4095
        assert_eq!(one(|a| a.cmn_imm12(X(9), imm(4096))), [0xb140053f]); // cmn x9, #1, lsl #12
        assert_eq!(one(|a| a.cmn_imm12(X(28), imm(4095))), [0xb13fff9f]); // cmn x28, #4095
        assert_eq!(one(|a| a.and_low(X(11), X(9), 1)), [0x9240012b]); // and x11, x9, #0x1
        // and x0, x28, #0x7fffffffffffffff
        assert_eq!(one(|a| a.and_low(X(0), X(28), 63)), [0x9240fb80]);
        assert_eq!(one(|a| a.and_low(X(11), X(9), 8)), [0x92401d2b]); // and x11, x9, #0xff
        assert_eq!(one(|a| a.cmp_asr(X(9), X(10), 3)), [0xeb8a0d3f]); // cmp x9, x10, asr #3
        assert_eq!(one(|a| a.cmp_asr(X(28), X(1), 62)), [0xeb81fb9f]); // cmp x28, x1, asr #62
    }

    #[test]
    fn an_immediate_is_twelve_bits_or_twelve_bits_shifted_by_twelve() {
        for v in [0, 1, 4095, 4096, 8192, 4095 << 12] {
            assert!(Imm12::of(v).is_some(), "{v}");
        }
        for v in [4097, 4096 + 4095, 1 << 24, (1 << 24) + 4096, u64::MAX] {
            assert!(Imm12::of(v).is_none(), "{v}");
        }
    }

    #[test]
    fn the_inverse_of_a_condition_is_its_code_with_the_low_bit_flipped() {
        use Cond::*;
        for c in [Eq, Ne, Hs, Lo, Mi, Pl, Vs, Vc, Hi, Ls, Ge, Lt, Gt, Le] {
            assert_eq!(c.inverse() as u32, c as u32 ^ 1, "{c:?}");
            assert_eq!(c.inverse().inverse(), c);
        }
        let mut a = Asm::new();
        let here = a.label();
        a.bind(here);
        a.b_cond(Pl, here); // b.pl .
        let w = a.finish().unwrap();
        assert_eq!(w, [0x54000005]);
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
    fn bit_operations_encode() {
        assert_eq!(one(|a| a.and(X(11), X(9), X(10))), [0x8a0a012b]); // and x11, x9, x10
        assert_eq!(one(|a| a.and(X(0), X(28), X(1))), [0x8a010380]); // and x0, x28, x1
        assert_eq!(one(|a| a.eor(X(11), X(9), X(10))), [0xca0a012b]); // eor x11, x9, x10
        assert_eq!(one(|a| a.eor(X(0), X(28), X(1))), [0xca010380]); // eor x0, x28, x1
        assert_eq!(one(|a| a.mvn(X(11), X(9))), [0xaa2903eb]); // mvn x11, x9
        assert_eq!(one(|a| a.mvn(X(0), X(28))), [0xaa3c03e0]); // mvn x0, x28
        assert_eq!(one(|a| a.lslv(X(11), X(9), X(10))), [0x9aca212b]); // lsl x11, x9, x10
        assert_eq!(one(|a| a.lslv(X(0), X(28), X(1))), [0x9ac12380]); // lsl x0, x28, x1
        assert_eq!(one(|a| a.lsrv(X(11), X(9), X(10))), [0x9aca252b]); // lsr x11, x9, x10
        assert_eq!(one(|a| a.lsrv(X(0), X(28), X(1))), [0x9ac12780]); // lsr x0, x28, x1
        assert_eq!(one(|a| a.asrv(X(11), X(9), X(10))), [0x9aca292b]); // asr x11, x9, x10
        assert_eq!(one(|a| a.asrv(X(0), X(28), X(1))), [0x9ac12b80]); // asr x0, x28, x1
        assert_eq!(one(|a| a.lsl(X(11), X(9), 3)), [0xd37df12b]); // lsl x11, x9, #3
        assert_eq!(one(|a| a.lsl(X(0), X(28), 63)), [0xd3410380]); // lsl x0, x28, #63
        assert_eq!(one(|a| a.lsr(X(11), X(9), 3)), [0xd343fd2b]); // lsr x11, x9, #3
        assert_eq!(one(|a| a.lsr(X(0), X(28), 63)), [0xd37fff80]); // lsr x0, x28, #63
        assert_eq!(one(|a| a.sxtw(X(11), X(9))), [0x93407d2b]); // sxtw x11, w9
        assert_eq!(one(|a| a.sxtw(X(0), X(28))), [0x93407f80]); // sxtw x0, w28
        assert_eq!(one(|a| a.uxtw(X(11), X(9))), [0x2a0903eb]); // mov w11, w9
        assert_eq!(one(|a| a.uxtw(X(0), X(28))), [0x2a1c03e0]); // mov w0, w28
        assert_eq!(one(|a| a.uxtb(X(11), X(9))), [0x12001d2b]); // and w11, w9, #0xff
        assert_eq!(one(|a| a.add_w(X(11), X(9), X(10))), [0x0b0a012b]); // add w11, w9, w10
        assert_eq!(one(|a| a.add_w(X(0), X(28), X(1))), [0x0b010380]); // add w0, w28, w1
        assert_eq!(one(|a| a.sub_w(X(11), X(9), X(10))), [0x4b0a012b]); // sub w11, w9, w10
        assert_eq!(one(|a| a.sub_w(X(0), X(28), X(1))), [0x4b010380]); // sub w0, w28, w1
        assert_eq!(one(|a| a.mul_w(X(11), X(9), X(10))), [0x1b0a7d2b]); // mul w11, w9, w10
        assert_eq!(one(|a| a.mul_w(X(0), X(28), X(1))), [0x1b017f80]); // mul w0, w28, w1
        assert_eq!(one(|a| a.mvn_w(X(11), X(9))), [0x2a2903eb]); // mvn w11, w9
        assert_eq!(one(|a| a.mvn_w(X(0), X(28))), [0x2a3c03e0]); // mvn w0, w28
        assert_eq!(one(|a| a.lsl_w(X(11), X(9), 3)), [0x531d712b]); // lsl w11, w9, #3
        assert_eq!(one(|a| a.lsl_w(X(0), X(28), 31)), [0x53010380]); // lsl w0, w28, #31
        assert_eq!(one(|a| a.lslv_w(X(11), X(9), X(10))), [0x1aca212b]); // lsl w11, w9, w10
        assert_eq!(one(|a| a.lslv_w(X(0), X(28), X(1))), [0x1ac12380]); // lsl w0, w28, w1
        assert_eq!(one(|a| a.ror_w(X(11), X(9), 7)), [0x13891d2b]); // ror w11, w9, #7
        assert_eq!(one(|a| a.ror_w(X(0), X(28), 31)), [0x139c7f80]); // ror w0, w28, #31
        assert_eq!(one(|a| a.ror(X(11), X(9), 7)), [0x93c91d2b]); // ror x11, x9, #7
        assert_eq!(one(|a| a.ror(X(0), X(28), 63)), [0x93dcff80]); // ror x0, x28, #63
        assert_eq!(one(|a| a.bic(X(1), X(2), X(3))), [0x8a230041]); // bic x1, x2, x3
        assert_eq!(one(|a| a.bic_w(X(1), X(2), X(3))), [0x0a230041]); // bic w1, w2, w3
        assert_eq!(one(|a| a.ldrh_indexed(X(1), X(2), X(3))), [0x78636841]); // ldrh w1, [x2, x3]
        assert_eq!(one(|a| a.ldr_w_indexed(X(1), X(2), X(3))), [0xb8636841]); // ldr w1, [x2, x3]
        assert_eq!(one(|a| a.ldr_x_indexed(X(1), X(2), X(3))), [0xf8636841]); // ldr x1, [x2, x3]
        assert_eq!(one(|a| a.rev16_w(X(1), X(2))), [0x5ac00441]); // rev16 w1, w2
        assert_eq!(one(|a| a.rev_w(X(1), X(2))), [0x5ac00841]); // rev w1, w2
        assert_eq!(one(|a| a.rev(X(1), X(2))), [0xdac00c41]); // rev x1, x2
    }

    #[test]
    fn unsigned_and_narrow_integer_arithmetic_encodes() {
        // cmp x14, w14, sxtw
        assert_eq!(
            one(|a| a.cmp_extended(X(14), X(14), Extend::Sxtw)),
            [0xeb2ec1df]
        );
        // cmp x0, w28, sxtw
        assert_eq!(
            one(|a| a.cmp_extended(X(0), X(28), Extend::Sxtw)),
            [0xeb3cc01f]
        );
        // cmp x14, w14, uxtw
        assert_eq!(
            one(|a| a.cmp_extended(X(14), X(14), Extend::Uxtw)),
            [0xeb2e41df]
        );
        // cmp x28, w1, uxtw
        assert_eq!(
            one(|a| a.cmp_extended(X(28), X(1), Extend::Uxtw)),
            [0xeb21439f]
        );
        // cmp x14, w14, uxtb
        assert_eq!(
            one(|a| a.cmp_extended(X(14), X(14), Extend::Uxtb)),
            [0xeb2e01df]
        );
        // cmp x3, w9, uxtb
        assert_eq!(
            one(|a| a.cmp_extended(X(3), X(9), Extend::Uxtb)),
            [0xeb29007f]
        );
        assert_eq!(one(|a| a.udiv(X(14), X(12), X(13))), [0x9acd098e]); // udiv x14, x12, x13
        assert_eq!(one(|a| a.udiv(X(0), X(28), X(1))), [0x9ac10b80]); // udiv x0, x28, x1
        assert_eq!(one(|a| a.umulh(X(15), X(12), X(13))), [0x9bcd7d8f]); // umulh x15, x12, x13
        assert_eq!(one(|a| a.umulh(X(28), X(0), X(9))), [0x9bc97c1c]); // umulh x28, x0, x9
        assert_eq!(one(|a| a.csel(X(0), X(0), XZR, Cond::Ne)), [0x9a9f1000]);
        assert_eq!(one(|a| a.cset(X(0), Cond::Hs)), [0x9a9f37e0]); // cset x0, hs
        assert_eq!(one(|a| a.cset(X(9), Cond::Lo)), [0x9a9f27e9]); // cset x9, lo
        assert_eq!(one(|a| a.cset(X(2), Cond::Hi)), [0x9a9f97e2]); // cset x2, hi
    }

    /// The unsigned conditions, as this assembly, whose words the assembler gave:
    ///
    /// ```text
    /// back:
    ///   b.hs fwd
    ///   b.lo back
    ///   b.hs back
    ///   b.lo fwd
    /// fwd:
    ///   ret
    /// ```
    #[test]
    fn the_unsigned_conditions_encode_forward_and_backward() {
        let mut a = Asm::new();
        let back = a.label();
        let fwd = a.label();
        a.bind(back);
        a.b_cond(Cond::Hs, fwd);
        a.b_cond(Cond::Lo, back);
        a.b_cond(Cond::Hs, back);
        a.b_cond(Cond::Lo, fwd);
        a.bind(fwd);
        a.ret();
        assert_eq!(
            a.finish().unwrap(),
            [0x54000082, 0x54ffffe3, 0x54ffffc2, 0x54000023, 0xd65f03c0]
        );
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
        assert_eq!(one(|a| a.brk(1)), [0xd4200020]); // brk #1
        assert_eq!(one(|a| a.brk(0xf000)), [0xd43e0000]); // brk #0xf000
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
        for cond in [Cond::Vs, Cond::Ge, Cond::Lt, Cond::Gt, Cond::Le, Cond::Hi] {
            a.b_cond(cond, fwd);
        }
        a.cbz(X(10), fwd);
        a.cbz(X(3), back);
        a.bind(fwd);
        a.ret();
        assert_eq!(
            a.finish().unwrap(),
            [
                0x1400000c, 0x17ffffff, 0x54000140, 0x54ffffa1, 0x54000106, 0x540000ea, 0x540000cb,
                0x540000ac, 0x5400008d, 0x54000068, 0xb400004a, 0xb4fffea3, 0xd65f03c0,
            ]
        );
    }

    /// Indirect calls, `cbnz`, and moves, as this assembly, whose words the assembler
    /// gave:
    ///
    /// ```text
    /// back:
    ///   blr x16
    ///   blr x9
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
    fn br_encodes() {
        assert_eq!(one(|a| a.br(X(16))), [0xd61f0200]); // br x16
        assert_eq!(one(|a| a.br(X(0))), [0xd61f0000]); // br x0
    }

    #[test]
    fn indirect_calls_and_cbnz_encode() {
        let mut a = Asm::new();
        let back = a.label();
        let fwd = a.label();
        a.bind(back);
        a.blr(X(16));
        a.blr(X(9));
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
                0xd63f0200, 0xd63f0120, 0xb50000e0, 0xb5ffffa0, 0xb50000ad, 0x910003fd, 0xaa1303e0,
                0xf9400690, 0xf9406691, 0xd65f03c0,
            ]
        );
    }

    #[test]
    fn immediate_adds_and_subtracts_with_sp_encode() {
        assert_eq!(one(|a| a.add_imm(X(21), X(21), 1)), [0x910006b5]); // add x21, x21, #1
        assert_eq!(one(|a| a.add_imm(X(0), X(28), 4095)), [0x913fff80]); // add x0, x28, #4095
        assert_eq!(one(|a| a.mov_to_sp(X(9))), [0x9100013f]); // add sp, x9, #0
        assert_eq!(one(|a| a.add_imm(X(9), SP, 0)), [0x910003e9]); // add x9, sp, #0
        assert_eq!(one(|a| a.sub_imm(X(20), X(20), 1)), [0xd1000694]); // sub x20, x20, #1
        assert_eq!(one(|a| a.sub_imm(X(0), X(28), 4095)), [0xd13fff80]); // sub x0, x28, #4095
        assert_eq!(one(|a| a.sub_imm(SP, SP, 16)), [0xd10043ff]); // sub sp, sp, #16
        assert_eq!(one(|a| a.sub_imm(SP, SP, 4080)), [0xd13fc3ff]); // sub sp, sp, #4080
        assert_eq!(one(|a| a.sub_imm(SP, X(29), 48)), [0xd100c3bf]); // sub sp, x29, #48
        // sub sp, sp, #1, lsl #12
        assert_eq!(one(|a| a.sub_imm_lsl12(SP, SP, 1)), [0xd14007ff]);
        // sub sp, sp, #255, lsl #12
        assert_eq!(one(|a| a.sub_imm_lsl12(SP, SP, 255)), [0xd143ffff]);
        // add sp, sp, #3, lsl #12
        assert_eq!(one(|a| a.add_imm_lsl12(SP, SP, 3)), [0x91400fff]);
    }

    #[test]
    fn cset_and_eor_encode() {
        assert_eq!(one(|a| a.cset(X(0), Cond::Eq)), [0x9a9f17e0]); // cset x0, eq
        assert_eq!(one(|a| a.cset(X(9), Cond::Ne)), [0x9a9f07e9]); // cset x9, ne
        assert_eq!(one(|a| a.cset(X(28), Cond::Lt)), [0x9a9fa7fc]); // cset x28, lt
        assert_eq!(one(|a| a.cset(X(1), Cond::Le)), [0x9a9fc7e1]); // cset x1, le
        assert_eq!(one(|a| a.cset(X(2), Cond::Gt)), [0x9a9fd7e2]); // cset x2, gt
        assert_eq!(one(|a| a.cset(X(3), Cond::Ge)), [0x9a9fb7e3]); // cset x3, ge
        assert_eq!(one(|a| a.cset(X(4), Cond::Mi)), [0x9a9f57e4]); // cset x4, mi
        assert_eq!(one(|a| a.cset(X(5), Cond::Ls)), [0x9a9f87e5]); // cset x5, ls
        assert_eq!(one(|a| a.eor_one(X(0), X(1))), [0xd2400020]); // eor x0, x1, #1
        assert_eq!(one(|a| a.eor_one(X(28), X(9))), [0xd240013c]); // eor x28, x9, #1
        // and w12, w5, #0xffff00ff
        assert_eq!(one(|a| a.and_w_mask(X(12), X(5), 16, 23)), [0x12105cac]);
        // and w0, w27, #0xffff00ff
        assert_eq!(one(|a| a.and_w_mask(X(0), X(27), 16, 23)), [0x12105f60]);
    }

    #[test]
    fn floating_point_built_ins_encode() {
        assert_eq!(one(|a| a.fsqrt(D(0), D(1))), [0x1e61c020]); // fsqrt d0, d1
        assert_eq!(one(|a| a.fsqrt(D(31), D(8))), [0x1e61c11f]); // fsqrt d31, d8
        assert_eq!(one(|a| a.fabs(D(2), D(3))), [0x1e60c062]); // fabs d2, d3
        assert_eq!(one(|a| a.fabs(D(15), D(30))), [0x1e60c3cf]); // fabs d15, d30
        assert_eq!(one(|a| a.frintm(D(4), D(5))), [0x1e6540a4]); // frintm d4, d5
        assert_eq!(one(|a| a.frintp(D(6), D(7))), [0x1e64c0e6]); // frintp d6, d7
        assert_eq!(one(|a| a.frinta(D(8), D(9))), [0x1e664128]); // frinta d8, d9
        assert_eq!(one(|a| a.frintm(D(31), D(16))), [0x1e65421f]); // frintm d31, d16
        assert_eq!(one(|a| a.frintp(D(16), D(31))), [0x1e64c3f0]); // frintp d16, d31
        assert_eq!(one(|a| a.frinta(D(30), D(0))), [0x1e66401e]); // frinta d30, d0
        assert_eq!(one(|a| a.scvtf(D(0), X(0))), [0x9e620000]); // scvtf d0, x0
        assert_eq!(one(|a| a.scvtf(D(31), X(28))), [0x9e62039f]); // scvtf d31, x28
        assert_eq!(one(|a| a.scvtf(D(9), X(13))), [0x9e6201a9]); // scvtf d9, x13
    }

    #[test]
    fn loads_and_stores_from_sp_encode() {
        assert_eq!(one(|a| a.ldr_x(X(0), SP, 1)), [0xf94007e0]); // ldr x0, [sp, #8]
        assert_eq!(one(|a| a.str_x(X(28), SP, 4095)), [0xf93ffffc]); // str x28, [sp, #32760]
        assert_eq!(one(|a| a.ldr_d(D(3), SP, 2)), [0xfd400be3]); // ldr d3, [sp, #16]
        assert_eq!(one(|a| a.str_d(D(31), SP, 0)), [0xfd0003ff]); // str d31, [sp, #0]
    }

    /// The same code as this assembly, whose words the assembler gave:
    ///
    /// ```text
    /// back:
    ///   bl fwd
    ///   bl back
    ///   b.mi fwd
    ///   b.ls back
    /// fwd:
    ///   ret
    /// ```
    #[test]
    fn bl_and_the_new_conditions_encode_forward_and_backward() {
        let mut a = Asm::new();
        let back = a.label();
        let fwd = a.label();
        a.bind(back);
        a.bl(fwd);
        a.bl(back);
        a.b_cond(Cond::Mi, fwd);
        a.b_cond(Cond::Ls, back);
        a.bind(fwd);
        a.ret();
        assert_eq!(
            a.finish().unwrap(),
            [0x94000004, 0x97ffffff, 0x54000044, 0x54ffffa9, 0xd65f03c0]
        );
    }

    /// The forms that code for owned values uses, as this assembly, whose words the
    /// assembler gave:
    ///
    /// ```text
    ///   ldrb w12, [sp, #0]
    ///   ldrb w12, [sp, #4095]
    ///   ldrb w0, [x9, #1]
    ///   ldrb w28, [x13, #17]
    ///   orr x12, x13, x14, lsl #8
    ///   orr x0, x28, x1, lsl #63
    ///   orr x5, x6, x7
    ///   add x12, x13, x14, lsl #4
    ///   add x0, x28, x1, lsl #63
    ///   add x13, x12, x2
    ///   cmp x12, #3
    ///   add x8, sp, #4095
    ///   add x8, sp, #1, lsl #12
    ///   add x12, x12, #16
    /// ```
    #[test]
    fn byte_loads_shifted_ors_and_immediate_compares_encode() {
        let mut a = Asm::new();
        a.ldrb(X(12), SP, 0);
        a.ldrb(X(12), SP, 4095);
        a.ldrb(X(0), X(9), 1);
        a.ldrb(X(28), X(13), 17);
        a.orr_lsl(X(12), X(13), X(14), 8);
        a.orr_lsl(X(0), X(28), X(1), 63);
        a.orr_lsl(X(5), X(6), X(7), 0);
        a.add_lsl(X(12), X(13), X(14), 4);
        a.add_lsl(X(0), X(28), X(1), 63);
        a.add_lsl(X(13), X(12), X(2), 0);
        a.cmp_imm(X(12), 3);
        a.add_imm(X(8), SP, 4095);
        a.add_imm_lsl12(X(8), SP, 1);
        a.add_imm(X(12), X(12), 16);
        assert_eq!(
            a.finish().unwrap(),
            [
                0x394003ec, 0x397fffec, 0x39400520, 0x394045bc, 0xaa0e21ac, 0xaa01ff80, 0xaa0700c5,
                0x8b0e11ac, 0x8b01ff80, 0x8b02018d, 0xf1000d9f, 0x913fffe8, 0x914007e8, 0x9100418c,
            ]
        );
    }

    /// The halfword load that reads a case's tag, as this assembly, whose words the
    /// assembler gave:
    ///
    /// ```text
    ///   ldrh w12, [sp, #0]
    ///   ldrh w13, [sp, #8190]
    ///   ldrh w0, [x9, #2]
    ///   ldrh w28, [x13, #18]
    /// ```
    #[test]
    fn halfword_loads_encode() {
        let mut a = Asm::new();
        a.ldrh(X(12), SP, 0);
        a.ldrh(X(13), SP, 8190);
        a.ldrh(X(0), X(9), 2);
        a.ldrh(X(28), X(13), 18);
        assert_eq!(
            a.finish().unwrap(),
            [0x794003ec, 0x797fffed, 0x79400520, 0x794025bc]
        );
    }

    /// The loads and stores of a list's elements, as this assembly, whose words the
    /// assembler gave:
    ///
    /// ```text
    ///   ldr x3, [x12, x9, lsl #3]
    ///   ldr x28, [x0, x28, lsl #3]
    ///   str x3, [x12, x9, lsl #3]
    ///   str x28, [x0, x15, lsl #3]
    ///   ldr d2, [x12, x9, lsl #3]
    ///   ldr d31, [x0, x28, lsl #3]
    ///   str d2, [x12, x9, lsl #3]
    ///   str d31, [x0, x15, lsl #3]
    ///   ldrb w3, [x12, x9]
    ///   ldrb w28, [x0, x28]
    ///   strb w3, [x12, x9]
    ///   strb w28, [x0, x15]
    /// ```
    #[test]
    fn register_offset_loads_and_stores_encode() {
        let mut a = Asm::new();
        a.ldr_x_scaled(X(3), X(12), X(9));
        a.ldr_x_scaled(X(28), X(0), X(28));
        a.str_x_scaled(X(3), X(12), X(9));
        a.str_x_scaled(X(28), X(0), X(15));
        a.ldr_d_scaled(D(2), X(12), X(9));
        a.ldr_d_scaled(D(31), X(0), X(28));
        a.str_d_scaled(D(2), X(12), X(9));
        a.str_d_scaled(D(31), X(0), X(15));
        a.ldrb_indexed(X(3), X(12), X(9));
        a.ldrb_indexed(X(28), X(0), X(28));
        a.strb_indexed(X(3), X(12), X(9));
        a.strb_indexed(X(28), X(0), X(15));
        assert_eq!(
            a.finish().unwrap(),
            [
                0xf8697983, 0xf87c781c, 0xf8297983, 0xf82f781c, 0xfc697982, 0xfc7c781f, 0xfc297982,
                0xfc2f781f, 0x38696983, 0x387c681c, 0x38296983, 0x382f681c,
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

    // What a register is known to hold (plan 102, `Asm::holds`).

    /// The register the tests load a word of the frame into, the index of that word,
    /// and registers that are not it.
    const R: X = X(12);
    const WORD: u32 = 5;
    const A: X = X(3);
    const B: X = X(9);

    /// An assembler in which `R` is known to hold word `WORD` of the frame.
    fn knowing() -> Asm {
        let mut a = Asm::new();
        a.ldr_x(R, SP, WORD);
        assert!(a.holds(R, WORD));
        a
    }

    type Writes = fn(&mut Asm, X);

    /// Each method of `Asm` that writes a general register, with a call of it that
    /// writes the register it is given and reads only others.
    fn writers() -> Vec<(&'static str, Writes)> {
        vec![
            ("ldr_x", |a, r| a.ldr_x(r, A, 2)),
            ("ldur_x", |a, r| a.ldur_x(r, A, -24)),
            ("ldrb", |a, r| a.ldrb(r, A, 2)),
            ("ldrh", |a, r| a.ldrh(r, A, 2)),
            ("ldr_x_scaled", |a, r| a.ldr_x_scaled(r, A, B)),
            ("ldrb_indexed", |a, r| a.ldrb_indexed(r, A, B)),
            ("ldadd", |a, r| a.ldadd(A, r, B)),
            ("ldxr", |a, r| a.ldxr(r, A)),
            ("stlxr", |a, r| a.stlxr(r, A, B)),
            ("pop_x", |a, r| a.pop_x(A, r)),
            ("movz", |a, r| a.movz(r, 7, 0)),
            ("movk", |a, r| a.movk(r, 7, 1)),
            ("mov_imm", |a, r| a.mov_imm(r, 0x1_0002_0003)),
            ("mov_address", |a, r| a.mov_address(r, 0x1_0002_0003)),
            ("mov", |a, r| a.mov(r, A)),
            ("mov_from_sp", |a, r| a.mov_from_sp(r)),
            ("fmov_to_x", |a, r| a.fmov_to_x(r, D(1))),
            ("adds", |a, r| a.adds(r, A, B)),
            ("subs", |a, r| a.subs(r, A, B)),
            ("subs_imm", |a, r| a.subs_imm(r, A, 1)),
            ("adds_imm12", |a, r| {
                a.adds_imm12(r, A, Imm12::of(1).unwrap())
            }),
            ("subs_imm12", |a, r| {
                a.subs_imm12(r, A, Imm12::of(4096).unwrap())
            }),
            ("add_w_imm12", |a, r| {
                a.add_w_imm12(r, A, Imm12::of(1).unwrap())
            }),
            ("sub_w_imm12", |a, r| {
                a.sub_w_imm12(r, A, Imm12::of(1).unwrap())
            }),
            ("negs", |a, r| a.negs(r, A)),
            ("mul", |a, r| a.mul(r, A, B)),
            ("smulh", |a, r| a.smulh(r, A, B)),
            ("sdiv", |a, r| a.sdiv(r, A, B)),
            ("umulh", |a, r| a.umulh(r, A, B)),
            ("udiv", |a, r| a.udiv(r, A, B)),
            ("msub", |a, r| a.msub(r, A, B, A)),
            ("asr", |a, r| a.asr(r, A, 3)),
            ("add_imm", |a, r| a.add_imm(r, A, 8)),
            ("add_imm_lsl12", |a, r| a.add_imm_lsl12(r, A, 1)),
            ("sub_imm", |a, r| a.sub_imm(r, A, 8)),
            ("sub_imm_lsl12", |a, r| a.sub_imm_lsl12(r, A, 1)),
            ("cset", |a, r| a.cset(r, Cond::Eq)),
            ("csel", |a, r| a.csel(r, A, B, Cond::Ne)),
            ("orr_lsl", |a, r| a.orr_lsl(r, A, B, 8)),
            ("add_lsl", |a, r| a.add_lsl(r, A, B, 4)),
            ("and_w_mask", |a, r| a.and_w_mask(r, A, 0, 7)),
            ("and_low", |a, r| a.and_low(r, A, 8)),
            ("eor_one", |a, r| a.eor_one(r, A)),
            ("and", |a, r| a.and(r, A, B)),
            ("bic", |a, r| a.bic(r, A, B)),
            ("bic_w", |a, r| a.bic_w(r, A, B)),
            ("ldrh_indexed", |a, r| a.ldrh_indexed(r, A, B)),
            ("ldr_w_indexed", |a, r| a.ldr_w_indexed(r, A, B)),
            ("ldr_x_indexed", |a, r| a.ldr_x_indexed(r, A, B)),
            ("rev16_w", |a, r| a.rev16_w(r, A)),
            ("rev_w", |a, r| a.rev_w(r, A)),
            ("rev", |a, r| a.rev(r, A)),
            ("eor", |a, r| a.eor(r, A, B)),
            ("mvn", |a, r| a.mvn(r, A)),
            ("lslv", |a, r| a.lslv(r, A, B)),
            ("lsrv", |a, r| a.lsrv(r, A, B)),
            ("asrv", |a, r| a.asrv(r, A, B)),
            ("lsl", |a, r| a.lsl(r, A, 3)),
            ("lsr", |a, r| a.lsr(r, A, 3)),
            ("add_w", |a, r| a.add_w(r, A, B)),
            ("sub_w", |a, r| a.sub_w(r, A, B)),
            ("mul_w", |a, r| a.mul_w(r, A, B)),
            ("mvn_w", |a, r| a.mvn_w(r, A)),
            ("lsl_w", |a, r| a.lsl_w(r, A, 3)),
            ("lslv_w", |a, r| a.lslv_w(r, A, B)),
            ("ror_w", |a, r| a.ror_w(r, A, 3)),
            ("ror", |a, r| a.ror(r, A, 3)),
            ("sxtw", |a, r| a.sxtw(r, A)),
            ("uxtw", |a, r| a.uxtw(r, A)),
            ("uxtb", |a, r| a.uxtb(r, A)),
        ]
    }

    /// The methods of `Asm` that write no general register: stores, instructions on
    /// floating-point registers, comparisons, branches, and the methods that write no
    /// instruction.
    const NOT_WRITERS: [&str; 49] = [
        "new",
        "with_capacity",
        "position",
        "holds",
        "label",
        "bind",
        "finish",
        "part",
        "finish_part",
        "str_x",
        "stur_x",
        "ldr_d",
        "str_d",
        "str_x_scaled",
        "ldr_d_scaled",
        "str_d_scaled",
        "strb_indexed",
        "push_x",
        "push_d",
        "pop_d",
        "fmov",
        "fmov_from_x",
        "cmp_imm",
        "cmn_imm",
        "cmp_imm12",
        "cmn_imm12",
        "cmp_asr",
        "cmp",
        "cmp_extended",
        "mov_to_sp",
        "fadd",
        "fsub",
        "fmul",
        "fdiv",
        "fneg",
        "fcmp",
        "fsqrt",
        "fabs",
        "frintm",
        "frintp",
        "frinta",
        "scvtf",
        "b",
        "bl",
        "b_cond",
        "cbz",
        "cbnz",
        "blr",
        "br",
    ];

    /// `ret` and `brk`, which `NOT_WRITERS` has no room to name apart from the rest.
    const ENDS: [&str; 2] = ["ret", "brk"];

    #[test]
    fn every_instruction_that_writes_a_register_ends_what_is_known_of_it() {
        for (name, write) in writers() {
            let mut a = knowing();
            write(&mut a, R);
            assert!(!a.holds(R, WORD), "`{name}` writes the register");
            // The same instruction on another register leaves it known, but for the
            // ones that change `sp`, that are not known to `keeps`, or that load from
            // the frame into a fifth register.
            let mut a = knowing();
            write(&mut a, X(14));
            let unknown = ["ldur_x", "ldadd", "ldxr", "stlxr", "pop_x"];
            assert_eq!(a.holds(R, WORD), !unknown.contains(&name), "`{name}`");
        }
    }

    #[test]
    fn every_method_of_the_assembler_is_named_as_a_writer_of_a_register_or_not() {
        // The methods of `Asm` in this file: a new one must be added to `writers` with a
        // call that writes a register, or to `NOT_WRITERS`, so that the test above
        // covers every instruction that writes a general register.
        let source = include_str!("arm64.rs");
        let methods = source
            .split("\nimpl Asm {")
            .nth(1)
            .expect("the methods of `Asm`");
        let methods = methods
            .split("\n#[cfg(test)]")
            .next()
            .expect("before the tests");
        let mut named: Vec<&str> = writers().iter().map(|w| w.0).collect();
        named.extend(NOT_WRITERS);
        named.extend(ENDS);
        let mut found = 0;
        for line in methods.lines() {
            let Some(rest) = line.strip_prefix("    pub fn ") else {
                continue;
            };
            let name = rest.split('(').next().expect("a name");
            assert!(named.contains(&name), "`{name}` is in neither list");
            found += 1;
        }
        assert_eq!(
            found,
            named.len(),
            "a list names a method that is not there"
        );
    }

    #[test]
    fn a_register_stays_known_only_through_instructions_that_leave_it_and_its_word() {
        // Instructions on other registers, loads from the heap, floating-point
        // arithmetic, comparisons, branches to a label, and a store to another word of
        // the frame leave it known.
        let mut a = knowing();
        let l = a.label();
        a.ldr_d(D(3), R, 9);
        a.fmul(D(4), D(3), D(8));
        a.fsub(D(3), D(3), D(4));
        a.fsqrt(D(5), D(3));
        a.fcmp(D(3), D(4));
        a.scvtf(D(3), A);
        a.fmov_from_x(D(4), A);
        a.ldr_x(X(13), R, 0);
        a.cmp_imm(X(13), 1);
        a.cmp(X(13), A);
        a.cmn_imm(X(13), 1);
        a.b_cond(Cond::Ne, l);
        a.cbz(X(13), l);
        a.cbnz(X(13), l);
        a.movz(X(14), 3, 0);
        a.add_lsl(X(13), R, A, 4);
        a.str_x(A, SP, WORD + 1);
        a.str_d(D(3), SP, WORD - 1);
        assert!(a.holds(R, WORD));
        assert!(!a.holds(R, WORD + 1) && !a.holds(X(13), WORD));
        // A label, where another path joins.
        a.bind(l);
        assert!(!a.holds(R, WORD));
        // A store to the word, through `sp` or through any other register, which may
        // hold an address of the frame; a store of one byte to the frame.
        type Ends = fn(&mut Asm);
        let ends: [(&str, Ends); 15] = [
            ("str_x to the word", |a| a.str_x(A, SP, WORD)),
            ("stur_x through a register", |a| a.stur_x(A, B, -24)),
            ("str_d to the word", |a| a.str_d(D(1), SP, WORD)),
            ("str_x through a register", |a| a.str_x(A, B, 0)),
            ("str_d through a register", |a| a.str_d(D(1), B, 0)),
            ("str_x_scaled", |a| a.str_x_scaled(A, B, X(4))),
            ("str_d_scaled", |a| a.str_d_scaled(D(1), B, X(4))),
            ("strb_indexed", |a| a.strb_indexed(A, B, X(4))),
            // Instructions that change `sp`, so that the index names another word.
            ("push_x", |a| a.push_x(A, B)),
            ("push_d", |a| a.push_d(D(1), D(2))),
            ("pop_d", |a| a.pop_d(D(1), D(2))),
            ("mov_to_sp", |a| a.mov_to_sp(A)),
            ("sub sp", |a| a.sub_imm(SP, SP, 16)),
            // Calls, after which a scratch register holds anything.
            ("blr", |a| a.blr(A)),
            ("bl", |a| {
                let l = a.label();
                a.bl(l);
                a.bind(l);
            }),
        ];
        for (name, end) in ends {
            let mut a = knowing();
            end(&mut a);
            assert!(!a.holds(R, WORD), "{name}");
        }
        for (name, end) in [
            ("br", (|a| a.br(A)) as Ends),
            ("ret", |a| a.ret()),
            ("brk", |a| a.brk(1)),
        ] {
            let mut a = knowing();
            end(&mut a);
            assert!(!a.holds(R, WORD), "{name}");
        }
        // A fifth register loaded from the frame takes the place of the first.
        let mut a = knowing();
        for (k, r) in [X(13), X(14), X(15)].into_iter().enumerate() {
            a.ldr_x(r, SP, 20 + k as u32);
        }
        assert!(a.holds(R, WORD) && a.holds(X(15), 22));
        a.ldr_x(X(16), SP, 30);
        assert!(!a.holds(R, WORD) && a.holds(X(13), 20) && a.holds(X(16), 30));
        // A load into the zero register is not followed.
        let mut a = Asm::new();
        a.ldr_x(XZR, SP, 3);
        assert!(!a.holds(XZR, 3));
    }

    #[test]
    fn a_branch_from_one_part_to_another_has_the_offset_it_has_in_one_piece() {
        // `first` is bound in the first part and `second` in the second; each part
        // branches to both and to a label of its own.
        let body = |a: &mut Asm, bind: Label, other: Label| {
            let own = a.label();
            a.bl(other);
            a.bind(bind);
            a.cbz(X(3), own);
            a.b(bind);
            a.mov(X(1), X(2));
            a.bind(own);
            a.b_cond(Cond::Eq, other);
        };
        let mut whole = Asm::new();
        let (first, second) = (whole.label(), whole.label());
        let mut one = whole.part(8);
        let mut two = whole.part(8);
        body(&mut one, first, second);
        body(&mut two, second, first);
        let parts = vec![one.finish_part().unwrap(), two.finish_part().unwrap()];
        body(&mut whole, first, second);
        body(&mut whole, second, first);
        assert_eq!(join(parts), whole.finish());
    }

    #[test]
    fn a_branch_too_far_into_another_part_gives_no_code() {
        let far = |words: usize| {
            let mut labels = Asm::new();
            let to = labels.label();
            let (mut one, mut two) = (labels.part(0), labels.part(0));
            one.cbz(X(0), to);
            for _ in 1..words {
                one.mov(X(1), X(2));
            }
            two.bind(to);
            two.mov(X(1), X(2));
            join(vec![one.finish_part().unwrap(), two.finish_part().unwrap()])
        };
        assert!(far((1 << 18) - 1).is_some());
        assert!(far(1 << 18).is_none());
    }
}

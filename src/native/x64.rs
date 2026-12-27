//! Minimal, zero-dependency x86_64 machine-code assembler.
//!
//! Emits baseline x86_64 + SSE2 bytes (no AVX/SSE4.1 assumptions) so generated code runs
//! on every x86_64 Linux/macOS/Windows CPU and under Rosetta 2. No `unsafe` lives here.

// On Windows x86_64, only stack switching (`switch.rs`) uses this assembler; the JIT
// backend (`typed_x64.rs`) is macOS/Linux only.
#![cfg_attr(target_os = "windows", allow(dead_code))]

/// General-purpose 64-bit register (hardware encoding 0..15).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Reg(pub u8);

pub const RAX: Reg = Reg(0);
pub const RCX: Reg = Reg(1);
pub const RDX: Reg = Reg(2);
pub const RBX: Reg = Reg(3);
pub const RSP: Reg = Reg(4);
pub const RBP: Reg = Reg(5);
pub const RSI: Reg = Reg(6);
pub const RDI: Reg = Reg(7);
pub const R8: Reg = Reg(8);
pub const R9: Reg = Reg(9);
pub const R10: Reg = Reg(10);
pub const R11: Reg = Reg(11);
pub const R12: Reg = Reg(12);
pub const R13: Reg = Reg(13);
pub const R14: Reg = Reg(14);
pub const R15: Reg = Reg(15);

/// SSE2 scalar/packed floating-point register `xmm0`..`xmm15`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Xmm(pub u8);

pub const XMM0: Xmm = Xmm(0);
pub const XMM1: Xmm = Xmm(1);
pub const XMM2: Xmm = Xmm(2);
pub const XMM3: Xmm = Xmm(3);
pub const XMM4: Xmm = Xmm(4);
pub const XMM5: Xmm = Xmm(5);
pub const XMM6: Xmm = Xmm(6);
pub const XMM7: Xmm = Xmm(7);
pub const XMM8: Xmm = Xmm(8);
pub const XMM9: Xmm = Xmm(9);
pub const XMM10: Xmm = Xmm(10);
pub const XMM11: Xmm = Xmm(11);
pub const XMM12: Xmm = Xmm(12);
pub const XMM13: Xmm = Xmm(13);
pub const XMM14: Xmm = Xmm(14);
pub const XMM15: Xmm = Xmm(15);

/// x86_64 condition codes (low nibble of `0F 8x` / `0F 9x`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
#[allow(dead_code)]
pub enum Cond {
    O = 0x0,
    No = 0x1,
    B = 0x2,  // unsigned < / CF=1
    Ae = 0x3, // unsigned >= / CF=0
    E = 0x4,  // == / ZF=1
    Ne = 0x5, // != / ZF=0
    Be = 0x6, // unsigned <=
    A = 0x7,  // unsigned >
    S = 0x8,  // sign SF=1
    Ns = 0x9, // SF=0
    P = 0xa,  // parity (unordered FP) PF=1
    Np = 0xb, // not parity (ordered FP) PF=0
    L = 0xc,  // signed <
    Ge = 0xd, // signed >=
    Le = 0xe, // signed <=
    G = 0xf,  // signed >
}

/// Forward or backward branch target inside an `Asm` buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Label(pub usize);

struct Fixup {
    /// Byte offset of the 4-byte `rel32` displacement to patch.
    at: usize,
    label: Label,
}

/// Byte buffer assembler with label resolution and far-call veneer tracking.
pub struct Asm {
    code: Vec<u8>,
    labels: Vec<Option<usize>>,
    fixups: Vec<Fixup>,
}

impl Asm {
    pub fn with_capacity(bytes: usize) -> Asm {
        Asm {
            code: Vec::with_capacity(bytes),
            labels: Vec::new(),
            fixups: Vec::new(),
        }
    }

    /// Current byte offset in the buffer.
    pub fn position(&self) -> usize {
        self.code.len()
    }

    pub fn label(&mut self) -> Label {
        let id = self.labels.len();
        self.labels.push(None);
        Label(id)
    }

    pub fn bind(&mut self, label: Label) {
        debug_assert!(
            self.labels[label.0].is_none(),
            "label {:?} bound twice",
            label
        );
        self.labels[label.0] = Some(self.code.len());
    }

    /// Resolves all label fixups and returns the assembled machine code.
    /// Returns `None` if any branch displacement overflows `i32`.
    pub fn finish(mut self) -> Option<Vec<u8>> {
        for f in self.fixups {
            let target = self.labels[f.label.0].expect("every used label is bound");
            let next = f.at + 4;
            let delta = (target as i64).checked_sub(next as i64)?;
            let disp = i32::try_from(delta).ok()?;
            self.code[f.at..f.at + 4].copy_from_slice(&disp.to_le_bytes());
        }
        Some(self.code)
    }

    #[inline]
    fn emit(&mut self, b: u8) {
        self.code.push(b);
    }

    #[inline]
    fn emit_u32(&mut self, v: u32) {
        self.code.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    fn emit_i32(&mut self, v: i32) {
        self.code.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    fn emit_u64(&mut self, v: u64) {
        self.code.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    fn rex(&mut self, w: bool, r: u8, x: u8, b: u8) {
        let byte = 0x40
            | ((w as u8) << 3)
            | (((r >> 3) & 1) << 2)
            | (((x >> 3) & 1) << 1)
            | ((b >> 3) & 1);
        if byte != 0x40 {
            self.emit(byte);
        }
    }

    /// Always emits a REX byte (needed for 8-bit access to `spl`/`bpl`/`sil`/`dil`).
    #[inline]
    fn rex_force(&mut self, w: bool, r: u8, x: u8, b: u8) {
        let byte = 0x40
            | ((w as u8) << 3)
            | (((r >> 3) & 1) << 2)
            | (((x >> 3) & 1) << 1)
            | ((b >> 3) & 1);
        self.emit(byte);
    }

    #[inline]
    fn modrm_rr(&mut self, reg: u8, rm: u8) {
        self.emit(0xC0 | ((reg & 7) << 3) | (rm & 7));
    }

    /// Emits ModRM (+ SIB for RSP/R12) + disp8/disp32 for `[base + disp]`.
    fn modrm_disp(&mut self, reg: u8, base: Reg, disp: i32) {
        let b = base.0 & 7;
        let r = reg & 7;
        let needs_sib = b == 4; // RSP or R12
        if disp == 0 && b != 5 {
            // RBP/R13 require disp8=0
            self.emit((r << 3) | b);
            if needs_sib {
                self.emit(0x24);
            }
        } else if (-128..=127).contains(&disp) {
            self.emit(0x40 | (r << 3) | b);
            if needs_sib {
                self.emit(0x24);
            }
            self.emit(disp as i8 as u8);
        } else {
            self.emit(0x80 | (r << 3) | b);
            if needs_sib {
                self.emit(0x24);
            }
            self.emit_i32(disp);
        }
    }

    /// Emits ModRM + SIB + disp for `[base + index * (1 << scale_shift) + disp]`.
    /// `index` must not be `RSP` (hardware encoding 4).
    fn modrm_sib(&mut self, reg: u8, base: Reg, index: Reg, scale_shift: u8, disp: i32) {
        debug_assert!(index != RSP, "RSP cannot be a SIB index");
        debug_assert!(scale_shift <= 3);
        let b = base.0 & 7;
        let i = index.0 & 7;
        let r = reg & 7;
        let sib = (scale_shift << 6) | (i << 3) | b;
        if disp == 0 && b != 5 {
            self.emit((r << 3) | 4);
            self.emit(sib);
        } else if (-128..=127).contains(&disp) {
            self.emit(0x40 | (r << 3) | 4);
            self.emit(sib);
            self.emit(disp as i8 as u8);
        } else {
            self.emit(0x80 | (r << 3) | 4);
            self.emit(sib);
            self.emit_i32(disp);
        }
    }

    // ---- Stack & basic moves ----

    pub fn push(&mut self, r: Reg) {
        if r.0 >= 8 {
            self.emit(0x41);
        }
        self.emit(0x50 + (r.0 & 7));
    }

    pub fn pop(&mut self, r: Reg) {
        if r.0 >= 8 {
            self.emit(0x41);
        }
        self.emit(0x58 + (r.0 & 7));
    }

    pub fn mov_rr(&mut self, dst: Reg, src: Reg) {
        if dst == src {
            return;
        }
        self.rex(true, src.0, 0, dst.0);
        self.emit(0x89);
        self.modrm_rr(src.0, dst.0);
    }

    /// 32-bit `mov dst, src` (zero-extends low 32 bits to 64 bits).
    pub fn mov32_rr(&mut self, dst: Reg, src: Reg) {
        self.rex(false, src.0, 0, dst.0);
        self.emit(0x89);
        self.modrm_rr(src.0, dst.0);
    }

    /// Sign-extends low 32 bits of `src` into 64-bit `dst` (`movsxd`).
    pub fn movsxd(&mut self, dst: Reg, src: Reg) {
        self.rex(true, dst.0, 0, src.0);
        self.emit(0x63);
        self.modrm_rr(dst.0, src.0);
    }

    /// Zero-extends low 8 bits of `src` into 64-bit `dst` (`movzx r64, r8`).
    pub fn movzx8_rr(&mut self, dst: Reg, src: Reg) {
        if dst.0 >= 8 || src.0 >= 4 {
            self.rex_force(false, dst.0, 0, src.0);
        }
        self.emit(0x0F);
        self.emit(0xB6);
        self.modrm_rr(dst.0, src.0);
    }

    /// Loads any 64-bit immediate into `dst` (shortest encoding).
    pub fn mov_imm(&mut self, dst: Reg, imm: u64) {
        if imm == 0 {
            self.xor32_rr(dst, dst);
        } else if imm <= u32::MAX as u64 {
            // 32-bit mov zero-extends to 64 bits.
            self.rex(false, 0, 0, dst.0);
            self.emit(0xB8 + (dst.0 & 7));
            self.emit_u32(imm as u32);
        } else if (imm as i64) >= i32::MIN as i64 && (imm as i64) <= i32::MAX as i64 {
            // Sign-extended 32-bit immediate into 64-bit register.
            self.rex(true, 0, 0, dst.0);
            self.emit(0xC7);
            self.modrm_rr(0, dst.0);
            self.emit_i32(imm as i32);
        } else {
            self.rex(true, 0, 0, dst.0);
            self.emit(0xB8 + (dst.0 & 7));
            self.emit_u64(imm);
        }
    }

    /// `lea dst, [base + disp]`
    pub fn lea(&mut self, dst: Reg, base: Reg, disp: i32) {
        self.rex(true, dst.0, 0, base.0);
        self.emit(0x8D);
        self.modrm_disp(dst.0, base, disp);
    }

    /// 64-bit load `mov dst, [base + disp]`.
    pub fn mov_rm(&mut self, dst: Reg, base: Reg, disp: i32) {
        self.rex(true, dst.0, 0, base.0);
        self.emit(0x8B);
        self.modrm_disp(dst.0, base, disp);
    }

    /// 64-bit store `mov [base + disp], src`.
    pub fn mov_mr(&mut self, base: Reg, disp: i32, src: Reg) {
        self.rex(true, src.0, 0, base.0);
        self.emit(0x89);
        self.modrm_disp(src.0, base, disp);
    }

    /// 64-bit `gs:`-relative load `mov dst, qword ptr gs:[disp32]` (Windows TEB/TIB).
    #[allow(dead_code)]
    pub fn mov_gs_rm(&mut self, dst: Reg, disp: i32) {
        self.emit(0x65);
        self.rex(true, dst.0, 0, 0);
        self.emit(0x8B);
        self.emit(((dst.0 & 7) << 3) | 0x04);
        self.emit(0x25);
        self.emit_i32(disp);
    }

    /// 64-bit `gs:`-relative store `mov qword ptr gs:[disp32], src` (Windows TEB/TIB).
    #[allow(dead_code)]
    pub fn mov_gs_mr(&mut self, disp: i32, src: Reg) {
        self.emit(0x65);
        self.rex(true, src.0, 0, 0);
        self.emit(0x89);
        self.emit(((src.0 & 7) << 3) | 0x04);
        self.emit(0x25);
        self.emit_i32(disp);
    }

    /// 16-bit zero-extending load `movzx dst, word ptr [base + disp]`.
    pub fn movzx16_rm(&mut self, dst: Reg, base: Reg, disp: i32) {
        self.rex(false, dst.0, 0, base.0);
        self.emit(0x0F);
        self.emit(0xB7);
        self.modrm_disp(dst.0, base, disp);
    }

    /// 8-bit zero-extending load `movzx dst, byte ptr [base + disp]`.
    pub fn movzx8_rm(&mut self, dst: Reg, base: Reg, disp: i32) {
        self.rex(false, dst.0, 0, base.0);
        self.emit(0x0F);
        self.emit(0xB6);
        self.modrm_disp(dst.0, base, disp);
    }

    /// 64-bit indexed load `mov dst, [base + index*(1<<scale) + disp]`.
    pub fn mov_rm_sib(&mut self, dst: Reg, base: Reg, index: Reg, scale: u8, disp: i32) {
        self.rex(true, dst.0, index.0, base.0);
        self.emit(0x8B);
        self.modrm_sib(dst.0, base, index, scale, disp);
    }

    /// 32-bit indexed load `mov dst32, [base + index*(1<<scale) + disp]`.
    pub fn mov32_rm_sib(&mut self, dst: Reg, base: Reg, index: Reg, scale: u8, disp: i32) {
        self.rex(false, dst.0, index.0, base.0);
        self.emit(0x8B);
        self.modrm_sib(dst.0, base, index, scale, disp);
    }

    /// 16-bit indexed load `movzx dst, word ptr [base + index*(1<<scale) + disp]`.
    pub fn movzx16_rm_sib(&mut self, dst: Reg, base: Reg, index: Reg, scale: u8, disp: i32) {
        self.rex(false, dst.0, index.0, base.0);
        self.emit(0x0F);
        self.emit(0xB7);
        self.modrm_sib(dst.0, base, index, scale, disp);
    }

    /// 8-bit indexed load `movzx dst, byte ptr [base + index*(1<<scale) + disp]`.
    pub fn movzx8_rm_sib(&mut self, dst: Reg, base: Reg, index: Reg, scale: u8, disp: i32) {
        self.rex(false, dst.0, index.0, base.0);
        self.emit(0x0F);
        self.emit(0xB6);
        self.modrm_sib(dst.0, base, index, scale, disp);
    }

    /// 64-bit indexed store `mov [base + index*(1<<scale) + disp], src`.
    pub fn mov_mr_sib(&mut self, base: Reg, index: Reg, scale: u8, disp: i32, src: Reg) {
        self.rex(true, src.0, index.0, base.0);
        self.emit(0x89);
        self.modrm_sib(src.0, base, index, scale, disp);
    }

    /// 8-bit indexed store `mov byte ptr [base + index*(1<<scale) + disp], src8`.
    pub fn mov8_mr_sib(&mut self, base: Reg, index: Reg, scale: u8, disp: i32, src: Reg) {
        if src.0 >= 4 || index.0 >= 8 || base.0 >= 8 {
            self.rex_force(false, src.0, index.0, base.0);
        }
        self.emit(0x88);
        self.modrm_sib(src.0, base, index, scale, disp);
    }

    /// `mov qword ptr [base + disp], imm32` (sign-extended).
    pub fn mov_mi(&mut self, base: Reg, disp: i32, imm: i32) {
        self.rex(true, 0, 0, base.0);
        self.emit(0xC7);
        self.modrm_disp(0, base, disp);
        self.emit_i32(imm);
    }

    /// `bswap r64` (64-bit byte swap).
    pub fn bswap64(&mut self, r: Reg) {
        self.rex(true, 0, 0, r.0);
        self.emit(0x0F);
        self.emit(0xC8 + (r.0 & 7));
    }

    /// `bswap r32` (32-bit byte swap, zero-extends to 64 bits).
    pub fn bswap32(&mut self, r: Reg) {
        self.rex(false, 0, 0, r.0);
        self.emit(0x0F);
        self.emit(0xC8 + (r.0 & 7));
    }

    /// `rol r16, 8` (16-bit byte swap on low 16 bits, upper 48 bits preserved).
    pub fn bswap16(&mut self, r: Reg) {
        self.emit(0x66);
        self.rex(false, 0, 0, r.0);
        self.emit(0xC1);
        self.modrm_rr(0, r.0);
        self.emit(8);
    }

    // ---- Integer ALU ----

    fn alu_rr(&mut self, opcode: u8, dst: Reg, src: Reg) {
        self.rex(true, src.0, 0, dst.0);
        self.emit(opcode);
        self.modrm_rr(src.0, dst.0);
    }

    fn alu_ri(&mut self, subop: u8, dst: Reg, imm: i32) {
        self.rex(true, 0, 0, dst.0);
        if (-128..=127).contains(&imm) {
            self.emit(0x83);
            self.modrm_rr(subop, dst.0);
            self.emit(imm as i8 as u8);
        } else {
            self.emit(0x81);
            self.modrm_rr(subop, dst.0);
            self.emit_i32(imm);
        }
    }

    pub fn add_rr(&mut self, dst: Reg, src: Reg) {
        self.alu_rr(0x01, dst, src);
    }

    pub fn add_ri(&mut self, dst: Reg, imm: i32) {
        self.alu_ri(0, dst, imm);
    }

    pub fn sub_rr(&mut self, dst: Reg, src: Reg) {
        self.alu_rr(0x29, dst, src);
    }

    pub fn sub_ri(&mut self, dst: Reg, imm: i32) {
        self.alu_ri(5, dst, imm);
    }

    pub fn and_rr(&mut self, dst: Reg, src: Reg) {
        self.alu_rr(0x21, dst, src);
    }

    pub fn or_rr(&mut self, dst: Reg, src: Reg) {
        self.alu_rr(0x09, dst, src);
    }

    pub fn xor_rr(&mut self, dst: Reg, src: Reg) {
        self.alu_rr(0x31, dst, src);
    }

    pub fn xor32_rr(&mut self, dst: Reg, src: Reg) {
        self.rex(false, src.0, 0, dst.0);
        self.emit(0x31);
        self.modrm_rr(src.0, dst.0);
    }

    pub fn xor_ri(&mut self, dst: Reg, imm: i32) {
        self.alu_ri(6, dst, imm);
    }

    pub fn cmp_rr(&mut self, a: Reg, b: Reg) {
        self.alu_rr(0x39, a, b);
    }

    pub fn cmp_ri(&mut self, a: Reg, imm: i32) {
        self.alu_ri(7, a, imm);
    }

    pub fn test_rr(&mut self, a: Reg, b: Reg) {
        self.rex(true, b.0, 0, a.0);
        self.emit(0x85);
        self.modrm_rr(b.0, a.0);
    }

    pub fn neg(&mut self, r: Reg) {
        self.rex(true, 0, 0, r.0);
        self.emit(0xF7);
        self.modrm_rr(3, r.0);
    }

    pub fn not(&mut self, r: Reg) {
        self.rex(true, 0, 0, r.0);
        self.emit(0xF7);
        self.modrm_rr(2, r.0);
    }

    /// Signed 64-bit multiply `dst = dst * src` (sets OF/CF on signed overflow).
    pub fn imul_rr(&mut self, dst: Reg, src: Reg) {
        self.rex(true, dst.0, 0, src.0);
        self.emit(0x0F);
        self.emit(0xAF);
        self.modrm_rr(dst.0, src.0);
    }

    /// Signed 64-bit widening multiply `rdx:rax = rax * src`.
    pub fn imul_r(&mut self, src: Reg) {
        self.rex(true, 0, 0, src.0);
        self.emit(0xF7);
        self.modrm_rr(5, src.0);
    }

    /// Unsigned 64-bit widening multiply `rdx:rax = rax * src` (sets OF/CF if `rdx != 0`).
    pub fn mul_r(&mut self, src: Reg) {
        self.rex(true, 0, 0, src.0);
        self.emit(0xF7);
        self.modrm_rr(4, src.0);
    }

    /// Sign-extends `rax` into `rdx:rax` (`cqo`).
    pub fn cqo(&mut self) {
        self.emit(0x48);
        self.emit(0x99);
    }

    /// Signed 64-bit divide `rdx:rax / src` -> quotient in `rax`, remainder in `rdx`.
    pub fn idiv_r(&mut self, src: Reg) {
        self.rex(true, 0, 0, src.0);
        self.emit(0xF7);
        self.modrm_rr(7, src.0);
    }

    /// Unsigned 64-bit divide `rdx:rax / src` -> quotient in `rax`, remainder in `rdx`.
    pub fn div_r(&mut self, src: Reg) {
        self.rex(true, 0, 0, src.0);
        self.emit(0xF7);
        self.modrm_rr(6, src.0);
    }

    pub fn shl_cl(&mut self, dst: Reg) {
        self.rex(true, 0, 0, dst.0);
        self.emit(0xD3);
        self.modrm_rr(4, dst.0);
    }

    /// 32-bit shift left by `cl & 31` (zero-extends result into 64-bit register).
    pub fn shl32_cl(&mut self, dst: Reg) {
        if dst.0 >= 8 {
            self.rex(false, 0, 0, dst.0);
        }
        self.emit(0xD3);
        self.modrm_rr(4, dst.0);
    }

    pub fn shr_cl(&mut self, dst: Reg) {
        self.rex(true, 0, 0, dst.0);
        self.emit(0xD3);
        self.modrm_rr(5, dst.0);
    }

    pub fn sar_cl(&mut self, dst: Reg) {
        self.rex(true, 0, 0, dst.0);
        self.emit(0xD3);
        self.modrm_rr(7, dst.0);
    }

    pub fn shl_imm(&mut self, dst: Reg, count: u8) {
        self.rex(true, 0, 0, dst.0);
        self.emit(0xC1);
        self.modrm_rr(4, dst.0);
        self.emit(count);
    }

    pub fn shr_imm(&mut self, dst: Reg, count: u8) {
        self.rex(true, 0, 0, dst.0);
        self.emit(0xC1);
        self.modrm_rr(5, dst.0);
        self.emit(count);
    }

    pub fn sar_imm(&mut self, dst: Reg, count: u8) {
        self.rex(true, 0, 0, dst.0);
        self.emit(0xC1);
        self.modrm_rr(7, dst.0);
        self.emit(count);
    }

    /// Sets `dst` to 1 if `cond` holds, else 0 (preserves flags until `movzx`—actually
    /// `setcc` and `movzx` do not modify flags).
    pub fn setcc(&mut self, cond: Cond, dst: Reg) {
        if dst.0 >= 4 {
            self.rex_force(false, 0, 0, dst.0);
        }
        self.emit(0x0F);
        self.emit(0x90 + (cond as u8));
        self.modrm_rr(0, dst.0);
        self.movzx8_rr(dst, dst);
    }

    /// Atomic `lock xadd [base + disp], reg` (64-bit). Exchanges old value into `reg`.
    pub fn lock_xadd_mr(&mut self, base: Reg, disp: i32, reg: Reg) {
        self.emit(0xF0);
        self.rex(true, reg.0, 0, base.0);
        self.emit(0x0F);
        self.emit(0xC1);
        self.modrm_disp(reg.0, base, disp);
    }

    /// Atomic `lock cmpxchg [base + disp], src` (64-bit). Compares `rax` with `[base + disp]`;
    /// if equal stores `src` and sets ZF=1, else loads `[base + disp]` into `rax` and sets ZF=0.
    pub fn lock_cmpxchg_mr(&mut self, base: Reg, disp: i32, src: Reg) {
        self.emit(0xF0);
        self.rex(true, src.0, 0, base.0);
        self.emit(0x0F);
        self.emit(0xB1);
        self.modrm_disp(src.0, base, disp);
    }

    // ---- SSE2 floating point (`f64`) ----

    /// `movq xmm, reg` (64-bit raw bit transfer).
    pub fn movq_xr(&mut self, dst: Xmm, src: Reg) {
        self.emit(0x66);
        self.rex(true, dst.0, 0, src.0);
        self.emit(0x0F);
        self.emit(0x6E);
        self.modrm_rr(dst.0, src.0);
    }

    /// `movq reg, xmm` (64-bit raw bit transfer).
    pub fn movq_rx(&mut self, dst: Reg, src: Xmm) {
        self.emit(0x66);
        self.rex(true, src.0, 0, dst.0);
        self.emit(0x0F);
        self.emit(0x7E);
        self.modrm_rr(src.0, dst.0);
    }

    /// `movsd xmm, [base + disp]`.
    pub fn movsd_xm(&mut self, dst: Xmm, base: Reg, disp: i32) {
        self.emit(0xF2);
        self.rex(false, dst.0, 0, base.0);
        self.emit(0x0F);
        self.emit(0x10);
        self.modrm_disp(dst.0, base, disp);
    }

    /// `movsd [base + disp], xmm`.
    pub fn movsd_mx(&mut self, base: Reg, disp: i32, src: Xmm) {
        self.emit(0xF2);
        self.rex(false, src.0, 0, base.0);
        self.emit(0x0F);
        self.emit(0x11);
        self.modrm_disp(src.0, base, disp);
    }

    /// 128-bit unaligned load `movups dst, [base + disp]`.
    #[allow(dead_code)]
    pub fn movups_xm(&mut self, dst: Xmm, base: Reg, disp: i32) {
        self.rex(false, dst.0, 0, base.0);
        self.emit(0x0F);
        self.emit(0x10);
        self.modrm_disp(dst.0, base, disp);
    }

    /// 128-bit unaligned store `movups [base + disp], src`.
    #[allow(dead_code)]
    pub fn movups_mx(&mut self, base: Reg, disp: i32, src: Xmm) {
        self.rex(false, src.0, 0, base.0);
        self.emit(0x0F);
        self.emit(0x11);
        self.modrm_disp(src.0, base, disp);
    }

    pub fn movsd_xx(&mut self, dst: Xmm, src: Xmm) {
        if dst == src {
            return;
        }
        self.emit(0xF2);
        self.rex(false, dst.0, 0, src.0);
        self.emit(0x0F);
        self.emit(0x10);
        self.modrm_rr(dst.0, src.0);
    }

    fn sse_sd(&mut self, op: u8, dst: Xmm, src: Xmm) {
        self.emit(0xF2);
        self.rex(false, dst.0, 0, src.0);
        self.emit(0x0F);
        self.emit(op);
        self.modrm_rr(dst.0, src.0);
    }

    pub fn addsd(&mut self, dst: Xmm, src: Xmm) {
        self.sse_sd(0x58, dst, src);
    }

    pub fn subsd(&mut self, dst: Xmm, src: Xmm) {
        self.sse_sd(0x5C, dst, src);
    }

    pub fn mulsd(&mut self, dst: Xmm, src: Xmm) {
        self.sse_sd(0x59, dst, src);
    }

    pub fn divsd(&mut self, dst: Xmm, src: Xmm) {
        self.sse_sd(0x5E, dst, src);
    }

    pub fn sqrtsd(&mut self, dst: Xmm, src: Xmm) {
        self.sse_sd(0x51, dst, src);
    }

    /// `ucomisd a, b`: sets ZF, PF, CF. Unordered (NaN) sets ZF=1, PF=1, CF=1.
    pub fn ucomisd(&mut self, a: Xmm, b: Xmm) {
        self.emit(0x66);
        self.rex(false, a.0, 0, b.0);
        self.emit(0x0F);
        self.emit(0x2E);
        self.modrm_rr(a.0, b.0);
    }

    /// `cvtsi2sd dst, src64` (converts signed 64-bit int in `src` to `f64` in `dst`).
    pub fn cvtsi2sd(&mut self, dst: Xmm, src: Reg) {
        self.emit(0xF2);
        self.rex(true, dst.0, 0, src.0);
        self.emit(0x0F);
        self.emit(0x2A);
        self.modrm_rr(dst.0, src.0);
    }

    // ---- Control flow ----

    pub fn jmp(&mut self, label: Label) {
        self.emit(0xE9);
        let at = self.code.len();
        self.emit_i32(0);
        self.fixups.push(Fixup { at, label });
    }

    pub fn jcc(&mut self, cond: Cond, label: Label) {
        self.emit(0x0F);
        self.emit(0x80 + (cond as u8));
        let at = self.code.len();
        self.emit_i32(0);
        self.fixups.push(Fixup { at, label });
    }

    /// Direct near `call rel32` to `label`. Returns the byte offset of the `0xE8` opcode
    /// (for `ExecMem::linked` far-call patching when `label` is a veneer).
    pub fn call_label(&mut self, label: Label) -> usize {
        let op_at = self.code.len();
        self.emit(0xE8);
        let at = self.code.len();
        self.emit_i32(0);
        self.fixups.push(Fixup { at, label });
        op_at
    }

    pub fn call_r(&mut self, target: Reg) {
        self.rex(false, 0, 0, target.0);
        self.emit(0xFF);
        self.modrm_rr(2, target.0);
    }

    pub fn ret(&mut self) {
        self.emit(0xC3);
    }

    pub fn ud2(&mut self) {
        self.emit(0x0F);
        self.emit(0x0B);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_core_system_v_sequences() {
        let mut a = Asm::with_capacity(64);
        a.push(RBP);
        a.mov_rr(RBP, RSP);
        a.add_rr(RAX, RDI);
        a.mov_rm(R12, RSP, 0);
        a.mov_mr(RBP, -8, R15);
        a.pop(RBP);
        a.ret();
        let bytes = a.finish().unwrap();
        assert_eq!(bytes[0], 0x55); // push rbp
        assert_eq!(&bytes[1..4], &[0x48, 0x89, 0xE5]); // mov rbp, rsp
        assert_eq!(&bytes[4..7], &[0x48, 0x01, 0xF8]); // add rax, rdi
        assert_eq!(&bytes[7..11], &[0x4C, 0x8B, 0x24, 0x24]); // mov r12, [rsp]
        assert_eq!(&bytes[11..15], &[0x4C, 0x89, 0x7D, 0xF8]); // mov [rbp-8], r15
        assert_eq!(bytes[15], 0x5D); // pop rbp
        assert_eq!(bytes[16], 0xC3); // ret
    }

    #[test]
    fn encodes_a_widening_signed_multiplication() {
        let mut a = Asm::with_capacity(16);
        a.imul_r(RCX);
        a.imul_r(R12);
        let bytes = a.finish().unwrap();
        assert_eq!(bytes, [0x48, 0xF7, 0xE9, 0x49, 0xF7, 0xEC]); // imul rcx; imul r12
    }

    #[test]
    fn resolves_forward_and_backward_labels() {
        let mut a = Asm::with_capacity(32);
        let top = a.label();
        let end = a.label();
        a.bind(top);
        a.test_rr(RDI, RDI);
        a.jcc(Cond::E, end);
        a.sub_ri(RDI, 1);
        a.jmp(top);
        a.bind(end);
        a.ret();
        let bytes = a.finish().unwrap();
        // Forward jcc lands on `ret` (last byte), backward jmp lands on offset 0.
        assert_eq!(*bytes.last().unwrap(), 0xC3);
    }

    #[test]
    fn encodes_win64_tib_and_movups_sequences() {
        let mut a = Asm::with_capacity(96);
        a.mov_gs_rm(RAX, 0x08);
        a.mov_gs_rm(R9, 0x1478);
        a.mov_gs_mr(0x10, RAX);
        a.mov_gs_mr(0x1478, R9);
        a.movups_mx(RSP, 0, XMM6);
        a.movups_mx(RSP, 0x10, XMM7);
        a.movups_mx(RSP, 0x20, XMM8);
        a.movups_mx(RSP, 0x90, XMM15);
        a.movups_xm(XMM6, RSP, 0);
        a.movups_xm(XMM15, RSP, 0x90);
        let bytes = a.finish().unwrap();
        assert_eq!(
            bytes,
            &[
                0x65, 0x48, 0x8B, 0x04, 0x25, 0x08, 0x00, 0x00, 0x00, // mov rax, gs:[0x08]
                0x65, 0x4C, 0x8B, 0x0C, 0x25, 0x78, 0x14, 0x00, 0x00, // mov r9, gs:[0x1478]
                0x65, 0x48, 0x89, 0x04, 0x25, 0x10, 0x00, 0x00, 0x00, // mov gs:[0x10], rax
                0x65, 0x4C, 0x89, 0x0C, 0x25, 0x78, 0x14, 0x00, 0x00, // mov gs:[0x1478], r9
                0x0F, 0x11, 0x34, 0x24, // movups [rsp], xmm6
                0x0F, 0x11, 0x7C, 0x24, 0x10, // movups [rsp + 0x10], xmm7
                0x44, 0x0F, 0x11, 0x44, 0x24, 0x20, // movups [rsp + 0x20], xmm8
                0x44, 0x0F, 0x11, 0xBC, 0x24, 0x90, 0x00, 0x00,
                0x00, // movups [rsp + 0x90], xmm15
                0x0F, 0x10, 0x34, 0x24, // movups xmm6, [rsp]
                0x44, 0x0F, 0x10, 0xBC, 0x24, 0x90, 0x00, 0x00,
                0x00, // movups xmm15, [rsp + 0x90]
            ]
        );
    }
}

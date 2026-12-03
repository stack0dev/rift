//! Switching a thread from one stack to another: the two routines a stack run
//! (`tasks::StackRun`) needs to be suspended on one thread and resumed on another.
//!
//! `switch(save, to, message)` saves the registers the platform calling convention keeps
//! across a call (`x19`..`x28`, `fp`, `lr`, `d8`..`d15` on arm64; `rbp`, `rbx`,
//! `r12`..`r15` on System V x86_64; `rbp`, `rbx`, `rdi`, `rsi`, `r12`..`r15`,
//! `xmm6`..`xmm15`, and the TIB stack bounds `gs:[0x08]`/`gs:[0x10]`/`gs:[0x1478]` on
//! Win64 x86_64) on the stack it is called on, stores that stack's `sp` at `save`, loads
//! `sp` from `to`, restores the registers saved there, and returns `message` on the other
//! stack: from the `switch` that saved them, or, on a stack `prepare` made, into
//! `entry(arg, message)`.
//!
//! So a stack holds all a suspended computation needs: its frames and, at the `sp`
//! stored for it, the registers of the call of `switch` it is suspended in. Nothing of it
//! is on the thread that ran it, and any thread may switch to it.

use std::sync::OnceLock;

#[cfg(target_arch = "aarch64")]
use super::arm64::{Asm, D, X};
use super::mem::ExecMem;
#[cfg(target_arch = "x86_64")]
use super::x64::{
    Asm, R8, R9, R10, R12, R13, R14, R15, RAX, RBP, RBX, RCX, RDI, RDX, RSI, RSP, XMM6, XMM7, XMM8,
    XMM9, XMM10, XMM11, XMM12, XMM13, XMM14, XMM15, Xmm,
};

/// What `prepare` starts on a new stack: `arg`, and the `message` of the first `switch`
/// to it. It never returns; it ends by switching to another stack for good.
pub type Entry = unsafe extern "C" fn(arg: *mut (), message: u64) -> !;

type SwitchFn = unsafe extern "C" fn(save: *mut u64, to: u64, message: u64) -> u64;

#[cfg(target_arch = "aarch64")]
mod arch {
    use super::*;
    /// The pairs of registers `switch` pushes, in order. The last pair pushed is at the
    /// lowest address, the `sp` it stores.
    const SAVED_X: [(u8, u8); 6] = [(29, 30), (19, 20), (21, 22), (23, 24), (25, 26), (27, 28)];
    const SAVED_D: [(u8, u8); 4] = [(8, 9), (10, 11), (12, 13), (14, 15)];
    pub const SAVED_BYTES: usize = 16 * (SAVED_X.len() + SAVED_D.len());
    const PAIRS: usize = SAVED_X.len() + SAVED_D.len();
    const WORD_X19: usize = 2 * (PAIRS - 2);
    const WORD_X20: usize = WORD_X19 + 1;
    const WORD_FP: usize = 2 * (PAIRS - 1);
    const WORD_LR: usize = WORD_FP + 1;

    pub fn build() -> Option<(ExecMem, usize)> {
        let mut a = Asm::with_capacity(48);
        for &(r1, r2) in &SAVED_X {
            a.push_x(X(r1), X(r2));
        }
        for &(d1, d2) in &SAVED_D {
            a.push_d(D(d1), D(d2));
        }
        a.mov_from_sp(X(9));
        a.str_x(X(9), X(0), 0);
        a.mov_to_sp(X(1));
        for &(d1, d2) in SAVED_D.iter().rev() {
            a.pop_d(D(d1), D(d2));
        }
        for &(r1, r2) in SAVED_X.iter().rev() {
            a.pop_x(X(r1), X(r2));
        }
        a.mov(X(0), X(2));
        a.ret();
        let start = a.position();
        a.mov(X(1), X(0));
        a.mov(X(0), X(20));
        a.blr(X(19));
        a.brk(1);
        let words = a.finish()?;
        Some((ExecMem::linked(&words, &[])?, start))
    }

    pub fn fill_initial(
        words: &mut [u64; SAVED_BYTES / 8],
        entry: u64,
        arg: u64,
        start_addr: u64,
        _top: *mut u8,
    ) {
        words[WORD_X19] = entry;
        words[WORD_X20] = arg;
        words[WORD_FP] = 0;
        words[WORD_LR] = start_addr;
    }
}

#[cfg(all(target_arch = "x86_64", not(target_os = "windows")))]
mod arch {
    use super::*;
    /// System V AMD64 callee-saved GPRs pushed by `switch` plus the return address:
    /// `[sp + 0]=r15, [8]=r14, [16]=r13, [24]=r12, [32]=rbx, [40]=rbp, [48]=rip`.
    /// When `switch` pops those 6 regs and `ret`s into `start`, `rsp == top` (16-byte aligned),
    /// matching the ABI precondition right before `call r12`.
    pub const SAVED_BYTES: usize = 56;
    const WORD_R13: usize = 2; // arg
    const WORD_R12: usize = 3; // entry
    const WORD_RBP: usize = 5; // 0 (ends backtrace)
    const WORD_RIP: usize = 6; // start trampoline

    pub fn build() -> Option<(ExecMem, usize)> {
        let mut a = Asm::with_capacity(64);
        // `switch(rdi=save, rsi=to, rdx=message) -> rax`:
        a.push(RBP);
        a.push(RBX);
        a.push(R12);
        a.push(R13);
        a.push(R14);
        a.push(R15);
        a.mov_mr(RDI, 0, RSP);
        a.mov_rr(RSP, RSI);
        a.pop(R15);
        a.pop(R14);
        a.pop(R13);
        a.pop(R12);
        a.pop(RBX);
        a.pop(RBP);
        a.mov_rr(RAX, RDX);
        a.ret();
        // Start trampoline: entered via `ret` with `rsp == top` (16-byte aligned),
        // `r12 = entry`, `r13 = arg`, `rax = message`.
        let start = a.position();
        a.mov_rr(RDI, R13);
        a.mov_rr(RSI, RAX);
        a.call_r(R12);
        a.ud2();
        let bytes = a.finish()?;
        Some((ExecMem::linked(&bytes, &[])?, start))
    }

    pub fn fill_initial(
        words: &mut [u64; SAVED_BYTES / 8],
        entry: u64,
        arg: u64,
        start_addr: u64,
        _top: *mut u8,
    ) {
        words[WORD_R12] = entry;
        words[WORD_R13] = arg;
        words[WORD_RBP] = 0;
        words[WORD_RIP] = start_addr;
    }
}

/// Win64 x86_64 stack-switch encoder and frame layout. Compiled on all `x86_64` targets
/// so unit tests can verify the emitted machine code even when running on Linux/macOS.
#[cfg(target_arch = "x86_64")]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
mod win64 {
    use super::*;

    /// Win64 saved frame layout (256 bytes, 32 qwords, 16-byte aligned):
    /// - `[sp +   0]`: `gs:[0x08]` (`NT_TIB.StackBase`)
    /// - `[sp +   8]`: `gs:[0x10]` (`NT_TIB.StackLimit`)
    /// - `[sp +  16]`: `gs:[0x1478]` (`TEB.DeallocationStack`)
    /// - `[sp +  24 .. sp + 184)`: `xmm6..xmm15` (10 × 16 bytes via `movups`)
    /// - `[sp + 184]`: `r15`
    /// - `[sp + 192]`: `r14`
    /// - `[sp + 200]`: `r13` (`arg`)
    /// - `[sp + 208]`: `r12` (`entry`)
    /// - `[sp + 216]`: `rsi`
    /// - `[sp + 224]`: `rdi`
    /// - `[sp + 232]`: `rbx`
    /// - `[sp + 240]`: `rbp` (`0`, ends backtrace)
    /// - `[sp + 248]`: `rip` (`start` trampoline)
    ///
    /// When `switch` restores the frame and `ret`s into `start`, `rsp == top` (16-byte
    /// aligned). `start` then subtracts 32 bytes of mandatory Win64 shadow space so `rsp`
    /// remains 16-byte aligned immediately before `call r12`.
    pub const SAVED_BYTES: usize = 256;
    pub const TIB_STACK_BASE: i32 = 0x08;
    pub const TIB_STACK_LIMIT: i32 = 0x10;
    pub const TIB_DEALLOCATION_STACK: i32 = 0x1478;
    const XMM_AREA_BYTES: i32 = 24 + 10 * 16;
    const SAVED_XMM: [Xmm; 10] = [
        XMM6, XMM7, XMM8, XMM9, XMM10, XMM11, XMM12, XMM13, XMM14, XMM15,
    ];
    pub const WORD_STACK_BASE: usize = 0;
    pub const WORD_STACK_LIMIT: usize = 1;
    pub const WORD_DEALLOCATION_STACK: usize = 2;
    pub const WORD_R13: usize = 25;
    pub const WORD_R12: usize = 26;
    pub const WORD_RBP: usize = 30;
    pub const WORD_RIP: usize = 31;

    pub fn build_bytes() -> Option<(Vec<u8>, usize)> {
        let mut a = Asm::with_capacity(256);
        // `switch(rcx=save, rdx=to, r8=message) -> rax`:
        a.push(RBP);
        a.push(RBX);
        a.push(RDI);
        a.push(RSI);
        a.push(R12);
        a.push(R13);
        a.push(R14);
        a.push(R15);
        a.sub_ri(RSP, XMM_AREA_BYTES);
        for (i, &xmm) in SAVED_XMM.iter().enumerate() {
            a.movups_mx(RSP, 24 + (i as i32) * 16, xmm);
        }
        a.mov_gs_rm(RAX, TIB_STACK_BASE);
        a.mov_mr(RSP, 0, RAX);
        a.mov_gs_rm(R9, TIB_STACK_LIMIT);
        a.mov_mr(RSP, 8, R9);
        a.mov_gs_rm(R10, TIB_DEALLOCATION_STACK);
        a.mov_mr(RSP, 16, R10);
        a.mov_mr(RCX, 0, RSP);
        a.mov_rr(RSP, RDX);
        a.mov_rm(RAX, RSP, 0);
        a.mov_gs_mr(TIB_STACK_BASE, RAX);
        a.mov_rm(R9, RSP, 8);
        a.mov_gs_mr(TIB_STACK_LIMIT, R9);
        a.mov_rm(R10, RSP, 16);
        a.mov_gs_mr(TIB_DEALLOCATION_STACK, R10);
        for (i, &xmm) in SAVED_XMM.iter().enumerate().rev() {
            a.movups_xm(xmm, RSP, 24 + (i as i32) * 16);
        }
        a.add_ri(RSP, XMM_AREA_BYTES);
        a.pop(R15);
        a.pop(R14);
        a.pop(R13);
        a.pop(R12);
        a.pop(RSI);
        a.pop(RDI);
        a.pop(RBX);
        a.pop(RBP);
        a.mov_rr(RAX, R8);
        a.ret();
        // Start trampoline: entered via `ret` with `rsp == top` (16-byte aligned),
        // `r12 = entry`, `r13 = arg`, `rax = message`.
        let start = a.position();
        a.mov_rr(RCX, R13);
        a.mov_rr(RDX, RAX);
        a.sub_ri(RSP, 32);
        a.call_r(R12);
        a.ud2();
        let bytes = a.finish()?;
        Some((bytes, start))
    }

    pub fn fill_initial_bounds(
        words: &mut [u64; SAVED_BYTES / 8],
        entry: u64,
        arg: u64,
        start_addr: u64,
        top: u64,
        low: u64,
    ) {
        words[WORD_STACK_BASE] = top;
        words[WORD_STACK_LIMIT] = low;
        words[WORD_DEALLOCATION_STACK] = low;
        words[WORD_R12] = entry;
        words[WORD_R13] = arg;
        words[WORD_RBP] = 0;
        words[WORD_RIP] = start_addr;
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "windows"))]
mod arch {
    use super::*;
    pub const SAVED_BYTES: usize = win64::SAVED_BYTES;

    pub fn build() -> Option<(ExecMem, usize)> {
        let (bytes, start) = win64::build_bytes()?;
        Some((ExecMem::linked(&bytes, &[])?, start))
    }

    pub fn fill_initial(
        words: &mut [u64; SAVED_BYTES / 8],
        entry: u64,
        arg: u64,
        start_addr: u64,
        top: *mut u8,
    ) {
        let low = super::super::mem::stack_low(top) as u64;
        win64::fill_initial_bounds(words, entry, arg, start_addr, top as u64, low);
    }
}

/// The mapping of the two routines, and the unit offset where the second starts.
struct Code {
    mem: ExecMem,
    start: usize,
}

fn code() -> Option<&'static Code> {
    static CODE: OnceLock<Option<Code>> = OnceLock::new();
    CODE.get_or_init(|| {
        let (mem, start) = arch::build()?;
        Some(Code { mem, start })
    })
    .as_ref()
}

/// Whether this process can switch stacks: the system gave executable memory for the
/// routines.
pub fn available() -> bool {
    code().is_some()
}

/// Makes the stack whose highest address is `top` start `entry(arg, message)` at the
/// first `switch` to the `sp` this returns.
///
/// # Safety
///
/// `top` is 16-byte aligned, and the `SAVED_BYTES` below it are memory of a stack that
/// nothing else uses. `available()` is true.
pub unsafe fn prepare(top: *mut u8, entry: Entry, arg: *mut ()) -> u64 {
    let code = code().expect("the routines are mapped");
    debug_assert!((top as usize).is_multiple_of(16));
    let mut words = [0u64; arch::SAVED_BYTES / 8];
    arch::fill_initial(
        &mut words,
        entry as usize as u64,
        arg as u64,
        code.mem.address(code.start) as u64,
        top,
    );
    let sp = top.wrapping_sub(arch::SAVED_BYTES) as *mut u64;
    // SAFETY: the caller gives the `SAVED_BYTES` below `top`, which are 8-byte aligned
    // since `top` is 16-byte aligned and `SAVED_BYTES` is a multiple of 8.
    unsafe {
        for (i, w) in words.into_iter().enumerate() {
            sp.add(i).write(w);
        }
    }
    sp as u64
}

/// Builds the initial `SAVED_BYTES` frame for a stack whose highest address is `top` in a
/// heap buffer without touching the stack slot itself (`Plan 090 Step 3`). Returns the
/// initial `sp` and the buffer to copy into `[sp .. top)` when the task first enters its
/// slot.
pub fn prepare_saved(top: *mut u8, entry: Entry, arg: *mut ()) -> (u64, Box<[u8]>) {
    let code = code().expect("the routines are mapped");
    debug_assert!((top as usize).is_multiple_of(16));
    let mut words = [0u64; arch::SAVED_BYTES / 8];
    arch::fill_initial(
        &mut words,
        entry as usize as u64,
        arg as u64,
        code.mem.address(code.start) as u64,
        top,
    );
    let mut bytes = Vec::with_capacity(arch::SAVED_BYTES);
    for w in words {
        bytes.extend_from_slice(&w.to_ne_bytes());
    }
    (
        top.wrapping_sub(arch::SAVED_BYTES) as u64,
        bytes.into_boxed_slice(),
    )
}

/// Saves this stack's registers on it, stores its `sp` at `save`, and continues on the
/// stack whose `sp` is `to`, which gets `message`. Returns the message of the `switch`
/// that later continues on this stack.
///
/// # Safety
///
/// `available()` is true. `to` is the `sp` a `switch` stored for a stack suspended in it,
/// or one `prepare` returned and no `switch` used yet; that stack's memory is alive and
/// nothing runs on it. `save` is valid for a write. Every frame on this stack stays as it
/// is, and alive, until a `switch` continues on it, which happens at most once for each
/// time it was suspended. No panic unwinds out of the code that runs on the other stack
/// into this call: the entry of a stack catches every panic (it is `extern "C"`, so a
/// panic that escapes it aborts).
pub unsafe fn switch(save: *mut u64, to: u64, message: u64) -> u64 {
    let code = code().expect("the routines are mapped");
    // SAFETY: word 0 of the mapping is `switch`, which follows `SwitchFn`: it keeps every
    // register the convention asks a function to keep (it restores the other stack's,
    // which a `switch` saved, or `prepare`'s zeros, and the entry starts as a new call),
    // and `sp` is 16-byte aligned on both stacks.
    let f = unsafe { std::mem::transmute::<*const u8, SwitchFn>(code.mem.address(0)) };
    // SAFETY: as the caller guarantees.
    unsafe { f(save, to, message) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::mem::Stack;

    /// Where a test's two stacks keep each other's `sp`, and what the stack counted.
    struct Pair {
        main: u64,
        other: u64,
        seen: Vec<u64>,
    }

    unsafe extern "C" fn counts(arg: *mut (), first: u64) -> ! {
        let pair = arg as *mut Pair;
        let mut message = first;
        loop {
            // SAFETY: `arg` is the `Pair` the test holds, which it does not touch while
            // this stack runs.
            unsafe {
                (*pair).seen.push(message);
                let back = (*pair).main;
                message = switch(&raw mut (*pair).other, back, message * 2);
            }
        }
    }

    #[test]
    fn a_stack_switched_to_runs_and_switches_back_with_its_registers_kept() {
        let stack = Stack::new(1 << 20).unwrap();
        let mut pair = Pair {
            main: 0,
            other: 0,
            seen: Vec::new(),
        };
        let p = &raw mut pair;
        // SAFETY: the stack is new and used by nothing else; `counts` keeps to `Pair`.
        unsafe { (*p).other = prepare(stack.top(), counts, p as *mut ()) };
        let kept = std::hint::black_box(0x1234_5678_u64);
        let f = std::hint::black_box(2.5_f64);
        for k in 1..=5 {
            // SAFETY: `other` is the `sp` the other stack was suspended at.
            let back = unsafe { switch(&raw mut (*p).main, (*p).other, k) };
            assert_eq!(back, 2 * k);
        }
        assert_eq!(std::hint::black_box(kept), 0x1234_5678);
        assert_eq!(std::hint::black_box(f), 2.5);
        // SAFETY: the other stack is suspended and touches `pair` no more.
        assert_eq!(unsafe { &(*p).seen }, &[1, 2, 3, 4, 5]);
        // The other stack stays suspended in `switch`; its frames own nothing.
        drop(stack);
    }

    #[test]
    fn a_stack_suspended_on_one_thread_is_resumed_on_another() {
        struct Shared(Pair, Stack);
        // SAFETY: the test hands the pair and the stack from one thread to the next with
        // `join`, and only one thread uses them at a time.
        unsafe impl Send for Shared {}
        let stack = Stack::new(1 << 20).unwrap();
        let mut shared = Box::new(Shared(
            Pair {
                main: 0,
                other: 0,
                seen: Vec::new(),
            },
            stack,
        ));
        let top = shared.1.top();
        let p = &raw mut shared.0;
        // SAFETY: as in the test above.
        unsafe { (*p).other = prepare(top, counts, p as *mut ()) };
        for k in 1..=4u64 {
            shared = std::thread::spawn(move || {
                let p = &raw mut shared.0;
                // SAFETY: the other stack is suspended, and this thread alone uses it.
                let back = unsafe { switch(&raw mut (*p).main, (*p).other, k) };
                assert_eq!(back, 2 * k);
                shared
            })
            .join()
            .unwrap();
        }
        assert_eq!(shared.0.seen, [1, 2, 3, 4]);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn win64_switch_code_builds_and_preserves_abi_layout() {
        let (bytes, start) = win64::build_bytes().expect("win64 switch code assembles");
        assert!(start > 0 && start < bytes.len());
        // Switch body ends with `mov rax, r8; ret` (`4C 89 C0 C3`).
        assert_eq!(&bytes[start - 4..start], &[0x4C, 0x89, 0xC0, 0xC3]);
        // Start trampoline: `mov rcx, r13; mov rdx, rax; sub rsp, 32; call r12; ud2`.
        assert_eq!(
            &bytes[start..],
            &[
                0x4C, 0x89, 0xE9, // mov rcx, r13
                0x48, 0x89, 0xC2, // mov rdx, rax
                0x48, 0x83, 0xEC, 0x20, // sub rsp, 32 (Win64 shadow space)
                0x41, 0xFF, 0xD4, // call r12
                0x0F, 0x0B, // ud2
            ]
        );
        // Verify TIB `gs:` loads/stores for `StackBase` (0x08), `StackLimit` (0x10),
        // and `DeallocationStack` (0x1478) are present in the switch body.
        let body = &bytes[..start];
        let has_seq = |needle: &[u8]| body.windows(needle.len()).any(|w| w == needle);
        assert!(has_seq(&[
            0x65, 0x48, 0x8B, 0x04, 0x25, 0x08, 0x00, 0x00, 0x00
        ]));
        assert!(has_seq(&[
            0x65, 0x4C, 0x8B, 0x0C, 0x25, 0x10, 0x00, 0x00, 0x00
        ]));
        assert!(has_seq(&[
            0x65, 0x4C, 0x8B, 0x14, 0x25, 0x78, 0x14, 0x00, 0x00
        ]));
        assert!(has_seq(&[
            0x65, 0x48, 0x89, 0x04, 0x25, 0x08, 0x00, 0x00, 0x00
        ]));
        assert!(has_seq(&[
            0x65, 0x4C, 0x89, 0x0C, 0x25, 0x10, 0x00, 0x00, 0x00
        ]));
        assert!(has_seq(&[
            0x65, 0x4C, 0x89, 0x14, 0x25, 0x78, 0x14, 0x00, 0x00
        ]));
        // Verify initial frame layout matches expected TIB and register slots.
        let mut words = [0u64; win64::SAVED_BYTES / 8];
        win64::fill_initial_bounds(
            &mut words,
            0x1111_2222,
            0x3333_4444,
            0x5555_6666,
            0x0020_0000,
            0x0010_0000,
        );
        assert_eq!(words[win64::WORD_STACK_BASE], 0x0020_0000);
        assert_eq!(words[win64::WORD_STACK_LIMIT], 0x0010_0000);
        assert_eq!(words[win64::WORD_DEALLOCATION_STACK], 0x0010_0000);
        assert_eq!(words[win64::WORD_R12], 0x1111_2222);
        assert_eq!(words[win64::WORD_R13], 0x3333_4444);
        assert_eq!(words[win64::WORD_RBP], 0);
        assert_eq!(words[win64::WORD_RIP], 0x5555_6666);
    }
}

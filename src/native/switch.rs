//! Switching a thread from one stack to another: the two routines a stack run
//! (`tasks::StackRun`) needs to be suspended on one thread and resumed on another.
//!
//! `switch(save, to, message)` saves the registers the arm64 calling convention keeps
//! across a call (`x19` to `x28`, `fp`, `lr`, and `d8` to `d15`) on the stack it is
//! called on, stores that stack's `sp` at `save`, loads `sp` from `to`, restores the
//! registers saved there, and returns `message` on the other stack: from the `switch` that
//! saved them, or, on a stack `prepare` made, into `entry(arg, message)`.
//!
//! So a stack holds all a suspended computation needs: its frames and, at the `sp`
//! stored for it, the registers of the call of `switch` it is suspended in. Nothing of it
//! is on the thread that ran it, and any thread may switch to it.

use std::sync::OnceLock;

#[cfg(target_arch = "aarch64")]
use super::arm64::{Asm, D, X};
use super::mem::ExecMem;
#[cfg(target_arch = "x86_64")]
use super::x64::{Asm, R12, R13, R14, R15, RAX, RBP, RBX, RDI, RDX, RSI, RSP};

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

    pub fn fill_initial(words: &mut [u64; SAVED_BYTES / 8], entry: u64, arg: u64, start_addr: u64) {
        words[WORD_X19] = entry;
        words[WORD_X20] = arg;
        words[WORD_FP] = 0;
        words[WORD_LR] = start_addr;
    }
}

#[cfg(target_arch = "x86_64")]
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

    pub fn fill_initial(words: &mut [u64; SAVED_BYTES / 8], entry: u64, arg: u64, start_addr: u64) {
        words[WORD_R12] = entry;
        words[WORD_R13] = arg;
        words[WORD_RBP] = 0;
        words[WORD_RIP] = start_addr;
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
}

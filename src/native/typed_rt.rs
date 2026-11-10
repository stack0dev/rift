//! The context of a call into machine code built from the typed form (`typed.rs`), the
//! runtime functions that code calls, and the one call of its entry stub.
//!
//! The code reads and writes the leading words of the `Context` directly, at the
//! offsets below. The runtime functions turn the context pointer back into a reference
//! to build an error and its call stack. No Rust code reads the machine stack, and no
//! panic unwinds through machine code: each runtime function catches it, and `run`
//! raises it again after the code has returned.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

use super::mem::{Stack, TypedEnter};

/// A `Context` as machine code holds it: an opaque pointer.
///
/// The invariant that makes turning it back into `&mut Context` sound: the code runs
/// only inside `call`, whose caller holds `&mut Context` for the whole call and does not
/// use it until the call returns. The pointer is made from that reference. While the
/// code runs, only the code and the runtime functions in this file use the pointer, one
/// at a time on one thread: the code reads and writes the words before `Context::rust`
/// between runtime calls, when no reference to the context is live, and each runtime
/// function makes a reference that ends when it returns. The context holds no reference
/// to the `Machine`.
pub enum RawContext {}

/// What the code and the runtime functions share during one call.
#[repr(C)]
pub struct Context {
    /// The arguments: the integers and `Bool`s for `x0` to `x7`, then the `F64`s for
    /// `d0` to `d7`, each in order.
    pub args: [u64; 16],
    /// The steps the run may still count. The code keeps it in `x20`.
    pub steps_left: u64,
    /// The calls that may still start. The code keeps it in `x21`.
    pub calls_left: u64,
    /// `x0` and `d0` when the function returned.
    pub result_x: u64,
    pub result_d: u64,
    /// The thread's `sp` while the code runs on its own stack.
    pub saved_sp: u64,
    /// The operands of the integer instruction that stopped the program.
    pub operands: [u64; 2],
    /// The rest is read and written only by Rust code.
    pub rust: Rust,
}

/// The part of a `Context` that only the runtime functions and `run` use.
#[derive(Default)]
pub struct Rust {
    /// A runtime function caught this panic.
    pub panic: Option<Box<dyn Any + Send>>,
}

/// The offset of a word of `Context`, in the 8-byte units of the load and store forms.
const fn word(offset: usize) -> u32 {
    assert!(offset.is_multiple_of(8) && offset / 8 < 4096);
    (offset / 8) as u32
}

pub const ARGS: u32 = word(std::mem::offset_of!(Context, args));
pub const STEPS_LEFT: u32 = word(std::mem::offset_of!(Context, steps_left));
pub const CALLS_LEFT: u32 = word(std::mem::offset_of!(Context, calls_left));
pub const RESULT_X: u32 = word(std::mem::offset_of!(Context, result_x));
pub const RESULT_D: u32 = word(std::mem::offset_of!(Context, result_d));
pub const SAVED_SP: u32 = word(std::mem::offset_of!(Context, saved_sp));
pub const OPERANDS: u32 = word(std::mem::offset_of!(Context, operands));

impl Context {
    pub fn new(args: [u64; 16], steps_left: u64, calls_left: u64) -> Context {
        Context {
            args,
            steps_left,
            calls_left,
            result_x: 0,
            result_d: 0,
            saved_sp: 0,
            operands: [0; 2],
            rust: Rust::default(),
        }
    }
}

/// Runs `f` on the context behind `raw`, and stores a panic in it.
///
/// # Safety
///
/// `raw` is the pointer `call` passed to the code, and the code is still running; see
/// `RawContext`.
unsafe fn with_context<R>(raw: *mut RawContext, f: impl FnOnce(&mut Context) -> R) -> Option<R> {
    // SAFETY: by the invariant on `RawContext`, `raw` comes from the `&mut Context` that
    // `call`'s caller holds and does not use while the code runs, and no other
    // reference to the context is live. The reference ends when this function returns.
    let cx = unsafe { &mut *(raw as *mut Context) };
    match catch_unwind(AssertUnwindSafe(|| f(cx))) {
        Ok(r) => Some(r),
        Err(payload) => {
            // SAFETY: as above; the reference made inside the closure ended with the
            // panic.
            let cx = unsafe { &mut *(raw as *mut Context) };
            cx.rust.panic.get_or_insert(payload);
            None
        }
    }
}

/// Calls the function at `at` through the entry stub `enter` on `stack`, with the
/// arguments and counters in `cx`. Returns the stop flag: 0 when the function
/// returned, else 1.
///
/// # Safety
///
/// `enter` and `at` are code that `typed.rs` generated, from a mapping that stays alive
/// for the call, and `stack` is at least as large as that code needs.
unsafe fn call(enter: TypedEnter, at: *const u8, cx: &mut Context, stack: &mut Stack) -> u64 {
    let raw = cx as *mut Context as *mut RawContext;
    // SAFETY: `raw` comes from `cx`, which this function holds and does not use until
    // the code returns, as `RawContext` requires. The caller guarantees the rest: the
    // stub saves and restores every callee-saved register it changes, switches `sp` to
    // `stack` and back, and returns the stop flag; the functions it calls keep the
    // arm64 calling convention, keep `sp` 16-byte aligned, call only each other and the
    // runtime functions in this file, and fit in `stack`.
    unsafe { enter(raw, at, stack.top()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::arm64::{Asm, Cond, D, SP, X, XZR};
    use crate::native::mem::ExecMem;
    use crate::native::typed::stub;

    /// The stub at word 0, then the code `f` writes, which starts at the returned word.
    fn with_stub(f: impl FnOnce(&mut Asm)) -> (ExecMem, usize) {
        let mut a = Asm::new();
        stub(&mut a);
        let start = a.position();
        f(&mut a);
        let mem = ExecMem::new(&a.finish().unwrap()).unwrap();
        (mem, start)
    }

    fn run(mem: &ExecMem, start: usize, cx: &mut Context, stack: &mut Stack) -> u64 {
        // SAFETY: each test function follows the calling convention, uses less than the
        // stack it gets, and returns.
        unsafe { call(mem.typed_enter(0), mem.address(start), cx, stack) }
    }

    #[test]
    fn the_stub_passes_eight_integers_and_eight_floats_and_gets_both_results_back() {
        let args: [u64; 16] = std::array::from_fn(|i| {
            if i < 8 {
                100 + i as u64
            } else {
                (0.5 + i as f64).to_bits()
            }
        });
        let mut stack = Stack::new(1 << 16).unwrap();
        for k in 0..8u8 {
            // Returns argument `k` of each kind.
            let (mem, start) = with_stub(|a| {
                a.mov(X(0), X(k));
                a.fmov(D(0), D(k));
                a.ret();
            });
            let mut cx = Context::new(args, 7, 9);
            assert_eq!(run(&mem, start, &mut cx, &mut stack), 0);
            assert_eq!(cx.result_x, 100 + k as u64, "{k}");
            assert_eq!(f64::from_bits(cx.result_d), 8.5 + k as f64, "{k}");
            assert_eq!((cx.steps_left, cx.calls_left), (7, 9));
        }
    }

    #[test]
    fn the_stub_keeps_the_counters_in_their_registers_and_returns_the_stop_flag() {
        // steps_left -= 3, calls_left += 1, result = the context pointer, stop flag 1.
        let (mem, start) = with_stub(|a| {
            a.sub_imm(X(20), X(20), 3);
            a.add_imm(X(21), X(21), 1);
            a.mov(X(0), X(19));
            a.movz(X(22), 1, 0);
            a.ret();
        });
        let mut stack = Stack::new(1 << 16).unwrap();
        let mut cx = Context::new([0; 16], 10, 20);
        let address = &cx as *const Context as u64;
        assert_eq!(run(&mem, start, &mut cx, &mut stack), 1);
        assert_eq!((cx.steps_left, cx.calls_left), (7, 21));
        assert_eq!(cx.result_x, address);
    }

    #[test]
    fn code_runs_on_the_stack_it_is_given_and_returns_after_using_1_mb_of_it() {
        let mut stack = Stack::new(2 << 20).unwrap();
        assert!(stack.size() >= 2 << 20);
        let (low, high) = (stack.top() as u64 - stack.size() as u64, stack.top() as u64);
        // Returns `sp` at its start, then writes a word in each of 256 pages below it,
        // and puts `sp` back.
        let (mem, start) = with_stub(|a| {
            let top = a.label();
            a.add_imm(X(0), SP, 0);
            a.movz(X(9), 256, 0);
            a.bind(top);
            a.sub_imm_lsl12(SP, SP, 1);
            a.str_x(XZR, SP, 0);
            a.subs_imm(X(9), X(9), 1);
            a.b_cond(Cond::Ne, top);
            a.add_imm_lsl12(SP, SP, 256);
            a.ret();
        });
        let mut cx = Context::new([0; 16], 0, 0);
        assert_eq!(run(&mem, start, &mut cx, &mut stack), 0);
        let sp = cx.result_x;
        assert!(
            sp > low + (1 << 20) && sp <= high,
            "{sp:x} in {low:x}..{high:x}"
        );
        // The thread's own stack is far from the mapping.
        let here = &stack as *const Stack as u64;
        assert!(!(low..high).contains(&here));
    }

    #[test]
    fn the_stack_has_a_guard_page_below_its_usable_bytes() {
        // `new` fails unless the system made the mapping and the guard page; the guard
        // is the page below the usable bytes, and nothing touches it.
        let stack = Stack::new(1).unwrap();
        assert!(stack.size() >= 1 && stack.size().is_multiple_of(4096));
        assert_eq!(stack.top() as usize % 16, 0);
    }
}

//! Machine code built from the typed form (`src/tir/`).
//!
//! Registers `x19` to `x22` hold the run's state in all of this code and are never used
//! for values: `x19` the context pointer (`typed_rt::Context`), `x20` the steps left,
//! `x21` the calls that may still start, and `x22` the stop flag, which is zero while
//! the program runs. `x18` is never used.

use super::arm64::{Asm, D, X};
use super::typed_rt::{ARGS, CALLS_LEFT, RESULT_D, RESULT_X, SAVED_SP, STEPS_LEFT};

/// The context pointer.
pub const CONTEXT: X = X(19);
/// The steps left.
pub const STEPS: X = X(20);
/// The calls that may still start.
pub const CALLS: X = X(21);
/// The stop flag.
pub const STOP: X = X(22);
/// Holds the address of a function the code calls through a register.
const TARGET: X = X(16);
const SCRATCH: X = X(9);

/// The entry stub, `TypedEnter(cx, at, top)`: saves the registers it changes, switches
/// `sp` to `top`, loads the counters and the arguments from the context, calls `at`,
/// stores the results and the counters, switches back, and returns the stop flag.
pub fn stub(a: &mut Asm) {
    a.push_x(X(29), X(30));
    a.mov_from_sp(X(29));
    a.push_x(CONTEXT, STEPS);
    a.push_x(CALLS, STOP);
    a.mov(CONTEXT, X(0));
    a.mov(TARGET, X(1));
    a.mov_from_sp(SCRATCH);
    a.str_x(SCRATCH, CONTEXT, SAVED_SP);
    a.mov_to_sp(X(2));
    a.ldr_x(STEPS, CONTEXT, STEPS_LEFT);
    a.ldr_x(CALLS, CONTEXT, CALLS_LEFT);
    a.movz(STOP, 0, 0);
    for i in 0..8 {
        a.ldr_x(X(i), CONTEXT, ARGS + i as u32);
    }
    for i in 0..8 {
        a.ldr_d(D(i), CONTEXT, ARGS + 8 + i as u32);
    }
    a.blr(TARGET);
    a.str_x(X(0), CONTEXT, RESULT_X);
    a.str_d(D(0), CONTEXT, RESULT_D);
    a.str_x(STEPS, CONTEXT, STEPS_LEFT);
    a.str_x(CALLS, CONTEXT, CALLS_LEFT);
    a.ldr_x(SCRATCH, CONTEXT, SAVED_SP);
    a.mov_to_sp(SCRATCH);
    a.mov(X(0), STOP);
    a.pop_x(CALLS, STOP);
    a.pop_x(CONTEXT, STEPS);
    a.pop_x(X(29), X(30));
    a.ret();
}

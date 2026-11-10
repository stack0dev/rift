/*
 * Register use and check macros shared by the hand-written programs. Included by the
 * .S files, so it holds only preprocessor macros. `%%` separates two instructions on
 * one line: on arm64 macOS, `;` starts a comment.
 *
 * Two registers hold run state for all Rift code and are kept across Rift calls:
 *
 *   x27  steps left: the step budget. A step is one backward jump or one call,
 *        prelude calls included, as `rift run --max-steps` counts them. The program
 *        stops when the count goes below zero.
 *   x28  nested calls left. Rift allows 100,000 frames with main as the first, so
 *        the entry sets 99,999 and the call that would make frame 100,001 stops the
 *        program. Checked against `rift run`: fib(99999) runs, fib(100000) stops.
 *
 * Both are callee-saved under the arm64 convention, so C code called from Rift code
 * leaves them alone. Everything else follows the normal convention.
 *
 * Variants, each set with -D on the clang command line:
 *   NO_STEPS     no step budget (rule 5)
 *   NO_OVERFLOW  integer + - * without the overflow branch (rule 3)
 *   NO_INDEX     list index without the range check (rule 4)
 *   NO_DEPTH     calls without the depth check (rule 6)
 */

#define STEPS  x27
#define DEPTH  x28

/* Trap codes, passed to rift_trap in w0. */
#define TRAP_OVERFLOW 1
#define TRAP_INDEX    2
#define TRAP_STEPS    3
#define TRAP_DEPTH    4

/* One step: a backward jump or a call. */
#ifdef NO_STEPS
#define STEP
#else
#define STEP \
    subs STEPS, STEPS, #1 %% \
    b.mi Ltrap_steps
#endif

/* At the start of a Rift function: one more nested call. */
#ifdef NO_DEPTH
#define DEPTH_ENTER
#define DEPTH_LEAVE
#else
#define DEPTH_ENTER \
    subs DEPTH, DEPTH, #1 %% \
    b.mi Ltrap_depth
#define DEPTH_LEAVE \
    add DEPTH, DEPTH, #1
#endif

/* dst = lhs + rhs and dst = lhs - rhs for I64; rhs is a register or an immediate.
   Parameter names are long so that they cannot match a part of an instruction. */
#ifdef NO_OVERFLOW
#define ADD_CHECKED(dst, lhs, rhs) add dst, lhs, rhs
#define SUB_CHECKED(dst, lhs, rhs) sub dst, lhs, rhs
#define MUL_CHECKED(dst, lhs, rhs, tmp) mul dst, lhs, rhs
#else
#define ADD_CHECKED(dst, lhs, rhs) \
    adds dst, lhs, rhs %% \
    b.vs Ltrap_overflow
#define SUB_CHECKED(dst, lhs, rhs) \
    subs dst, lhs, rhs %% \
    b.vs Ltrap_overflow
/* dst = lhs * rhs; tmp is a scratch register. The product fits in 64 bits when the
   high half equals the sign of the low half. dst must differ from lhs and rhs. */
#define MUL_CHECKED(dst, lhs, rhs, tmp) \
    mul dst, lhs, rhs %% \
    smulh tmp, lhs, rhs %% \
    cmp tmp, dst, asr #63 %% \
    b.ne Ltrap_overflow
#endif

/* Stops with a trap unless 0 <= index < len. One unsigned compare covers both ends. */
#ifdef NO_INDEX
#define INDEX_CHECK(index, len)
#else
#define INDEX_CHECK(index, len) \
    cmp index, len %% \
    b.hs Ltrap_index
#endif

/* The trap labels. Each calls rift_trap, which prints the error and exits with
   status 1. It does not return. */
#define TRAPS \
Ltrap_overflow: \
    mov w0, #TRAP_OVERFLOW %% \
    b _rift_trap %% \
Ltrap_index: \
    mov w0, #TRAP_INDEX %% \
    b _rift_trap %% \
Ltrap_steps: \
    mov w0, #TRAP_STEPS %% \
    b _rift_trap %% \
Ltrap_depth: \
    mov w0, #TRAP_DEPTH %% \
    b _rift_trap

/* Saves the C caller's x27 and x28 (and x29, x30) and sets the run state: x0 holds the
   step budget, and x28 is set to 99,999 nested calls. The entry stands for main, so
   its own call into Rift code is the first nested call. */
#define ENTER_FROM_C \
    stp x29, x30, [sp, #-32]! %% \
    mov x29, sp %% \
    stp x27, x28, [sp, #16] %% \
    mov STEPS, x0 %% \
    mov DEPTH, #(99999 & 0xffff) %% \
    movk DEPTH, #(99999 >> 16), lsl #16

#define LEAVE_TO_C \
    ldp x27, x28, [sp, #16] %% \
    ldp x29, x30, [sp], #32 %% \
    ret

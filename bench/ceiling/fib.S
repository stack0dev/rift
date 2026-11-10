/*
 * bench/lang/rift/fib.rift as a plain typed compiler would write it:
 *
 *   function fib(n: I64) -> I64 {
 *     if n < 2 {
 *       return n
 *     }
 *     return fib(n - 1) + fib(n - 2)
 *   }
 *
 * n lives in x19 for the whole function. The result of fib(n - 1) is kept in x20
 * across the second call. Both are callee-saved, so the prologue saves them.
 */
#include "rift.h"

    .text
    .p2align 2

/* int64_t fib_entry(int64_t budget, int64_t n): main's call fib(n). */
    .globl _fib_entry
_fib_entry:
    ENTER_FROM_C
    mov x0, x1
    bl _fib
    LEAVE_TO_C

_fib:
    STEP
    DEPTH_ENTER
    stp x29, x30, [sp, #-32]!
    mov x29, sp
    stp x19, x20, [sp, #16]
    mov x19, x0                 // n
    // if n < 2 { return n }
    cmp x19, #2
    b.ge Lfib_else
    mov x0, x19
    b Lfib_return
Lfib_else:
    // return fib(n - 1) + fib(n - 2)
    SUB_CHECKED(x0, x19, #1)
    bl _fib
    mov x20, x0
    SUB_CHECKED(x0, x19, #2)
    bl _fib
    ADD_CHECKED(x0, x20, x0)
Lfib_return:
    ldp x19, x20, [sp, #16]
    ldp x29, x30, [sp], #32
    DEPTH_LEAVE
    ret

/* Test entries: the same check macros on given operands, so the trap paths can be
   reached on purpose. Each returns the result or traps. */
    .globl _fib_test_add
_fib_test_add:
    ADD_CHECKED(x0, x0, x1)
    ret

    .globl _fib_test_sub
_fib_test_sub:
    SUB_CHECKED(x0, x0, x1)
    ret

    TRAPS

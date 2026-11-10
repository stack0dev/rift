/*
 * bench/lang/rift/sieve.rift as a plain typed compiler would write it:
 *
 *   const n = 5000000
 *   var composite: List<Bool> = []
 *   var i = 0
 *   while i <= n {
 *     composite = list_push<Bool>(composite, false)
 *     i = i + 1
 *   }
 *   var count = 0
 *   var p = 2
 *   while p <= n {
 *     if !composite[p] {
 *       count = count + 1
 *       var m = p * p
 *       while m <= n {
 *         composite = list_set<Bool>(composite, m, true)
 *         m = m + p
 *       }
 *     }
 *     p = p + 1
 *   }
 *   print(text_of_int(count))
 *
 * The list has one owner throughout, so it is a byte array changed in place, with no
 * reference count. Its data, length, and capacity live in x19, x20, x21. list_push
 * stores the byte and calls rift_grow_bytes when the list is full. Each prelude call
 * in the source (list_push, list_set) counts one step, as in `rift run`.
 *
 * Locals: n x22, i x23, count x24, p x25, m x26. Every loop tests at the top and
 * jumps back at the bottom.
 *
 * N sets n (5000000 by default), for the larger size.
 */
#include "rift.h"

#ifndef N
#define N 5000000
#endif

    .text
    .p2align 2

/* int64_t sieve_entry(int64_t budget): runs main, returns count. */
    .globl _sieve_entry
_sieve_entry:
    ENTER_FROM_C
    bl _sieve_main
    LEAVE_TO_C

/* main is the first frame: starting it is not a counted call. */
_sieve_main:
    stp x29, x30, [sp, #-96]!
    mov x29, sp
    stp x19, x20, [sp, #16]
    stp x21, x22, [sp, #32]
    stp x23, x24, [sp, #48]
    stp x25, x26, [sp, #64]

    // const n = N
    mov x22, #(N & 0xffff)
    movk x22, #((N >> 16) & 0xffff), lsl #16
    // var composite: List<Bool> = []
    mov x19, #0
    mov x20, #0
    mov x21, #0
    // var i = 0
    mov x23, #0
Lsieve_fill:
    // while i <= n
    cmp x23, x22
    b.gt Lsieve_fill_end
    // composite = list_push<Bool>(composite, false)
    STEP
    cmp x20, x21
    b.ne Lsieve_push_store
    mov x0, x19
    mov x1, x21
    bl _rift_grow_bytes
    mov x19, x0
    mov x21, x1
Lsieve_push_store:
    strb wzr, [x19, x20]
    add x20, x20, #1
    // i = i + 1
    ADD_CHECKED(x23, x23, #1)
    STEP
    b Lsieve_fill
Lsieve_fill_end:

    // var count = 0
    mov x24, #0
    // var p = 2
    mov x25, #2
Lsieve_outer:
    // while p <= n
    cmp x25, x22
    b.gt Lsieve_outer_end
    // if !composite[p]
    INDEX_CHECK(x25, x20)
    ldrb w9, [x19, x25]
    cbnz w9, Lsieve_endif
    // count = count + 1
    ADD_CHECKED(x24, x24, #1)
    // var m = p * p
    MUL_CHECKED(x26, x25, x25, x9)
Lsieve_inner:
    // while m <= n
    cmp x26, x22
    b.gt Lsieve_inner_end
    // composite = list_set<Bool>(composite, m, true)
    STEP
    INDEX_CHECK(x26, x20)
    mov w9, #1
    strb w9, [x19, x26]
    // m = m + p
    ADD_CHECKED(x26, x26, x25)
    STEP
    b Lsieve_inner
Lsieve_inner_end:
Lsieve_endif:
    // p = p + 1
    ADD_CHECKED(x25, x25, #1)
    STEP
    b Lsieve_outer
Lsieve_outer_end:

    // The list's last use: free it.
    mov x0, x19
    bl _free
    mov x0, x24
    ldp x25, x26, [sp, #64]
    ldp x23, x24, [sp, #48]
    ldp x21, x22, [sp, #32]
    ldp x19, x20, [sp, #16]
    ldp x29, x30, [sp], #96
    ret

/* Test entries: the same check macros on given operands. */
    .globl _sieve_test_mul
_sieve_test_mul:
    MUL_CHECKED(x2, x0, x1, x9)
    mov x0, x2
    ret

/* int sieve_test_index(uint8_t *data, int64_t len, int64_t index): composite[index]. */
    .globl _sieve_test_index
_sieve_test_index:
    INDEX_CHECK(x2, x1)
    ldrb w0, [x0, x2]
    ret

    TRAPS

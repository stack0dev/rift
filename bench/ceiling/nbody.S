/*
 * bench/lang/rift/nbody.rift as a plain typed compiler would write it. Each Rift
 * statement is quoted before its code.
 *
 * A Body is seven F64 fields in place, 56 bytes: x 0, y 8, z 16, vx 24, vy 32, vz 40,
 * mass 48. `bodies` has one owner throughout, so it is an array of five Bodies changed
 * in place, with no reference count. Its data pointer and length live in x19 and x20.
 *
 * `list_update(bodies, i, fn(p: Body) -> Body { ... })` is a real call to the
 * function value's code, with the normal call and return instructions:
 *   x0  address of the element (the argument p; Rift values cannot change, so the
 *       callee gets the address, not a copy)
 *   x1  address of the captured values, stored in main's frame
 *   x8  address for the result record (the arm64 convention for a large result). The
 *       list has one owner, so this is the element itself. The callee reads every
 *       field it needs before it writes the result.
 * The call counts a step and a nested call, as in `rift run`. f64_sqrt is the fsqrt
 * instruction, and it counts a step because the source calls a prelude function.
 *
 * Integer locals: step x21, i x22, j x23, k x24. F64 locals: dx d8, dy d9, dz d10,
 * mag d11, am d12, bm d13, e d14 (callee-saved, because they live across calls);
 * a's fields d16-d22, b's fields d23-d29, d2 d30. pi, solar, and days use d8-d10
 * before the loop. A literal that fits fmov is one fmov; other literals are one
 * pc-relative load at each use.
 *
 * NSTEPS sets the step count (200000 by default), for the larger size.
 */
#include "rift.h"

#ifndef NSTEPS
#define NSTEPS 200000
#endif

/* Frame of nbody_main. */
#define ENV 128            /* the captured values of a function value, 5 F64 */
#define FRAME 176

/* dst = address of bodies[index]. */
#define ELEMENT(dst, index) \
    mov x9, #56 %% \
    madd dst, index, x9, x19

/* const name = bodies[index]: the seven fields into seven registers. */
#define LOAD_BODY(index, r0, r1, r2, r3, r4, r5, r6) \
    INDEX_CHECK(index, x20) %% \
    ELEMENT(x10, index) %% \
    ldp r0, r1, [x10, #0] %% \
    ldp r2, r3, [x10, #16] %% \
    ldp r4, r5, [x10, #32] %% \
    ldr r6, [x10, #48]

/* One field of a Body literal: a literal, or a literal times a local. off includes its
   `#`, because `#` before a macro parameter would make a string. */
#define FIELD_LIT(lit, off) \
    ldr d0, lit %% \
    str d0, [x10, off]
#define FIELD_LIT_MUL(lit, by, off) \
    ldr d0, lit %% \
    fmul d0, d0, by %% \
    str d0, [x10, off]

/* Body { x, y, z, vx * days, vy * days, vz * days, mass * solar } for body n. */
#define BODY(n) \
    add x10, x19, #(56 * n) %% \
    FIELD_LIT(Lb##n##_x, #0) %% \
    FIELD_LIT(Lb##n##_y, #8) %% \
    FIELD_LIT(Lb##n##_z, #16) %% \
    FIELD_LIT_MUL(Lb##n##_vx, d10, #24) %% \
    FIELD_LIT_MUL(Lb##n##_vy, d10, #32) %% \
    FIELD_LIT_MUL(Lb##n##_vz, d10, #40) %% \
    FIELD_LIT_MUL(Lb##n##_m, d9, #48)

    .text
    .p2align 2

/* double nbody_entry(int64_t budget): runs main, returns e. */
    .globl _nbody_entry
_nbody_entry:
    ENTER_FROM_C
    bl _nbody_main
    LEAVE_TO_C

/* main is the first frame: starting it is not a counted call. */
_nbody_main:
    sub sp, sp, #FRAME
    stp x29, x30, [sp, #0]
    mov x29, sp
    stp x19, x20, [sp, #16]
    stp x21, x22, [sp, #32]
    stp x23, x24, [sp, #48]
    stp d8, d9, [sp, #64]
    stp d10, d11, [sp, #80]
    stp d12, d13, [sp, #96]
    str d14, [sp, #112]

    // const pi = 3.141592653589793
    ldr d8, Lc_pi
    // const solar = 4.0 * pi * pi
    fmov d0, #4.0
    fmul d0, d0, d8
    fmul d9, d0, d8
    // const days = 365.24
    ldr d10, Lc_days
    // var bodies = [ Body { ... }, ... ]
    mov x0, #(5 * 56)
    bl _rift_alloc
    mov x19, x0
    mov x20, #5
    // Body { x: 0.0, y: 0.0, z: 0.0, vx: 0.0, vy: 0.0, vz: 0.0, mass: solar }
    fmov d0, xzr
    str d0, [x19, #0]
    fmov d0, xzr
    str d0, [x19, #8]
    fmov d0, xzr
    str d0, [x19, #16]
    fmov d0, xzr
    str d0, [x19, #24]
    fmov d0, xzr
    str d0, [x19, #32]
    fmov d0, xzr
    str d0, [x19, #40]
    str d9, [x19, #48]
    BODY(1)
    BODY(2)
    BODY(3)
    BODY(4)

    // var step = 0
    mov x21, #0
Lstep_top:
    // while step < NSTEPS
    mov x9, #(NSTEPS & 0xffff)
    movk x9, #((NSTEPS >> 16) & 0xffff), lsl #16
    cmp x21, x9
    b.ge Lstep_end
    // var i = 0
    mov x22, #0
Li_top:
    // while i < 5
    cmp x22, #5
    b.ge Li_end
    // var j = i + 1
    ADD_CHECKED(x23, x22, #1)
Lj_top:
    // while j < 5
    cmp x23, #5
    b.ge Lj_end
    // const a = bodies[i]
    LOAD_BODY(x22, d16, d17, d18, d19, d20, d21, d22)
    // const b = bodies[j]
    LOAD_BODY(x23, d23, d24, d25, d26, d27, d28, d29)
    // const dx = a.x - b.x
    fsub d8, d16, d23
    // const dy = a.y - b.y
    fsub d9, d17, d24
    // const dz = a.z - b.z
    fsub d10, d18, d25
    // const d2 = dx * dx + dy * dy + dz * dz
    fmul d0, d8, d8
    fmul d1, d9, d9
    fadd d0, d0, d1
    fmul d1, d10, d10
    fadd d30, d0, d1
    // const mag = 0.01 / (d2 * f64_sqrt(d2))
    ldr d0, Lc_hundredth
    STEP
    fsqrt d1, d30
    fmul d1, d30, d1
    fdiv d11, d0, d1
    // const bm = b.mass
    fmov d13, d29
    // const am = a.mass
    fmov d12, d22
    // bodies = list_update<Body>(bodies, i, fn(p: Body) -> Body {
    //   return Body { ..p, vx: p.vx - dx * bm * mag, vy: p.vy - dy * bm * mag, vz: p.vz - dz * bm * mag }
    // })
    str d8, [sp, #(ENV + 0)]
    str d13, [sp, #(ENV + 8)]
    str d11, [sp, #(ENV + 16)]
    str d9, [sp, #(ENV + 24)]
    str d10, [sp, #(ENV + 32)]
    INDEX_CHECK(x22, x20)
    ELEMENT(x0, x22)
    mov x8, x0
    add x1, sp, #ENV
    bl _nbody_update_p
    // bodies = list_update<Body>(bodies, j, fn(q: Body) -> Body {
    //   return Body { ..q, vx: q.vx + dx * am * mag, vy: q.vy + dy * am * mag, vz: q.vz + dz * am * mag }
    // })
    str d8, [sp, #(ENV + 0)]
    str d12, [sp, #(ENV + 8)]
    str d11, [sp, #(ENV + 16)]
    str d9, [sp, #(ENV + 24)]
    str d10, [sp, #(ENV + 32)]
    INDEX_CHECK(x23, x20)
    ELEMENT(x0, x23)
    mov x8, x0
    add x1, sp, #ENV
    bl _nbody_update_q
    // j = j + 1
    ADD_CHECKED(x23, x23, #1)
    STEP
    b Lj_top
Lj_end:
    // i = i + 1
    ADD_CHECKED(x22, x22, #1)
    STEP
    b Li_top
Li_end:
    // var k = 0
    mov x24, #0
Lk_top:
    // while k < 5
    cmp x24, #5
    b.ge Lk_end
    // bodies = list_update<Body>(bodies, k, fn(r: Body) -> Body {
    //   return Body { ..r, x: r.x + 0.01 * r.vx, y: r.y + 0.01 * r.vy, z: r.z + 0.01 * r.vz }
    // })
    INDEX_CHECK(x24, x20)
    ELEMENT(x0, x24)
    mov x8, x0
    bl _nbody_update_r
    // k = k + 1
    ADD_CHECKED(x24, x24, #1)
    STEP
    b Lk_top
Lk_end:
    // step = step + 1
    ADD_CHECKED(x21, x21, #1)
    STEP
    b Lstep_top
Lstep_end:

    // var e = 0.0
    fmov d14, xzr
    // var i = 0
    mov x22, #0
Le_i_top:
    // while i < 5
    cmp x22, #5
    b.ge Le_i_end
    // const a = bodies[i]
    LOAD_BODY(x22, d16, d17, d18, d19, d20, d21, d22)
    // e = e + 0.5 * a.mass * (a.vx * a.vx + a.vy * a.vy + a.vz * a.vz)
    fmov d0, #0.5
    fmul d0, d0, d22
    fmul d1, d19, d19
    fmul d2, d20, d20
    fadd d1, d1, d2
    fmul d2, d21, d21
    fadd d1, d1, d2
    fmul d0, d0, d1
    fadd d14, d14, d0
    // var j = i + 1
    ADD_CHECKED(x23, x22, #1)
Le_j_top:
    // while j < 5
    cmp x23, #5
    b.ge Le_j_end
    // const b = bodies[j]
    LOAD_BODY(x23, d23, d24, d25, d26, d27, d28, d29)
    // const dx = a.x - b.x
    fsub d8, d16, d23
    // const dy = a.y - b.y
    fsub d9, d17, d24
    // const dz = a.z - b.z
    fsub d10, d18, d25
    // e = e - a.mass * b.mass / f64_sqrt(dx * dx + dy * dy + dz * dz)
    fmul d0, d22, d29
    fmul d1, d8, d8
    fmul d2, d9, d9
    fadd d1, d1, d2
    fmul d2, d10, d10
    fadd d1, d1, d2
    STEP
    fsqrt d1, d1
    fdiv d0, d0, d1
    fsub d14, d14, d0
    // j = j + 1
    ADD_CHECKED(x23, x23, #1)
    STEP
    b Le_j_top
Le_j_end:
    // i = i + 1
    ADD_CHECKED(x22, x22, #1)
    STEP
    b Le_i_top
Le_i_end:

    // The list's last use: free it.
    mov x0, x19
    bl _free
    fmov d0, d14
    ldr d14, [sp, #112]
    ldp d12, d13, [sp, #96]
    ldp d10, d11, [sp, #80]
    ldp d8, d9, [sp, #64]
    ldp x23, x24, [sp, #48]
    ldp x21, x22, [sp, #32]
    ldp x19, x20, [sp, #16]
    ldp x29, x30, [sp, #0]
    add sp, sp, #FRAME
    ret

/* fn(p: Body) -> Body { return Body { ..p, vx: p.vx - dx * bm * mag,
   vy: p.vy - dy * bm * mag, vz: p.vz - dz * bm * mag } }
   Captured: dx 0, bm 8, mag 16, dy 24, dz 32. */
_nbody_update_p:
    STEP
    DEPTH_ENTER
    stp x29, x30, [sp, #-16]!
    mov x29, sp
    ldr d0, [x1, #0]            // dx
    ldr d1, [x1, #8]            // bm
    ldr d2, [x1, #16]           // mag
    ldr d3, [x1, #24]           // dy
    ldr d4, [x1, #32]           // dz
    // vx: p.vx - dx * bm * mag
    ldr d5, [x0, #24]
    fmul d6, d0, d1
    fmul d6, d6, d2
    fsub d16, d5, d6
    // vy: p.vy - dy * bm * mag
    ldr d5, [x0, #32]
    fmul d6, d3, d1
    fmul d6, d6, d2
    fsub d17, d5, d6
    // vz: p.vz - dz * bm * mag
    ldr d5, [x0, #40]
    fmul d6, d4, d1
    fmul d6, d6, d2
    fsub d18, d5, d6
    // Body { ..p, vx, vy, vz }
    ldr d5, [x0, #0]
    str d5, [x8, #0]
    ldr d5, [x0, #8]
    str d5, [x8, #8]
    ldr d5, [x0, #16]
    str d5, [x8, #16]
    str d16, [x8, #24]
    str d17, [x8, #32]
    str d18, [x8, #40]
    ldr d5, [x0, #48]
    str d5, [x8, #48]
    ldp x29, x30, [sp], #16
    DEPTH_LEAVE
    ret

/* fn(q: Body) -> Body { return Body { ..q, vx: q.vx + dx * am * mag,
   vy: q.vy + dy * am * mag, vz: q.vz + dz * am * mag } }
   Captured: dx 0, am 8, mag 16, dy 24, dz 32. */
_nbody_update_q:
    STEP
    DEPTH_ENTER
    stp x29, x30, [sp, #-16]!
    mov x29, sp
    ldr d0, [x1, #0]            // dx
    ldr d1, [x1, #8]            // am
    ldr d2, [x1, #16]           // mag
    ldr d3, [x1, #24]           // dy
    ldr d4, [x1, #32]           // dz
    // vx: q.vx + dx * am * mag
    ldr d5, [x0, #24]
    fmul d6, d0, d1
    fmul d6, d6, d2
    fadd d16, d5, d6
    // vy: q.vy + dy * am * mag
    ldr d5, [x0, #32]
    fmul d6, d3, d1
    fmul d6, d6, d2
    fadd d17, d5, d6
    // vz: q.vz + dz * am * mag
    ldr d5, [x0, #40]
    fmul d6, d4, d1
    fmul d6, d6, d2
    fadd d18, d5, d6
    // Body { ..q, vx, vy, vz }
    ldr d5, [x0, #0]
    str d5, [x8, #0]
    ldr d5, [x0, #8]
    str d5, [x8, #8]
    ldr d5, [x0, #16]
    str d5, [x8, #16]
    str d16, [x8, #24]
    str d17, [x8, #32]
    str d18, [x8, #40]
    ldr d5, [x0, #48]
    str d5, [x8, #48]
    ldp x29, x30, [sp], #16
    DEPTH_LEAVE
    ret

/* fn(r: Body) -> Body { return Body { ..r, x: r.x + 0.01 * r.vx,
   y: r.y + 0.01 * r.vy, z: r.z + 0.01 * r.vz } }
   Captures nothing. */
_nbody_update_r:
    STEP
    DEPTH_ENTER
    stp x29, x30, [sp, #-16]!
    mov x29, sp
    // x: r.x + 0.01 * r.vx
    ldr d0, [x0, #0]
    ldr d1, Lc_hundredth
    ldr d2, [x0, #24]
    fmul d1, d1, d2
    fadd d16, d0, d1
    // y: r.y + 0.01 * r.vy
    ldr d0, [x0, #8]
    ldr d1, Lc_hundredth
    ldr d2, [x0, #32]
    fmul d1, d1, d2
    fadd d17, d0, d1
    // z: r.z + 0.01 * r.vz
    ldr d0, [x0, #16]
    ldr d1, Lc_hundredth
    ldr d2, [x0, #40]
    fmul d1, d1, d2
    fadd d18, d0, d1
    // Body { ..r, x, y, z }
    str d16, [x8, #0]
    str d17, [x8, #8]
    str d18, [x8, #16]
    ldr d5, [x0, #24]
    str d5, [x8, #24]
    ldr d5, [x0, #32]
    str d5, [x8, #32]
    ldr d5, [x0, #40]
    str d5, [x8, #40]
    ldr d5, [x0, #48]
    str d5, [x8, #48]
    ldp x29, x30, [sp], #16
    DEPTH_LEAVE
    ret

/* Test entry: list index check on given operands. Returns bodies[index].x of a list of
   len bodies at data. */
    .globl _nbody_test_index
_nbody_test_index:
    stp x29, x30, [sp, #-32]!
    mov x29, sp
    stp x19, x20, [sp, #16]
    mov x19, x0
    mov x20, x1
    LOAD_BODY(x2, d16, d17, d18, d19, d20, d21, d22)
    fmov d0, d16
    ldp x19, x20, [sp, #16]
    ldp x29, x30, [sp], #32
    ret

/* Test entry: the checked add on given operands. */
    .globl _nbody_test_add
_nbody_test_add:
    ADD_CHECKED(x0, x0, x1)
    ret

    TRAPS

/* The literals, as written in the Rift source. */
    .p2align 3
Lc_pi:          .double 3.141592653589793
Lc_days:        .double 365.24
Lc_hundredth:   .double 0.01
Lb1_x:  .double 4.84143144246472090
Lb1_y:  .double -1.16032004402742839
Lb1_z:  .double -0.103622044471123109
Lb1_vx: .double 0.00166007664274403694
Lb1_vy: .double 0.00769901118419740425
Lb1_vz: .double -0.0000690460016972063023
Lb1_m:  .double 0.000954791938424326609
Lb2_x:  .double 8.34336671824457987
Lb2_y:  .double 4.12479856412430479
Lb2_z:  .double -0.403523417114321381
Lb2_vx: .double -0.00276742510726862411
Lb2_vy: .double 0.00499852801234917238
Lb2_vz: .double 0.0000230417297573763929
Lb2_m:  .double 0.000285885980666130812
Lb3_x:  .double 12.8943695621391310
Lb3_y:  .double -15.1111514016986312
Lb3_z:  .double -0.223307578892655734
Lb3_vx: .double 0.00296460137564761618
Lb3_vy: .double 0.00237847173959480950
Lb3_vz: .double -0.0000296589568540237556
Lb3_m:  .double 0.0000436624404335156298
Lb4_x:  .double 15.3796971148509165
Lb4_y:  .double -25.9193146099879641
Lb4_z:  .double 0.179258772950371181
Lb4_vx: .double 0.00268067772490389322
Lb4_vy: .double 0.00162824170038242295
Lb4_vz: .double -0.0000951592254519715870
Lb4_m:  .double 0.0000515138902046611451

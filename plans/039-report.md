# Plan 039 report: the speed a typed Rift compiler could reach

Measured on 2026-11-10 at commit `12c97fc` plus the files this plan adds. Every time
is CPU seconds (user plus system), the minimum of 20 runs (two passes of 10). Peak
memory is the largest maximum resident size over those runs. Section 7 has the
method and the commands.

## 1. The table

"Plain machine code" is the hand-written code of part B with every rule kept. The
number in brackets is the time divided by Rust's time for the same program (section 2).

### Normal sizes

| program | Rift | Go | Rust | Rust checked | plain machine code |
|---|---|---|---|---|---|
| fib | 0.1610 s (24.4x), 3.9 MB | 0.0079 s (1.20x), 4.5 MB | 0.0066 s (1.00x), 1.7 MB | 0.0080 s (1.21x), 1.7 MB | 0.0087 s (1.32x), 1.5 MB |
| loop | 0.2954 s (1.08x), 4.0 MB | 0.2748 s (1.00x), 4.4 MB | 0.2736 s (1.00x), 1.7 MB | 0.2739 s (1.00x), 1.7 MB | |
| sieve | 0.6778 s (51.7x), 82.4 MB | 0.0232 s (1.77x), 22.5 MB | 0.0131 s (1.00x), 8.6 MB | 0.0130 s (0.99x), 8.6 MB | 0.0170 s (1.30x), 8.5 MB |
| wordfreq | 0.4253 s (7.38x), 69.0 MB | 0.0914 to 0.0942 s (1.59x to 1.64x), 83.7 MB | 0.0576 s (1.00x), 48.3 MB | 0.0570 s (0.99x), 48.3 MB | |
| sort | 0.0775 s (4.38x), 29.0 MB | 0.1059 s (5.98x), 28.9 MB | 0.0177 s (1.00x), 19.2 MB | 0.0176 s (0.99x), 19.2 MB | |
| json | 0.2200 s (3.59x), 179.3 MB | 0.4466 to 0.5607 s (7.3x to 9.1x), 114.7 MB | 0.0613 s (1.00x), 93.2 MB | 0.0623 s (1.02x), 91.7 MB | |
| strings | 1.1308 s (1.13x), 76.7 MB | 1.5298 s (1.53x), 40.5 MB | 0.9986 s (1.00x), 53.0 MB | 1.0011 s (1.00x), 53.0 MB | |
| trees | 0.7268 s (8.89x), 10.1 MB | 0.7237 s (8.85x), 18.7 MB | 0.0818 s (1.00x), 3.8 MB | 0.0840 s (1.03x), 3.8 MB | |
| nbody | 1.0186 s (127x), 4.3 MB | 0.0129 s (1.61x), 4.4 MB | 0.0080 s (1.00x), 1.8 MB | 0.0079 s (0.99x), 1.7 MB | 0.0222 s (2.77x), 1.5 MB |
| records | 0.4678 s (31.2x), 78.4 MB | 0.0279 to 0.0319 s (1.86x to 2.13x), 56.5 MB | 0.0150 s (1.00x), 30.9 MB | 0.0147 to 0.0154 s (0.98x to 1.03x), 30.9 MB | |

Go's `wordfreq`, `json`, and `records` and Rust checked `records` differ by more than
3% between passes, so they are given as the range over five passes of 10 (two full
passes and three passes of those four binaries). Section 7 explains why.

### Larger sizes

These five programs finish in under 20 ms in some language at the normal size. The
larger sizes: `fib(40)`, sieve to 50,000,000, 2,000,000 nbody steps, 10,000,000
numbers to sort, and `records` with 10 times its loop counts.

| program | Rift | Go | Rust | Rust checked | plain machine code |
|---|---|---|---|---|---|
| fib(40) | 7.4436 s (30.2x), 3.9 MB | 0.2714 s (1.10x), 4.4 MB | 0.2468 s (1.00x), 1.7 MB | 0.3106 s (1.26x), 1.7 MB | 0.3518 s (1.43x), 1.5 MB |
| sieve 50M | 10.3773 s (66.5x), 769.0 MB | 0.1740 s (1.12x), 126.8 MB | 0.1560 s (1.00x), 51.5 MB | 0.1547 s (0.99x), 51.5 MB | 0.1981 s (1.27x), 51.4 MB |
| nbody 2M | 10.1374 s (153x), 4.3 MB | 0.1103 s (1.66x), 4.4 MB | 0.0664 s (1.00x), 1.8 MB | 0.0662 s (1.00x), 1.8 MB | 0.2094 s (3.15x), 1.5 MB |
| sort 10M | 0.8193 s (4.22x), 235.0 MB | 1.0653 s (5.49x), 287.1 MB | 0.1942 s (1.00x), 118.4 MB | 0.1944 s (1.00x), 118.4 MB | |
| records 10x | 4.6656 s (32.3x), 741.9 MB | 0.2840 s (1.97x), 604.5 MB | 0.1444 s (1.00x), 264.3 MB | 0.1468 s (1.02x), 264.3 MB | |

### The plain machine code and its variants

| binary | normal size | larger size |
|---|---|---|
| fib, every rule | 0.0087 s | 0.3518 s |
| fib, no step budget | 0.0088 s | 0.3523 s |
| fib, no overflow branches | 0.0088 s | 0.3525 s |
| fib, no depth check | 0.0088 s | 0.3528 s |
| fib, no checks at all | 0.0088 s | 0.3523 s |
| sieve, every rule | 0.0170 s | 0.1981 s |
| sieve, no step budget | 0.0143 s | 0.1707 s |
| sieve, no overflow branches | 0.0149 s | 0.1790 s |
| sieve, no index checks | 0.0155 s | 0.1847 s |
| sieve, no checks at all | 0.0126 s | 0.1533 s |
| nbody, every rule | 0.0222 s | 0.2094 s |
| nbody, no step budget | 0.0222 s | 0.2098 s |
| nbody, no overflow branches | 0.0231 s | 0.2214 s |
| nbody, no checks at all | 0.0219 s | 0.2069 s |

"No checks at all" drops rules 3 to 6 together. The plan did not ask for it. It was
added to see whether the rules cost more together than one at a time, and was timed in
a separate pass that also timed the "every rule" binaries again: fib 0.3523 s, sieve
0.1963 s, nbody 0.2095 s at the larger size, within 1% of the main passes.

Every binary in the three tables printed the same checksum line as Rift at the same
size. `time.py` stops when a line differs, and no run stopped.

## 2. Ratios against Rust

The ratios are in brackets in the tables above. A summary, larger sizes where the
program has one:

| column | range against Rust |
|---|---|
| Rift | 1.08x (loop) to 153x (nbody) |
| Go | 1.00x (loop) to 9.1x (json) |
| Rust checked | 0.99x to 1.26x (fib(40)); 0.99x to 1.03x without fib |
| plain machine code | 1.27x (sieve), 1.43x (fib), 3.15x (nbody) |

## 3. The price of each rule

From the variants, larger size, time saved by dropping one rule, against the binary
with every rule:

| rule | fib(40) | sieve 50M | nbody 2M |
|---|---|---|---|
| 5, step budget | 0.0 s (none measurable) | 0.0274 s (13.8%) | none measurable (+0.2%) |
| 3, overflow branches | 0.0 s (none measurable) | 0.0191 s (9.6%) | dropping it made the program 5.7% slower |
| 4, index checks | not built | 0.0134 s (6.8%) | not built |
| 6, depth check | 0.0 s (none measurable) | not built | not built |
| 3 to 6 together | 0.0 s (none measurable) | 0.0448 s (22.6%; 21.9% against the full code timed in the same pass) | 0.0025 s (1.2%) |

"None measurable" means within 0.3%, which is the spread between passes of the same
binary.

- fib: each call runs a step decrement and branch, a depth decrement and branch, an
  increment on return, and three overflow branches. Removing all of them changes
  nothing measurable. The M3 runs these instructions beside the call and return.
- sieve: the inner loop has two step counts (the `list_set` prelude call and the
  backward jump), one index check, and one overflow branch, against one store. Here
  the checks are a large part of the loop's instructions, and they cost 22.6%
  together.
- nbody: the time goes to the floating-point work and the calls (section 5). The
  integer checks are on the loop counters only. Dropping the overflow branches made
  the program slower by 5.7% in both passes (0.2214 s and 0.2217 s against 0.2094 s
  and 0.2096 s). I did not find the cause. Removing instructions moves all later code
  to new addresses, which can change how the loops and the three update functions
  are aligned; that is a guess, not a measurement.

From Rust against Rust checked (overflow checks on; index checks are on in both):

| program | Rust | Rust checked | price |
|---|---|---|---|
| fib(40) | 0.2468 s | 0.3106 s | +26% |
| trees | 0.0818 s | 0.0840 s | +2.7% |
| json | 0.0613 s | 0.0623 s | +1.6% |
| records 10x | 0.1444 s | 0.1468 s | +1.7% (within the 2.7% spread between passes) |
| the other six | | | within 1.1% either way |

The 26% on fib is not the cost of the overflow branch itself. Without overflow
checks, LLVM turns one of the two recursive calls into a loop (it adds `fib(n - 1)`
results into an accumulator and calls itself once per step). With checks on, it
keeps both calls and one `adds` with `b.vs`. So the price is the optimization the
check blocks.

Rust's checked `sieve` has no overflow branch on `m += p` in the inner loop: LLVM
proved it cannot overflow and removed it. Rule 2 forbids that for the plain code.

## 4. Answers to the three questions

**1. With Rift's rules kept, how close to Rust can machine code get?** Rust with
overflow checks on, which keeps two of the four rules, is 0.99x to 1.03x Rust on nine
programs and 1.26x on `fib(40)`. The plain code, which keeps all four rules, is 1.27x
Rust on sieve, 1.43x on `fib(40)`, and 3.15x on nbody. On the two programs where the
plain code is far from Rust, the rules are not the reason: with every check off the
plain code is still 1.43x (fib, 0.3523 s) and 3.12x (nbody, 0.2069 s) Rust.

**2. What does each rule cost?** On a loop with one store (sieve), the step budget
costs 13.8%, the overflow branches 9.6%, the index checks 6.8%, and all four rules
22.6%. On recursive calls (fib) and on floating-point work with calls (nbody), no rule
has a cost I could measure: every variant is within 0.3% of the full code, except the
nbody variant without overflow branches, which is 5.7% slower. In Rust, overflow
checks cost under 3% on nine of ten programs and 26% on fib, where they block a
recursion-to-loop rewrite.

**3. Is plain code generation enough to reach Go, and how far is it from an optimizing
compiler?** Not on these three programs. Against Go, the plain code is 1.14x on sieve
(0.1981 s against 0.1740 s), 1.30x on `fib(40)` (0.3518 s against 0.2714 s), and 1.90x
on nbody (0.2094 s against 0.1103 s). With every check off it passes Go on sieve
(0.1533 s, 0.88x Go) but not on fib (1.30x) or nbody (1.88x). Rust's optimizer is
1.27x, 1.43x, and 3.15x faster than the plain code. Against Rift today the plain
code is 21x (fib(40)), 52x (sieve 50M), and 48x (nbody 2M) faster.

## 5. Hot loops: Rust against the plain code

### sieve, the inner loop (`while m <= n { composite = list_set(composite, m, true); m = m + p }`)

Rust (`target/langbench-rs/sieve`, `otool -tV`):

```
loop:   cmp   x12, x19          // index check: m < len
        b.hs  panic_bounds
        strb  w10, [x20, x12]   // w10 = 1, set once before the loop
        add   x13, x21, #0x1    // n + 1, computed again each pass
        add   x12, x12, x0      // m += p
        cmp   x12, x13
        b.lo  loop
```

Plain code (`target/ceiling/sieve`):

```
top:    cmp   x26, x22          // while m <= n
        b.gt  end
        subs  x27, x27, #1      // step: list_set is a prelude call
        b.mi  trap_steps
        cmp   x26, x20          // index check
        b.hs  trap_index
        mov   w9, #1            // the literal true
        strb  w9, [x19, x26]
        adds  x26, x26, x25     // m = m + p
        b.vs  trap_overflow
        subs  x27, x27, #1      // step: backward jump
        b.mi  trap_steps
        b     top
```

Seven instructions against thirteen, and one store each. What the optimizer did that
the plain code does not:

- Moved the loop test to the bottom (one branch per pass instead of two).
- Kept the constant `1` in a register outside the loop.
- Kept the index check (it did not hoist it out of the loop).
- In the checked build, removed the overflow branch on `m += p`, because it proved
  `m` and `p` stay small.
- Did not vectorize or unroll this loop, and did not turn the `push` loop that fills
  the list into a `memset`: that loop still checks the capacity on every push.

### nbody, one pass of the inner `j` loop

Rust (`target/langbench-rs/nbody`), the first of the four copies of the `j` loop
(`i = 0`):

```
loop:   add    x12, x19, x11
        ldr    d28, [x12, #0x48]       // b.z
        fsub   d28, d24, d28           // dz
        fmul   d29, d28, d28
        ldur   q30, [x12, #0x38]       // b.x and b.y in one register
        fsub.2d v30, v27, v30          // dx and dy together
        fmul.2d v31, v30, v30
        faddp.2d d31, v31              // dx*dx + dy*dy
        fadd   d29, d31, d29
        fsqrt  d31, d29
        fmul   d29, d29, d31
        fmov   d31, x9                 // 0.01, kept in x9
        fdiv   d29, d31, d29           // mag
        ldp    d8, d31, [x12, #0x60]   // b.vz, b.mass
        fmul   d9, d28, d31
        fmul.2d v31, v30, v31[0]
        fmul.2d v31, v31, v29[0]
        fmul   d9, d9, d29
        fsub.2d v25, v25, v31          // a.vx, a.vy kept in registers
        fsub   d16, d16, d9            // a.vz kept in a register
        ldr    q31, [x12, #0x50]
        fmul.2d v30, v30, v26[0]
        fmul.2d v30, v30, v29[0]
        fadd.2d v30, v30, v31
        str    q30, [x12, #0x50]       // b.vx, b.vy
        fmul   d28, d26, d28
        fmul   d28, d28, d29
        fadd   d28, d28, d8
        str    d28, [x12, #0x60]       // b.vz
        add    x11, x11, #0x38
        cmp    x11, #0xe0
        b.ne   loop
```

Plain code (`target/ceiling/nbody`, abridged to several instructions per line; the
full text is `bench/ceiling/nbody.S`):

```
Lj_top: cmp   x23, #5 ; b.ge Lj_end                  // while j < 5
        cmp   x22, x20 ; b.hs trap_index             // const a = bodies[i]
        mov   x9, #56 ; madd x10, x22, x9, x19
        ldp   d16, d17, [x10] ... ldr d22, [x10, #48]  // 7 fields
        cmp   x23, x20 ; b.hs trap_index             // const b = bodies[j]
        mov   x9, #56 ; madd x10, x23, x9, x19
        ldp   d23, d24, [x10] ... ldr d29, [x10, #48]  // 7 fields
        fsub  d8, d16, d23 ; fsub d9, d17, d24 ; fsub d10, d18, d25
        fmul  d0, d8, d8 ; fmul d1, d9, d9 ; fadd d0, d0, d1
        fmul  d1, d10, d10 ; fadd d30, d0, d1        // d2
        ldr   d0, Lc_hundredth                       // 0.01, loaded at each use
        subs  x27, x27, #1 ; b.mi trap_steps         // step: f64_sqrt
        fsqrt d1, d30 ; fmul d1, d30, d1 ; fdiv d11, d0, d1   // mag
        fmov  d13, d29 ; fmov d12, d22               // bm, am
        str   d8, [sp, #0x80] ... str d10, [sp, #0xa0]  // 5 captured values
        cmp   x22, x20 ; b.hs trap_index
        mov   x9, #56 ; madd x0, x22, x9, x19 ; mov x8, x0 ; add x1, sp, #0x80
        bl    _nbody_update_p                        // 37 instructions, 7 stores
        str   d8, [sp, #0x80] ... str d10, [sp, #0xa0]
        cmp   x23, x20 ; b.hs trap_index
        mov   x9, #56 ; madd x0, x23, x9, x19 ; mov x8, x0 ; add x1, sp, #0x80
        bl    _nbody_update_q                        // 37 instructions, 7 stores
        adds  x23, x23, #1 ; b.vs trap_overflow      // j = j + 1
        subs  x27, x27, #1 ; b.mi trap_steps         // step: backward jump
        b     Lj_top
```

Each update function counts a step and a nested call, saves a frame, loads the five
captured values from main's frame, loads `p`'s fields, and writes all seven fields of
the result back to the element (four of them unchanged).

What the optimizer did that the plain code does not:

- Unrolled the `i` loop completely (four copies of the `j` loop), because the list
  length 5 is known. The `k` loop that moves the bodies is unrolled too.
- Used two-lane vector instructions (`fsub.2d`, `fmul.2d`, `faddp.2d`, `zip1.2d`) for
  `x` and `y` together. The plain code is scalar.
- Removed every index check: the indexes are constants after unrolling.
- Kept `a`'s velocity in registers across the whole `j` loop and stored it once at
  the end, instead of loading and storing the record at every pair.
- Loaded only the fields it uses; the plain code copies all seven fields of `a` and
  `b`.
- Kept the constant 0.01 in a register.
- Has no calls in the loop; the plain code makes 25 calls per step (10 pairs times
  two, plus five moves), each with a frame and five captured values passed through
  memory.
- Kept the same order of floating-point operations, with no fused multiply-add, so
  the energy matches Rift's to all 17 printed decimals (checked: `-0.16926713209593860`
  from Rift, Rust, and the plain code).

Both do one `fsqrt` and one `fdiv` per pair.

## 6. Prediction for the other seven programs

This section is a prediction, not a measurement. It uses the measurements above and
what each program spends its time on.

| program | bound by | Rift now | Rust | predicted for plain typed code |
|---|---|---|---|---|
| loop | integer `%` (a divide) per pass | 0.2954 s (1.08x) | 0.2736 s | about 1.0x to 1.1x Rust. Rust, Go, and Rift's native loop code are within 8%; the divide's latency sets the time. |
| strings | the runtime's text search | 1.1308 s (1.13x) | 0.9986 s | about the same as Rift now. 1,000 searches of a 12 MB text are in the runtime library, not in compiled code. |
| sort | the runtime's sort | 0.8193 s (4.22x, 10M) | 0.1942 s | set by the sort in the runtime library. Rift's `list_sort` compares 16-byte values through a type-directed comparison. A sort of a flat `I64` array could come close to Rust; the plain code generation does not change it. |
| json | the runtime: building maps and text, the parser | 0.2200 s (3.59x) | 0.0613 s | set by the runtime library (JSON writer and parser, map inserts, text building). Code generation changes little. |
| wordfreq | the runtime: text join and split, map of text keys | 0.4253 s (7.38x) | 0.0576 s | set by hashing, text allocation, and the map. Code generation changes the 1,000,000-pass generator loop only. |
| trees | allocation and reference counts | 0.7268 s (8.89x) | 0.0818 s | set by the allocator and by how reference counts are kept. With counts worked out at compile time and one allocation per node, the work is the same as Rust's (one `malloc` and one `free` per node), so near Rust; with a count update on each read of a node, nearer Go and Rift (8.9x). |
| records | list push in place, 2.2 million closure calls | 4.6656 s (32.3x, 10x size) | 0.1444 s | between 1.5x and 3x Rust. The lists have one owner, so pushes are in place as in Rust. The closure calls of `list_map`, `list_fold`, and `lookup` are real calls with step and depth checks; fib(40) shows a call with every check costs about 1.06 ns here (331,160,281 calls in 0.3518 s). |

## 7. Method

**Machine.** Apple M3 Ultra, 28 cores, 96 GB, macOS 26.4.1. `rustc 1.98.1`, `go 1.25.4`,
Apple `clang` 21.0.0. Other executors were building and timing on the same machine.
Before each timing pass I checked with `ps` that no `cargo`, `rustc`, or `rift`
process was running; none was. The load average was 1.4 to 2.0 during the passes.

**Builds.** From the repository root:

```
cargo build --release                       # Rift; CARGO_BUILD_JOBS=6
(cd bench/lang/go && go build -o ../../../target/langbench-go .)
sh bench/lang/rs/build.sh                   # target/langbench-rs/NAME and NAME-checked
sh bench/ceiling/build.sh                   # target/ceiling/ and target/ceiling/large/
```

`bench/lang/rs/build.sh` uses `rustc --edition 2021 -C opt-level=3
-C target-cpu=native`, plus `-C overflow-checks=on` for the checked binaries. The
hand-written code is assembled by `clang -O2` with the preprocessor flags of each
variant; `-O2` applies only to the C driver and runtime, which run before and after
the measured code. `bench/ceiling/large.py` writes the larger-size copies of the Rift,
Go, and Rust programs by exact text replacement of the sizes, and fails when a
replacement does not match.

**Times.**

```
python3 -I bench/ceiling/time.py bench/ceiling/times.spec            # run twice
python3 -I bench/ceiling/time.py bench/ceiling/times-no-checks.spec  # run twice
```

`time.py` forks each command 10 times, reads user plus system time and the maximum
resident size from `os.wait4`, and prints the minimum time, the median time, and the
largest peak. It checks every run's exit status and last output line. Rift runs in its
default mode (`rift run`, number loops as native code; `RIFT_NATIVE` was unset).

The tables use the smaller of the two passes' minimums and the larger of the two
peaks. 78 of the 82 binaries in `times.spec` differ by 2.7% or less between the two
passes, and all Rift, Rust, and plain-code binaries timed above 20 ms differ by 2.7%
or less.

**Checks of the plain code.**

- Output: every binary and variant prints Rift's line at both sizes. For nbody, a
  copy of the Rift program with `text_of_f64_fixed(e, 17)` and copies of the C driver
  and Rust program with 17 decimals all print `-0.16926713209593860`.
- Step counts: the smallest budget with which each program finishes, found by
  bisection (`p039-minsteps.py`, a scratch script): fib(32) 7,049,155 against Rift's
  7,049,157 for `rift run --max-steps`; sieve 37,385,741 against 37,385,743; nbody
  11,200,025 against 11,200,027. The difference of 2 is the `text_of_int` (or
  `text_of_f64_fixed`) and `print` calls, which the C driver does.
- Depth: `fib 99999` runs (stopped by a 2-second timeout), `fib 100000` stops with
  the depth trap. `rift run` of the same program with `fib(99999)` also runs past 5
  seconds and with `fib(100000)` stops with "more than 100000 nested calls".
- Traps, each reached once with exit status 1 and its message: the step trap with a
  small budget in all three programs (`fib 32 10`, `sieve 1000`, `nbody 1000`); the
  depth trap with `fib 100000`; the overflow trap through test entries that run the
  same check macros on overflowing operands (`fib test-add`, `fib test-sub`,
  `sieve test-mul`, `nbody test-add`); the index trap through test entries that run
  the index macro with an index equal to the length (`sieve test-index`,
  `nbody test-index`). The overflow and index traps were not reached inside the hot
  loops themselves: with the program's own sizes they cannot fail. I tried to force
  them with `lldb` by changing a register at a breakpoint, but `lldb` did not run the
  program in this environment.
- No vector instructions: `otool -tV` of the three binaries, from the entry to the
  test entries, has no `.2d`, `.4s`, `q` or `v` register. The Rust nbody binary has
  567 lines with `.2d`.

**The eight rules, one by one.**

1. Untagged values. Confirmed. Integer locals are in `x19` to `x26`, `F64` locals in
   `d8` to `d14` and `d16` to `d30` (listed at the top of each `.S` file). The sieve
   list is a byte array (`strb`, `ldrb`). nbody's bodies are one array of five
   56-byte records, changed in place.
2. One statement at a time, in source order. Confirmed. Each statement is quoted
   before its code. Loops test at the top and jump back at the bottom. No unrolling,
   no vector instructions (checked above), no loop reordering, no check removed. A
   literal that is not an `fmov` immediate is loaded at each use. The record copies
   `const a = bodies[i]` load all seven fields, with `ldp` pair loads.
3. Overflow branches. Confirmed: every `+`, `-`, `*` on `I64` uses `adds`/`subs` with
   `b.vs`, or `mul` with `smulh` and a compare. None of the three programs divides
   integers, so the division check does not appear.
4. Index checks. Confirmed: every `items[i]`, `list_set`, and `list_update` index is
   compared with the length (`cmp`, `b.hs`; one unsigned compare covers a negative
   index).
5. Step budget. Confirmed: `x27` is decremented and tested at every backward jump and
   every call. I also count each prelude call in the source (`list_push`, `list_set`,
   `f64_sqrt`), because `rift run --max-steps` counts them; the step counts above
   match Rift's.
6. Depth check. Confirmed for every call into Rift code (`fib`, and the three
   function values in nbody): `x28` counts the nested calls left and the call that
   would make frame 100,001 traps, as in Rift.
7. Normal calls. Confirmed: `bl` and `ret`, arguments in `x0`, `x1`, a large result
   through `x8`, callee-saved registers saved. `fib` calls itself twice. Two
   exceptions to the plain arm64 convention, both stated in `rift.h`: `x27` and `x28`
   hold the run state across Rift code, and the C entry saves and restores them.
8. `f64_sqrt` is `fsqrt`. Confirmed.

**Choices a reader could see differently.**

- nbody's function values are called with `bl` to a known address, with their
  captured values stored in main's stack frame and passed by address. A compiler
  that builds a closure object on the heap and calls it through a pointer would be
  slower.
- The element of `list_update` is passed by address and the result is written to the
  same address. This needs the list to have one owner, which the plan states for
  nbody.
- `list_push` in sieve is compiled in line: a capacity test, a store, and a call to
  `rift_grow_bytes` (C, doubling with `realloc`) when the list is full. `list_set`
  and `items[i]` are in line.
- `rift.h` names the files' conventions: on arm64 macOS `;` starts a comment, so the
  macros separate instructions with `%%`.

**What could mislead a reader.**

- Go's CPU time includes its garbage collector's threads. On `json`, `records`, and
  `wordfreq` the Go time changed by up to 26% between passes (json 0.4466 s to
  0.5607 s), so the tables give a range. This meets the plan's STOP condition (two
  passes of one binary differ by more than 3%) for four binaries: Go's json,
  records, and wordfreq, and Rust checked records at 15 ms. The other 78 were stable,
  so I followed the condition's instruction for those four (the spread in place of a
  number) and kept the rest. With `GOMAXPROCS=1` (a separate check, not in
  the tables) Go's json takes 0.196 to 0.198 s and records 0.0198 to 0.0199 s, stable
  to 1%. Go's numbers in the tables are for its default settings.
- Times under 20 ms (Rust's fib, sieve, nbody, sort, and records, Go's fib and nbody,
  and the plain fib and sieve at the normal size) include process start and exit,
  which is a large share of them. Use the larger sizes to compare them.
- Peak memory varies between runs for programs that grow a list by doubling: the
  plain sieve without overflow branches peaked at 83.4 MB in one pass and 51.4 MB in
  the other, and Go's sieve 50M at 103.4 MB and 126.8 MB. The tables give the larger.
- Rust's `fib` is faster than the others for a reason that is not about checks: LLVM
  turns one of the two recursive calls into a loop. Rust checked keeps both calls and
  is the fair comparison for the plain code (0.3106 s against 0.3518 s).
- The plain code was written by hand, by one person, to the rules. A real compiler
  following the same rules could choose registers or instruction order differently.
  The nbody variant without overflow branches being 5.7% slower shows that code
  placement alone can move a result by several percent.
- The Rust programs build the sieve list with a `push` loop, as the Rift and Go
  programs do, not with `vec![false; n + 1]`. `json.rs` has its own JSON writer and
  parser (the standard library has none); its objects are a `Vec` of pairs, which
  keeps key order as a Rift map does. `trees.rs` allocates one box per node and none
  per leaf, as Go does.

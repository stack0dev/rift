# Speed ceiling programs

A measurement aid, not part of Rift. Plan 039 uses these files to measure how fast
machine code for a typed Rift compiler could be. `plans/039-report.md` has the
results.

`fib.S`, `sieve.S`, and `nbody.S` are `bench/lang/rift/fib.rift`, `sieve.rift`, and
`nbody.rift` as hand-written arm64 code for macOS: the code a plain typed compiler would
produce. Each has a C driver (`fib.c`, `sieve.c`, `nbody.c`) that calls it and prints
the same checksum line as `rift run`. `rt.c` has the runtime functions the code calls:
the trap, list growth, and allocation. `rift.h` has the check macros and the register
use.

## The rules

1. Untagged values. An `I64` or `F64` local lives in a register for the whole
   function. A `Bool` list is a byte array. `nbody`'s bodies are an array of
   seven-`F64` records, in place.
2. One Rift statement at a time, in source order. No loop unrolling, no vector
   instructions, no reordering of loops, no strength reduction except what a single
   instruction gives, no removal of a check because it cannot fail.
3. Every integer `+`, `-`, `*` is followed by a branch on overflow to a trap label.
   Division and remainder would check the divisor and the one overflowing case; none
   of the three programs divides integers.
4. Every list index is compared with the length and branches to a trap.
5. A step budget in a register (`x27`) is decremented and tested at every backward
   jump and every call. Prelude calls count, as in `rift run --max-steps`.
6. Every call checks a depth counter (`x28`) against 100,000 frames.
7. A call uses `bl` and `ret` and the normal calling convention. No inlining.
8. `f64_sqrt` is the `fsqrt` instruction.

## Variants

Each variant drops one rule, to price it. `rift.h` turns a check off with a
preprocessor flag:

| Flag | Rule | Built for |
|---|---|---|
| `NO_STEPS` | 5 | fib, sieve, nbody |
| `NO_OVERFLOW` | 3 | fib, sieve, nbody |
| `NO_INDEX` | 4 | sieve |
| `NO_DEPTH` | 6 | fib |
| all four | 3 to 6 | fib, sieve, nbody (`NAME-no-checks`) |

## Build and run

```
sh bench/ceiling/build.sh
target/ceiling/fib            # fib(32); `fib 40` for the larger size
target/ceiling/sieve-large    # n = 50,000,000
target/ceiling/nbody 1000     # a step budget of 1000: stops with a trap
python3 -I bench/ceiling/time.py bench/ceiling/times.spec
```

The drivers take a step budget as an argument, and have test entries that reach the
overflow and index traps (`fib test-add`, `sieve test-index`, `nbody test-index`). See
the comment at the top of each `.c` file.

`build.sh` also runs `large.py`, which writes larger-size copies of five benchmark
programs (fib, sieve, nbody, sort, records) in Rift, Go, and Rust into
`target/ceiling/large/` and builds them. Those programs finish in under 20 ms in some
language at the normal size.

`time.py` runs a list of commands 10 times each and prints the minimum user plus
system time and the peak memory, from `os.wait4`. `times.spec` lists every binary
plan 039 timed, with the checksum line each must print. `times-no-checks.spec` lists
the runs with every check off. Build Rift (`cargo build --release`) and the Go
program (see `bench/lang/README.md`) first.

When Rift has a typed compiler, compare its code for these three programs with these
files.

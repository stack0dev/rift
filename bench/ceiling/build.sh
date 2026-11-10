#!/bin/sh
# Builds the hand-written programs and their variants into target/ceiling/, and the
# larger-size copies of the benchmark programs into target/ceiling/large/. Run from
# the repository root.
#
#   target/ceiling/fib, fib-no-steps, fib-no-overflow, fib-no-depth
#   target/ceiling/sieve, sieve-no-steps, sieve-no-overflow, sieve-no-index
#   target/ceiling/nbody, nbody-no-steps, nbody-no-overflow
#   NAME-no-checks for all three: every check off (rules 3 to 6 dropped together)
#   the sieve and nbody names with -large: 50,000,000 and 2,000,000 steps
#     (fib takes its size as an argument: `fib 40`)
#   target/ceiling/large/rust/NAME and NAME-checked, large/go, large/rift/NAME.rift
set -eu

dir=bench/ceiling
out=target/ceiling
mkdir -p "$out"

# The C driver and runtime are built with -O2; they run only before and after the
# hand-written code.
build() {
  name=$1
  shift
  clang -O2 "$@" -o "$out/$name" "$dir/$prog.S" "$dir/$prog.c" "$dir/rt.c"
}

prog=fib
build fib
build fib-no-steps -DNO_STEPS
build fib-no-overflow -DNO_OVERFLOW
build fib-no-depth -DNO_DEPTH
build fib-no-checks -DNO_STEPS -DNO_OVERFLOW -DNO_INDEX -DNO_DEPTH

prog=sieve
for size in "" "-large"; do
  flag=""
  [ "$size" = "-large" ] && flag="-DN=50000000"
  build sieve$size $flag
  build sieve-no-steps$size $flag -DNO_STEPS
  build sieve-no-overflow$size $flag -DNO_OVERFLOW
  build sieve-no-index$size $flag -DNO_INDEX
  build sieve-no-checks$size $flag -DNO_STEPS -DNO_OVERFLOW -DNO_INDEX -DNO_DEPTH
done

prog=nbody
for size in "" "-large"; do
  flag=""
  [ "$size" = "-large" ] && flag="-DNSTEPS=2000000"
  build nbody$size $flag
  build nbody-no-steps$size $flag -DNO_STEPS
  build nbody-no-overflow$size $flag -DNO_OVERFLOW
  build nbody-no-checks$size $flag -DNO_STEPS -DNO_OVERFLOW -DNO_INDEX -DNO_DEPTH
done

large=$out/large
python3 -I "$dir/large.py" "$large/src"
mkdir -p "$large/rust" "$large/rift"
for f in "$large"/src/rs/*.rs; do
  name=$(basename "$f" .rs)
  rustc --edition 2021 -C opt-level=3 -C target-cpu=native \
    -o "$large/rust/$name" "$f"
  rustc --edition 2021 -C opt-level=3 -C target-cpu=native -C overflow-checks=on \
    -o "$large/rust/$name-checked" "$f"
done
cp "$large"/src/rift/*.rift "$large/rift/"
(cd "$large/src/go" && go build -o ../../go .)
echo "built: $(ls "$out" | grep -cv '^large$') hand-written, $(ls "$large/rust" | wc -l | tr -d ' ') Rust, 1 Go, $(ls "$large/rift" | wc -l | tr -d ' ') Rift"

#!/bin/sh
# Builds the three C programs (loop, sieve, nbody; plan 097) into target/langbench-c/
# with `cc -O2`. Run from the repository root.
set -eu

src=bench/lang/c
out=target/langbench-c
mkdir -p "$out"
for f in "$src"/*.c; do
  name=$(basename "$f" .c)
  cc -O2 -o "$out/$name" "$f"
done
ls "$out" | wc -l | sed 's/^ */built: /'

#!/bin/sh
# Builds the thirteen Rust programs (the ten of run.rift, tasks, tree, and hash) twice
# into target/langbench-rs/: NAME with
# -C opt-level=3 -C target-cpu=native, and NAME-checked with integer overflow
# checks on as well. Run from the repository root.
set -eu

src=bench/lang/rs
out=target/langbench-rs
mkdir -p "$out"
for f in "$src"/*.rs; do
  name=$(basename "$f" .rs)
  rustc --edition 2021 -C opt-level=3 -C target-cpu=native \
    -o "$out/$name" "$f"
  rustc --edition 2021 -C opt-level=3 -C target-cpu=native -C overflow-checks=on \
    -o "$out/$name-checked" "$f"
done
ls "$out" | wc -l | sed 's/^ */built: /'

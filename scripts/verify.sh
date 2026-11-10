#!/bin/sh
# Runs every check for this repository. From any directory:
#   sh scripts/verify.sh
set -eu
cd "$(dirname "$0")/.."

cargo fmt --check
cargo clippy --release --all-targets -- -D warnings
# The default mode, `typed`: number functions as machine code built from the typed form.
cargo test --release
# The whole suite again with number loops as machine code in the interpreter. The
# results must be the same as in the default mode.
RIFT_NATIVE=loops cargo test --release
# And with every function as machine code.
RIFT_NATIVE=functions cargo test --release
# And with number functions in the typed interpreter (src/tir/), the reference for
# machine code built from the typed form.
RIFT_NATIVE=tir cargo test --release

# The fault-injection tests replace libc calls with DYLD_INSERT_LIBRARIES.
if [ "$(uname)" = Darwin ]; then
  sh tests/fault/run.sh
else
  echo "verify: skipped the fault-injection tests (macOS only)" >&2
fi

# Miri checks the unsafe code in src/items.rs and src/thin.rs. It needs the nightly toolchain:
#   rustup toolchain install nightly --component miri
if cargo +nightly miri --version >/dev/null 2>&1; then
  cargo +nightly miri test --lib -- items:: thin:: value::
else
  echo "verify: skipped Miri (the nightly toolchain with miri is not installed)" >&2
fi

echo "verify: ok"

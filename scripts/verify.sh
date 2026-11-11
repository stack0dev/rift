#!/bin/sh
# Runs every check for this repository. From any directory:
#   sh scripts/verify.sh
set -eu
cd "$(dirname "$0")/.."

cargo fmt --check
cargo clippy --release --all-targets -- -D warnings
# The default mode, `typed`: every function as machine code built from the typed form.
cargo test --release
# The whole suite again with every function in the typed interpreter (src/tir/), the
# reference for machine code. The results must be the same as in the default mode.
RIFT_NATIVE=tir cargo test --release
# And in the bytecode interpreter, the oracle the comparison tests use.
RIFT_NATIVE=off cargo test --release

# The fault-injection tests replace libc calls with DYLD_INSERT_LIBRARIES.
if [ "$(uname)" = Darwin ]; then
  sh tests/fault/run.sh
else
  echo "verify: skipped the fault-injection tests (macOS only)" >&2
fi

# Miri checks the unsafe code in src/items.rs, src/thin.rs, and src/search.rs. It needs the nightly toolchain:
#   rustup toolchain install nightly --component miri
if cargo +nightly miri --version >/dev/null 2>&1; then
  cargo +nightly miri test --lib -- items:: thin:: value:: search::
else
  echo "verify: skipped Miri (the nightly toolchain with miri is not installed)" >&2
fi

echo "verify: ok"

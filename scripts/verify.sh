#!/bin/sh
# Runs every check for this repository. From any directory:
#   sh scripts/verify.sh
set -eu
cd "$(dirname "$0")/.."

cargo fmt --check
cargo clippy --release --all-targets -- -D warnings
# The default mode, `typed`: every function as machine code built from the typed form.
# The suite has the short form of the fuzz of proved sites (plan 096): 300 generated
# programs, in `src/stops/tests/fuzz.rs`, and 200 of the shapes of plan 097, in
# `src/stops/tests/removed_fuzz.rs`. The long forms:
#   RIFT_STOPS_FUZZ=20000 cargo test --release --lib stops::tests::fuzz::the_long -- --ignored --nocapture
#   RIFT_STOPS_FUZZ=20000 cargo test --release --lib stops::tests::removed_fuzz::the_long -- --ignored --nocapture
cargo test --release
# The whole suite again with every function in the typed interpreter (src/tir/), the
# reference for machine code. The results must be the same as in the default mode.
RIFT_NATIVE=tir cargo test --release
# And in the bytecode interpreter, the oracle the comparison tests use.
RIFT_NATIVE=off cargo test --release
# And with every check kept and every proved site watched (plan 097): the typed
# interpreter and machine code leave out the checks of proved sites, and here a check
# that fails at one ends its test with a panic. Measured on 2026-11-17: about as long
# as one of the three passes above.
RIFT_AUDIT_PROOFS=1 cargo test --release

# The end of an entry while tasks wait on the network, many times under load (plan 093):
# the short form, under a minute.
sh scripts/stress-end-of-entry.sh --short

# A debug build runs the checks that a release build leaves out: `debug_assert!`, the
# checks that machine code calls (`rt_check_list`, `rt_check_part`, `rt_check_count`,
# `rt_check_borrow`, `rt_check_lent`), and the slot tag checks of the runtime functions.
# The whole suite in a debug build takes about 30 minutes in each mode, most of it in
# the tests that run every benchmark program in every mode, so this runs the default
# mode without those tests:
#   every_benchmark_program_agrees (review_functions, review_typed_code, review_tir)
#   the_benchmark_programs_agree (review_owned, review_owned_code)
#   a_typed_run_of_each_benchmark_builds_no_bytecode (review_lower)
#   the_main_of_every_benchmark_runs_as_machine_code (review_owned_code)
# Measured on 2026-11-11: about 8 minutes on a busy 28-core machine.
cargo test -- \
  --skip every_benchmark_program_agrees \
  --skip the_benchmark_programs_agree \
  --skip a_typed_run_of_each_benchmark_builds_no_bytecode \
  --skip the_main_of_every_benchmark_runs_as_machine_code

# The fault-injection tests replace libc calls with DYLD_INSERT_LIBRARIES.
if [ "$(uname)" = Darwin ]; then
  sh tests/fault/run.sh
else
  echo "verify: skipped the fault-injection tests (macOS only)" >&2
fi

# Miri checks the unsafe code in src/items.rs, src/thin.rs, and src/search.rs. It needs the nightly toolchain:
#   rustup toolchain install nightly --component miri
if cargo +nightly miri --version >/dev/null 2>&1; then
  cargo +nightly miri test --lib -- items:: map:: thin:: value:: handle:: search:: tasks:: channel:: lock::
else
  echo "verify: skipped Miri (the nightly toolchain with miri is not installed)" >&2
fi

echo "verify: ok"

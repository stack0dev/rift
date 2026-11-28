#!/bin/sh
# Runs checks for this repository. From any directory:
#   sh scripts/verify.sh          # full suite (skips redundant non-runtime repeats and unchanged Miri)
#   sh scripts/verify.sh --fast   # quick iteration check (~2-3 min: fmt, clippy, release typed tests)
#   sh scripts/verify.sh --all    # full suite including Miri unconditionally
set -eu
cd "$(dirname "$0")/.."

MODE="default"
case "${1:-}" in
  "") ;;
  --fast) MODE="fast" ;;
  --all) MODE="all" ;;
  *)
    echo "usage: sh scripts/verify.sh [--fast|--all]" >&2
    exit 2
    ;;
esac

cargo fmt --check
cargo clippy --release --all-targets -- -D warnings

if [ "$MODE" = "fast" ]; then
  cargo test --release -- \
    --skip the_solution_agent_passes_every_measured_task \
    --skip oracles_fail_on_starters_and_pass_on_solutions \
    --skip generated_sequences_of_saves_agree_with_a_rebuild
  echo "verify (--fast): ok"
  exit 0
fi

# The default mode, `typed`: runs every test, including the sync fuzz sequences and
# benchmark-harness tests once.
# The suite has the short form of the fuzz of proved sites (plan 096): 300 generated
# programs, in `src/stops/tests/fuzz.rs`, and 200 of the shapes of plan 097, in
# `src/stops/tests/removed_fuzz.rs`. The long forms:
#   RIFT_STOPS_FUZZ=20000 cargo test --release --lib stops::tests::fuzz::the_long -- --ignored --nocapture
#   RIFT_STOPS_FUZZ=20000 cargo test --release --lib stops::tests::removed_fuzz::the_long -- --ignored --nocapture
cargo test --release

# In the secondary execution modes (`tir`, `off`, and `RIFT_AUDIT_PROOFS=1`), skip the
# heavy tests that exercise only file sync or external benchmark harnesses and do not
# depend on `RIFT_NATIVE` (already run in `typed` above).
SKIP_NON_RUNTIME="\
  --skip the_solution_agent_passes_every_measured_task \
  --skip oracles_fail_on_starters_and_pass_on_solutions \
  --skip generated_sequences_of_saves_agree_with_a_rebuild"

# The whole suite again with every function in the typed interpreter (src/tir/), the
# reference for machine code. The results must be the same as in the default mode.
# shellcheck disable=SC2086
RIFT_NATIVE=tir cargo test --release -- $SKIP_NON_RUNTIME
# And in the bytecode interpreter, the oracle the comparison tests use.
# shellcheck disable=SC2086
RIFT_NATIVE=off cargo test --release -- $SKIP_NON_RUNTIME
# And with every check kept and every proved site watched (plan 097): the typed
# interpreter and machine code leave out the checks of proved sites, and here a check
# that fails at one ends its test with a panic.
# shellcheck disable=SC2086
RIFT_AUDIT_PROOFS=1 cargo test --release -- $SKIP_NON_RUNTIME

# The end of an entry while tasks wait on the network, many times under load (plan 093):
# the short form, under a minute.
sh scripts/stress-end-of-entry.sh --short

# A debug build runs the checks that a release build leaves out: `debug_assert!`, the
# checks that machine code calls (`rt_check_list`, `rt_check_part`, `rt_check_count`,
# `rt_check_borrow`, `rt_check_lent`), and the slot tag checks of the runtime functions.
# Skip the slow benchmark and external-harness tests that add ~25 minutes in debug mode.
cargo test -- \
  --skip every_benchmark_program_agrees \
  --skip the_benchmark_programs_agree \
  --skip a_typed_run_of_each_benchmark_builds_no_bytecode \
  --skip the_main_of_every_benchmark_runs_as_machine_code \
  --skip the_solution_agent_passes_every_measured_task \
  --skip oracles_fail_on_starters_and_pass_on_solutions

# The fault-injection tests replace libc calls with DYLD_INSERT_LIBRARIES.
if [ "$(uname)" = Darwin ]; then
  sh tests/fault/run.sh
else
  echo "verify: skipped the fault-injection tests (macOS only)" >&2
fi

# Miri checks the unsafe code in src/items.rs, src/thin.rs, src/search.rs, and the
# runtime concurrency primitives. Run unconditionally with `--all`, or automatically
# whenever any of those files have uncommitted changes.
RUN_MIRI=0
if [ "$MODE" = "all" ]; then
  RUN_MIRI=1
elif git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  CHANGED="$(git diff --name-only HEAD -- \
    src/items.rs src/map.rs src/thin.rs src/value.rs src/handle.rs \
    src/search.rs src/tasks.rs src/channel.rs src/lock.rs 2>/dev/null || true)"
  if [ -n "$CHANGED" ]; then
    RUN_MIRI=1
  fi
else
  RUN_MIRI=1
fi

if [ "$RUN_MIRI" = "1" ]; then
  if cargo +nightly miri --version >/dev/null 2>&1; then
    cargo +nightly miri test --lib -- items:: map:: thin:: value:: handle:: search:: tasks:: channel:: lock::
  else
    echo "verify: skipped Miri (the nightly toolchain with miri is not installed)" >&2
  fi
else
  echo "verify: skipped Miri (no unsafe runtime files changed; pass --all to run)" >&2
fi

echo "verify: ok"

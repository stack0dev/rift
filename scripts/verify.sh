#!/bin/sh
# Runs checks for this repository. From any directory:
#   sh scripts/verify.sh          # full suite (parallel test binaries + scoped Miri)
#   sh scripts/verify.sh --fast   # quick iteration check (~1 min: fmt, clippy, release typed tests)
#   sh scripts/verify.sh --all    # full suite including all debug stress tests and all Miri modules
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

USE_PARALLEL=0
if command -v python3 >/dev/null 2>&1 && [ -f scripts/run-tests.py ]; then
  USE_PARALLEL=1
fi

cargo fmt --check
cargo clippy --release --all-targets -- -D warnings

if [ "$MODE" = "fast" ]; then
  if [ "$USE_PARALLEL" = "1" ]; then
    python3 scripts/run-tests.py --profile release --mode typed \
      --skip the_solution_agent_passes_every_measured_task \
      --skip oracles_fail_on_starters_and_pass_on_solutions \
      --skip generated_sequences_of_saves_agree_with_a_rebuild
  else
    cargo test --release -- \
      --skip the_solution_agent_passes_every_measured_task \
      --skip oracles_fail_on_starters_and_pass_on_solutions \
      --skip generated_sequences_of_saves_agree_with_a_rebuild
  fi
  echo "verify (--fast): ok"
  exit 0
fi

# Release suite across all four execution modes:
#   typed : default arm64 native machine code (runs every test including sync fuzz and harness)
#   tir   : typed interpreter (reference for machine code)
#   off   : bytecode interpreter (comparison oracle)
#   audit : RIFT_AUDIT_PROOFS=1 (every check kept and every proved site watched, plan 097)
# The suite has the short form of the fuzz of proved sites (plan 096): 300 generated
# programs, in `src/stops/tests/fuzz.rs`, and 200 of the shapes of plan 097, in
# `src/stops/tests/removed_fuzz.rs`. The long forms:
#   RIFT_STOPS_FUZZ=20000 cargo test --release --lib stops::tests::fuzz::the_long -- --ignored --nocapture
#   RIFT_STOPS_FUZZ=20000 cargo test --release --lib stops::tests::removed_fuzz::the_long -- --ignored --nocapture
if [ "$USE_PARALLEL" = "1" ]; then
  python3 scripts/run-tests.py --profile release \
    --mode typed --mode tir --mode off --mode audit \
    --mode-skip tir=the_solution_agent_passes_every_measured_task \
    --mode-skip tir=oracles_fail_on_starters_and_pass_on_solutions \
    --mode-skip tir=generated_sequences_of_saves_agree_with_a_rebuild \
    --mode-skip off=the_solution_agent_passes_every_measured_task \
    --mode-skip off=oracles_fail_on_starters_and_pass_on_solutions \
    --mode-skip off=generated_sequences_of_saves_agree_with_a_rebuild \
    --mode-skip audit=the_solution_agent_passes_every_measured_task \
    --mode-skip audit=oracles_fail_on_starters_and_pass_on_solutions \
    --mode-skip audit=generated_sequences_of_saves_agree_with_a_rebuild
else
  cargo test --release
  SKIP_NON_RUNTIME="\
    --skip the_solution_agent_passes_every_measured_task \
    --skip oracles_fail_on_starters_and_pass_on_solutions \
    --skip generated_sequences_of_saves_agree_with_a_rebuild"
  # shellcheck disable=SC2086
  RIFT_NATIVE=tir cargo test --release -- $SKIP_NON_RUNTIME
  # shellcheck disable=SC2086
  RIFT_NATIVE=off cargo test --release -- $SKIP_NON_RUNTIME
  # shellcheck disable=SC2086
  RIFT_AUDIT_PROOFS=1 cargo test --release -- $SKIP_NON_RUNTIME
fi

# The end of an entry while tasks wait on the network, many times under load (plan 093):
# the short form, under a minute.
sh scripts/stress-end-of-entry.sh --short

# A debug build runs the checks that a release build leaves out: `debug_assert!`, the
# checks that machine code calls (`rt_check_list`, `rt_check_part`, `rt_check_count`,
# `rt_check_borrow`, `rt_check_lent`), and the slot tag checks of the runtime functions.
# Skip the slow benchmark and external-harness tests, and in default mode also skip the
# multi-minute unoptimized scale loops that already ran in all four release modes above.
DEBUG_SKIPS="\
  --skip every_benchmark_program_agrees \
  --skip the_benchmark_programs_agree \
  --skip a_typed_run_of_each_benchmark_builds_no_bytecode \
  --skip the_main_of_every_benchmark_runs_as_machine_code \
  --skip the_solution_agent_passes_every_measured_task \
  --skip oracles_fail_on_starters_and_pass_on_solutions"
if [ "$MODE" = "default" ]; then
  DEBUG_SKIPS="$DEBUG_SKIPS \
    --skip generated_sequences_of_saves_agree_with_a_rebuild \
    --skip a_save_that_changes_most_of_a_large_project_rebuilds \
    --skip hidden_for_slots_must_not_wrap \
    --skip a_hundred_thousand_tasks_in_one_list_give_the_result_of_one_thread \
    --skip the_tree_of_the_benchmark_at_a_small_size_agrees_with_one_thread_two_hundred_times \
    --skip a_task_copied_and_waited_for_by_two_tasks_agrees_with_one_thread_two_hundred_times"
fi
if [ "$USE_PARALLEL" = "1" ]; then
  # shellcheck disable=SC2086
  python3 scripts/run-tests.py --profile debug --mode typed $DEBUG_SKIPS
else
  # shellcheck disable=SC2086
  cargo test -- $DEBUG_SKIPS
fi

# The fault-injection tests replace libc calls with DYLD_INSERT_LIBRARIES.
if [ "$(uname)" = Darwin ]; then
  sh tests/fault/run.sh
else
  echo "verify: skipped the fault-injection tests (macOS only)" >&2
fi

# Miri checks the unsafe code in src/items.rs, src/thin.rs, src/search.rs, and the
# runtime concurrency primitives. `--all` runs all 11 modules unconditionally; default
# mode runs the reverse-dependency closure of whichever unsafe runtime files changed.
ALL_MIRI_MODS="items:: map:: thin:: value:: handle:: search:: tasks:: channel:: lock:: pool:: loan::"
MIRI_MODS=""
add_miri_mod() {
  case " $MIRI_MODS " in
    *" $1 "*) ;;
    *) MIRI_MODS="${MIRI_MODS:+$MIRI_MODS }$1" ;;
  esac
}

if [ "$MODE" = "all" ]; then
  MIRI_MODS="$ALL_MIRI_MODS"
elif git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  CHANGED="$(git diff --name-only HEAD -- \
    src/items.rs src/map.rs src/thin.rs src/value.rs src/handle.rs \
    src/search.rs src/tasks.rs src/channel.rs src/lock.rs src/pool.rs \
    src/loan.rs 2>/dev/null || true)"
  for f in $CHANGED; do
    case "$f" in
      src/thin.rs|src/value.rs|src/loan.rs)
        MIRI_MODS="$ALL_MIRI_MODS"
        break
        ;;
      src/items.rs)
        add_miri_mod "items::"
        add_miri_mod "map::"
        add_miri_mod "value::"
        ;;
      src/map.rs)
        add_miri_mod "map::"
        add_miri_mod "value::"
        ;;
      src/handle.rs)
        add_miri_mod "handle::"
        add_miri_mod "value::"
        add_miri_mod "tasks::"
        add_miri_mod "channel::"
        ;;
      src/tasks.rs|src/channel.rs)
        add_miri_mod "tasks::"
        add_miri_mod "channel::"
        add_miri_mod "value::"
        add_miri_mod "handle::"
        ;;
      src/lock.rs)
        add_miri_mod "lock::"
        add_miri_mod "tasks::"
        add_miri_mod "channel::"
        ;;
      src/search.rs)
        add_miri_mod "search::"
        ;;
      src/pool.rs)
        add_miri_mod "pool::"
        ;;
    esac
  done
else
  MIRI_MODS="$ALL_MIRI_MODS"
fi

if [ -n "$MIRI_MODS" ]; then
  if cargo +nightly miri --version >/dev/null 2>&1; then
    echo "verify: running Miri on: $MIRI_MODS"
    # shellcheck disable=SC2086
    cargo +nightly miri test --lib -- $MIRI_MODS
  else
    echo "verify: skipped Miri (the nightly toolchain with miri is not installed)" >&2
  fi
else
  echo "verify: skipped Miri (no unsafe runtime files changed; pass --all to run)" >&2
fi

if [ "$USE_PARALLEL" = "1" ]; then
  python3 -B bench/lang/test_scorecard.py
  python3 -B bench/lang/scorecard.py --check
fi

echo "verify: ok"

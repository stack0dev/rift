#!/bin/sh
# Runs the fault-injection tests on macOS. From the repository root:
#   sh tests/fault/run.sh
set -eu
mkdir -p target/fault
for f in fail_flush fail_checkpoint fail_backup crash_sync; do
  cc -dynamiclib -o "target/$f.dylib" "tests/fault/$f.c"
done
run() {
  DYLD_INSERT_LIBRARIES="$PWD/target/$1.dylib" RIFT_FAULT_MARKER="$PWD/target/fault/$1-marker" \
    cargo test --release --test "$2" "$3" -- --exact --ignored
}
run fail_flush review_wal2 a_commit_that_cannot_be_undone_for_certain_stops_writing
run fail_checkpoint review_wal3 a_failed_checkpoint_does_not_hide_a_later_commit
run fail_backup review_wal3 a_backup_that_could_not_be_flushed_is_flushed_before_replacing
run crash_sync sync a_crash_before_any_step_of_a_sync_in_place_loses_no_text_and_reuses_no_snapshot

#!/bin/sh
# Runs the end of an entry while tasks wait on the network many times, under load
# (plan 093): the program of
# `the_end_of_main_lists_every_task_that_waits_on_the_network_in_one_order` in each row of
# modes, thread counts, recording or not, and cases, through the ignored test
# `stress_the_end_of_the_entry_while_tasks_wait_on_the_network` of `tests/network.rs`.
# A run longer than the bound is a hang: the test samples its process into the output
# directory and exits, and this script goes on with the runs left in the row.
#
# Usage: sh scripts/stress-end-of-entry.sh [runs per row] [busy processes]
# Environment: MODES (default "off tir typed"), TASKS ("1 2 8"), RECORD ("1 0"),
# CASES ("return"), BOUND_S (30), OUT (a new directory under $TMPDIR).
# `--short` runs a short form for `scripts/verify.sh`: 8 threads, typed, recording,
# 300 runs, under 4 busy processes.
# Prints one line per row: mode, threads, recording, case, runs, wrong lists, hangs, and
# the load. Exits 1 when a row had a hang or a wrong list.
set -eu

cd "$(dirname "$0")/.."

if [ "${1:-}" = "--short" ]; then
    RUNS=300
    BUSY=4
    MODES=${MODES:-typed}
    TASKS=${TASKS:-8}
    RECORD=${RECORD:-1}
else
    RUNS=${1:-2000}
    BUSY=${2:-16}
fi
MODES=${MODES:-off tir typed}
TASKS=${TASKS:-1 2 8}
RECORD=${RECORD:-1 0}
CASES=${CASES:-return}
BOUND_S=${BOUND_S:-30}
OUT=${OUT:-$(mktemp -d "${TMPDIR:-/tmp}/rift-stress.XXXXXX")}
mkdir -p "$OUT"

BIN=$(cargo test --release --test network --no-run 2>&1 |
    sed -n 's/.*Executable tests\/network.rs (\(.*\))$/\1/p')
if [ -z "$BIN" ]; then
    echo "stress: the test binary of tests/network.rs did not build" >&2
    exit 1
fi

# The busy processes of this script, stopped by their ids when it ends.
busy=""
stop_busy() {
    for pid in $busy; do
        kill "$pid" 2>/dev/null || true
    done
}
trap stop_busy EXIT INT TERM
i=0
while [ "$i" -lt "$BUSY" ]; do
    yes >/dev/null &
    busy="$busy $!"
    i=$((i + 1))
done

failed=0
echo "stress: $RUNS runs per row, $BUSY busy processes, samples in $OUT"
for case in $CASES; do
    for mode in $MODES; do
        for tasks in $TASKS; do
            for record in $RECORD; do
                done_runs=0
                wrong=0
                hangs=0
                while [ "$done_runs" -lt "$RUNS" ]; do
                    left=$((RUNS - done_runs))
                    status=0
                    line=$(RIFT_STRESS_RUNS=$left RIFT_STRESS_MODE=$mode \
                        RIFT_STRESS_TASKS=$tasks RIFT_STRESS_RECORD=$record \
                        RIFT_STRESS_CASE=$case RIFT_STRESS_BOUND_S=$BOUND_S \
                        RIFT_STRESS_OUT=$OUT "$BIN" --ignored --exact --nocapture \
                        stress_the_end_of_the_entry_while_tasks_wait_on_the_network \
                        2>&1) || status=$?
                    echo "$line" | grep '^stress: .*: run [0-9]* printed' >&2 || true
                    summary=$(echo "$line" | grep '^stress: .*: runs ' | tail -1)
                    if [ -z "$summary" ]; then
                        echo "stress: the test ended with status $status and no summary:" >&2
                        echo "$line" >&2
                        exit 1
                    fi
                    r=$(echo "$summary" | sed 's/.*: runs \([0-9]*\) .*/\1/')
                    w=$(echo "$summary" | sed 's/.* wrong \([0-9]*\) .*/\1/')
                    h=$(echo "$summary" | sed 's/.* hangs \([0-9]*\).*/\1/')
                    if [ "$h" -gt 0 ]; then
                        echo "$summary" >&2
                        # The run that hung counts as a run.
                        r=$((r + 1))
                    fi
                    done_runs=$((done_runs + r))
                    wrong=$((wrong + w))
                    hangs=$((hangs + h))
                done
                load=$(uptime | sed 's/.*load averages*: *//')
                printf '%-6s %2s threads  record=%s  %-6s  runs %5d  wrong %4d  hangs %3d  load %s\n' \
                    "$mode" "$tasks" "$record" "$case" "$done_runs" "$wrong" "$hangs" "$load"
                if [ "$wrong" -gt 0 ] || [ "$hangs" -gt 0 ]; then
                    failed=1
                fi
            done
        done
    done
done
exit $failed

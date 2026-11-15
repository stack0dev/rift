#!/bin/sh
# Runs the end of an entry while tasks wait on the network many times, under load
# (plan 093): the program of
# `the_end_of_main_lists_every_task_that_waits_on_the_network_in_one_order` in each row of
# modes, thread counts, recording or not, and cases, through the ignored test
# `stress_the_end_of_the_entry_while_tasks_wait_on_the_network` of `tests/network.rs`.
# A run longer than the bound is a hang: the test samples its process into the output
# directory and exits, and this script goes on with the runs left in the row.
#
# The case `timed` (plan 094) runs another program: its entry returns while READERS
# tasks sleep, as many wait for a message with a time limit, and as many for a
# connection with one. Each run must end well when the times ended, with a line of
# every task; a run that ends another way counts as wrong. It makes no connection.
#
# Each connection holds a port of the machine's ephemeral range for 30 seconds after it
# closes, so the test paces its runs to at most PORTS connections in 30 seconds. A run
# whose program could not connect is counted as failed, not as a hang.
#
# With TESTS set (names of tests of tests/network.rs, or `all` for the whole file but
# this stress), it runs each named test alone instead, RUNS times, each once the machine
# holds fewer than QUIET (3000) ports in TIME_WAIT, with a bound of BOUND_S_TESTS seconds
# (600), and prints the runs, passes, failures, hangs, the most ports in TIME_WAIT seen,
# and the load.
#
# Usage: sh scripts/stress-end-of-entry.sh [runs per row] [busy processes]
# Environment: MODES (default "off tir typed"), TASKS ("1 2 8"), RECORD ("1 0"),
# CASES ("return timed"), READERS (100), PORTS (3000), BOUND_S (30), OUT (a new directory
# under $TMPDIR), BIN (a test binary of tests/network.rs built before, in place of a
# build now).
# `--short` runs the short form for `scripts/verify.sh` (under a minute): typed and
# off, 8 threads, recording, 10 readers, 150 runs each, under 4 busy processes.
# Prints one line per row: mode, threads, recording, case, readers, runs, wrong lists
# (not allowed by the rule of `Run::strand_unless_ready`), late lists (allowed: readers
# whose end of stream the system had not reported yet), failed connections, hangs, and
# the load. Exits 1 when a row had a hang, a wrong list, or a failed connection.
set -eu

cd "$(dirname "$0")/.."

if [ "${1:-}" = "--short" ]; then
    RUNS=150
    BUSY=4
    MODES=${MODES:-typed off}
    TASKS=${TASKS:-8}
    RECORD=${RECORD:-1}
    READERS=${READERS:-10}
else
    RUNS=${1:-2000}
    BUSY=${2:-16}
fi
MODES=${MODES:-off tir typed}
TASKS=${TASKS:-1 2 8}
RECORD=${RECORD:-1 0}
CASES=${CASES:-return timed}
READERS=${READERS:-100}
PORTS=${PORTS:-3000}
BOUND_S=${BOUND_S:-30}
# A directory this script made for the samples is removed at the end when no hang left
# a sample in it.
made_out=""
if [ -z "${OUT:-}" ]; then
    OUT=$(mktemp -d "${TMPDIR:-/tmp}/rift-stress.XXXXXX")
    made_out=1
fi
mkdir -p "$OUT"

# The busy processes of this script, stopped by their ids when it ends.
busy=""
stop_busy() {
    for pid in $busy; do
        kill "$pid" 2>/dev/null || true
    done
    if [ -n "$made_out" ]; then
        rmdir "$OUT" 2>/dev/null || true
    fi
}
trap stop_busy EXIT

BIN=${BIN:-$(cargo test --release --test network --no-run 2>&1 |
    sed -n 's/.*Executable tests\/network.rs (\(.*\))$/\1/p')}
if [ -z "$BIN" ]; then
    echo "stress: the test binary of tests/network.rs did not build" >&2
    exit 1
fi
trap 'exit 130' INT TERM
i=0
while [ "$i" -lt "$BUSY" ]; do
    yes >/dev/null &
    busy="$busy $!"
    i=$((i + 1))
done

# Named tests (TESTS): each runs alone RUNS times, once the machine holds fewer than
# QUIET ports in TIME_WAIT, with a bound of BOUND_S seconds; `all` runs the whole file
# but the stress test. A run that ends the bound is sampled and stopped.
run_tests() {
    for t in $TESTS; do
        k=0
        pass=0
        fail=0
        hang=0
        peak=0
        while [ "$k" -lt "$RUNS" ]; do
            while [ "$(netstat -an -p tcp | grep -c TIME_WAIT)" -ge "$QUIET" ]; do
                sleep 2
            done
            case $t in
                all) args="--skip stress_the_end" ;;
                *) args="--exact $t" ;;
            esac
            # shellcheck disable=SC2086
            "$BIN" $args >"$OUT/test-$t-$k.log" 2>&1 &
            pid=$!
            s=0
            while kill -0 "$pid" 2>/dev/null; do
                if [ "$s" -ge "$BOUND_S" ]; then
                    sample "$pid" 1 -file "$OUT/test-$t-$k.sample" >/dev/null 2>&1
                    kill "$pid" 2>/dev/null || true
                    break
                fi
                w=$(netstat -an -p tcp | grep -c TIME_WAIT)
                [ "$w" -gt "$peak" ] && peak=$w
                sleep 1
                s=$((s + 1))
            done
            status=0
            wait "$pid" 2>/dev/null || status=$?
            if [ "$s" -ge "$BOUND_S" ]; then
                hang=$((hang + 1))
                echo "stress: $t run $k hung, sampled to $OUT/test-$t-$k.sample" >&2
            elif [ "$status" -eq 0 ]; then
                pass=$((pass + 1))
            else
                fail=$((fail + 1))
                echo "stress: $t run $k failed, log $OUT/test-$t-$k.log" >&2
            fi
            k=$((k + 1))
        done
        load=$(uptime | sed 's/.*load averages*: *//')
        printf '%s  runs %d  passed %d  failed %d  hangs %d  most TIME_WAIT %d  load %s\n' \
            "$t" "$RUNS" "$pass" "$fail" "$hang" "$peak" "$load"
        if [ "$fail" -gt 0 ] || [ "$hang" -gt 0 ]; then
            failed=1
        fi
    done
}

failed=0
if [ -n "${TESTS:-}" ]; then
    QUIET=${QUIET:-3000}
    BOUND_S=${BOUND_S_TESTS:-600}
    echo "stress: $RUNS runs per test, $BUSY busy processes, logs in $OUT"
    run_tests
    exit $failed
fi
echo "stress: $RUNS runs per row, $READERS readers, $BUSY busy processes, samples in $OUT"
for case in $CASES; do
    for mode in $MODES; do
        for tasks in $TASKS; do
            for record in $RECORD; do
                done_runs=0
                wrong=0
                late=0
                fails=0
                hangs=0
                while [ "$done_runs" -lt "$RUNS" ]; do
                    left=$((RUNS - done_runs))
                    status=0
                    line=$(RIFT_STRESS_RUNS=$left RIFT_STRESS_MODE=$mode \
                        RIFT_STRESS_TASKS=$tasks RIFT_STRESS_RECORD=$record \
                        RIFT_STRESS_CASE=$case RIFT_STRESS_READERS=$READERS \
                        RIFT_STRESS_PORTS=$PORTS RIFT_STRESS_BOUND_S=$BOUND_S \
                        RIFT_STRESS_OUT=$OUT "$BIN" --ignored --exact --nocapture \
                        stress_the_end_of_the_entry_while_tasks_wait_on_the_network \
                        2>&1) || status=$?
                    printf '%s\n' "$line" | grep '^stress: .*: run [0-9]* ' >&2 || true
                    summary=$(printf '%s\n' "$line" | grep '^stress: .*: runs ' | tail -1)
                    if [ -z "$summary" ]; then
                        echo "stress: the test ended with status $status and no summary:" >&2
                        printf '%s\n' "$line" >&2
                        exit 1
                    fi
                    r=$(echo "$summary" | sed 's/.*: runs \([0-9]*\) .*/\1/')
                    w=$(echo "$summary" | sed 's/.* wrong \([0-9]*\) .*/\1/')
                    l=$(echo "$summary" | sed 's/.* late \([0-9]*\) .*/\1/')
                    f=$(echo "$summary" | sed 's/.* failed \([0-9]*\) .*/\1/')
                    h=$(echo "$summary" | sed 's/.* hangs \([0-9]*\).*/\1/')
                    if [ "$h" -gt 0 ]; then
                        echo "$summary" >&2
                    fi
                    # The run that hung or could not connect counts as a run.
                    done_runs=$((done_runs + r + h + f))
                    wrong=$((wrong + w))
                    late=$((late + l))
                    fails=$((fails + f))
                    hangs=$((hangs + h))
                done
                load=$(uptime | sed 's/.*load averages*: *//')
                printf '%-6s %2s threads  record=%s  %-6s  readers %3d  runs %5d  wrong %4d  late %4d  failed %3d  hangs %3d  load %s\n' \
                    "$mode" "$tasks" "$record" "$case" "$READERS" "$done_runs" "$wrong" \
                    "$late" "$fails" "$hangs" "$load"
                if [ "$wrong" -gt 0 ] || [ "$hangs" -gt 0 ] || [ "$fails" -gt 0 ]; then
                    failed=1
                fi
            done
        done
    done
done
exit $failed

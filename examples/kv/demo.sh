#!/bin/sh
# The demo of docs/showcase.md, on loopback only. Run from the repository's root after
# `cargo build --release`:
#
#   sh examples/kv/demo.sh
#
# 1. Starts examples/kv on 127.0.0.1, port 0, on 8 threads, and records the run.
# 2. Runs examples/kv_load against it, a new seed each round, until an invariant
#    breaks or ROUNDS rounds (50) have run.
# 3. Stops the service with POST /shutdown and keeps the trace.
# 4. Replays the trace 20 times on --tasks 1 and 20 times on --tasks 8, with no client
#    and no network, and compares each replay's output and exit status with the run's.
# 5. Prints the store's events around the first time a counter went below zero, with the
#    values of the messages it received (`rift trace`).
#
# RIFT sets the binary (target/release/rift), ROUNDS the bound on rounds, and TRACE
# where the trace goes (a new temporary directory by default).

set -eu
rift=${RIFT:-target/release/rift}
rounds=${ROUNDS:-50}
out=$(mktemp -d)
trace=${TRACE:-$out/kv.trace}
service=
trap '[ -n "$service" ] && kill "$service" 2>/dev/null; rm -f "$out"/*.out "$out"/*.err' EXIT

"$rift" run examples/kv --record "$trace" --tasks 8 -- 127.0.0.1:0 \
  > "$out/service.out" 2> "$out/service.err" &
service=$!
while [ ! -s "$out/service.out" ]; do sleep 0.05; done
address=$(head -1 "$out/service.out")
echo "== the service listens on $address and records to $trace"

round=0
status=0
while [ $round -lt "$rounds" ]; do
  round=$((round + 1))
  set +e
  "$rift" run examples/kv_load --tasks 8 -- "$address" 16 200 $round > "$out/load.out" 2>&1
  status=$?
  set -e
  [ $status -eq 0 ] || break
done
echo "== round $round of the load (16 connections, 200 requests each, seed $round)"
cat "$out/load.out"
case $status in
  0) echo "== no invariant broke in $rounds rounds" ;;
  1) echo "== an invariant broke in round $round" ;;
  *) echo "== the load ended with status $status"; exit 1 ;;
esac

"$rift" run examples/kv_load -- "$address" shutdown
set +e
wait "$service"
recorded=$?
set -e
service=
echo "== the service ended with status $recorded and printed:"
cat "$out/service.out"
echo "== the trace has $(wc -l < "$trace" | tr -d ' ') lines"

for tasks in 1 8; do
  same=0
  k=0
  while [ $k -lt 20 ]; do
    k=$((k + 1))
    set +e
    "$rift" run examples/kv --replay "$trace" --tasks $tasks > "$out/replay.out" 2> "$out/replay.err"
    got=$?
    set -e
    if [ $got -eq $recorded ] && cmp -s "$out/replay.out" "$out/service.out" &&
      cmp -s "$out/replay.err" "$out/service.err"; then
      same=$((same + 1))
    fi
  done
  echo "== replays on --tasks $tasks: $same of 20 printed the same output and ended with status $recorded"
done

[ $status -eq 1 ] || exit 0

# The store (task 1) prints a line when a counter goes below zero. `rift trace` replays the
# trace and prints its events with the values of the channel messages: the first of those
# prints, then the requests for that counter among the 60 events of the store before it,
# each with the worker that sent it.
echo "== the first counter below zero"
first=$("$rift" trace examples/kv --replay "$trace" --format text --grep "store: counter" --limit 1)
echo "$first"
# The first word of the line is the event's number, and the word after `store: counter`
# the counter's name.
set -f
set -- $first
set +f
seq=$1
name=${first#*store: counter }
name=${name%% *}
echo "== the requests for $name that the store received before event $seq"
"$rift" trace examples/kv --replay "$trace" --format text --around "$seq" --context 60 \
  --to "$seq" --grep "\"$name\""

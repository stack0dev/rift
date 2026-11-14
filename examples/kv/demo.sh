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
# 5. Prints the lines of the trace around the first time a counter went below zero.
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

# The store (task 1) prints a line when a counter goes below zero. Before that line, the
# store received the request numbered K on its channel #2: an `Add` of a worker W, the
# second request of W's transfer, whose first, numbered C, was its `Count`. A transfer
# of another worker V whose `Add` the store received between C and K took from the same
# counter after W read its balance. The awk program finds W and V and prints, from the
# first of their two transfers to the store's line: the transfers as the workers read
# them, the workers' sends to the store, and the store's receives of those sends: each
# with its line number and its task, and cut to 130 characters.
echo "== the trace around the first counter below zero"
awk '
function field(s, key,   i, rest) {
  i = index(s, "\"" key "\":")
  if (i == 0) return ""
  rest = substr(s, i + length(key) + 3)
  if (substr(rest, 1, 1) == "\"") {
    rest = substr(rest, 2)
    return substr(rest, 1, index(rest, "\"") - 1)
  }
  match(rest, /^[0-9]+/)
  return substr(rest, 1, RLENGTH)
}
function send(s) { return index(s, "{\"channel\":\"#2\",\"op\":\"send\"") }
function read(s) { return index(s, "\"effect\":\"net_read\"") }
{ line[NR] = $0 }
!at && index($0, "\"effect\":\"print\"") && index($0, "store: counter ") { at = NR }
END {
  if (!at) { print "no counter went below zero"; exit }
  store = field(line[at], "task")
  name = substr(line[at], index(line[at], "store: counter ") + 15)
  name = substr(name, 1, index(name, " ") - 1)
  want = "/transfer?from=" name "&"
  for (i = at; i > 0; i--)
    if (index(line[i], "{\"channel\":\"#2\",\"op\":\"receive\"")) { k = field(line[i], "n"); break }
  for (i = at; i > 0; i--)
    if (send(line[i]) && field(line[i], "n") == k) { sent = i; w = field(line[i], "task"); break }
  for (i = sent - 1; i > 0; i--)
    if (send(line[i]) && field(line[i], "task") == w) { counted = i; c = field(line[i], "n"); break }
  for (i = counted; i > 0; i--)
    if (read(line[i]) && field(line[i], "task") == w) { r = i; break }
  start = r
  for (j = counted + 1; j < sent && v == ""; j++) {
    t = field(line[j], "task")
    n = field(line[j], "n") + 0
    if (!send(line[j]) || t == w || n <= c + 0 || n >= k + 0) continue
    for (i = j - 1; i > 0; i--)
      if (read(line[i]) && field(line[i], "task") == t) break
    if (i == 0 || !index(line[i], want)) continue
    sends = 0
    for (m = i; m <= j; m++)
      if (send(line[m]) && field(line[m], "task") == t) sends++
    if (sends == 2) { v = t; if (i < start) start = i }
  }
  print "counter " name ": the store received the Count of worker task " w " as #2 number " c \
    " and its Add as number " k "; between them, the Add of the transfer of worker task " v
  for (i = start; i <= at; i++) {
    s = line[i]
    t = field(s, "task")
    keep = i == at
    if ((t == w || t == v) && ((read(s) && index(s, want)) || send(s))) {
      keep = 1
      if (send(s)) mine[field(s, "n")] = 1
    }
    if (t == store && index(s, "{\"channel\":\"#2\",\"op\":\"receive\"") && mine[field(s, "n")]) keep = 1
    if (keep) printf "%7d  task %-2s %s\n", i, t, substr(s, 1, 130)
  }
}' "$trace"

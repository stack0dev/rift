#!/bin/sh
# Runs the network benchmark: requests per second and latency of the Rift and the Go
# server on 64 connections for 10 seconds, and the resident memory of each with 900
# idle connections (IDLE; no more than 900, see below). Every address is 127.0.0.1 with port 0: each server prints the port
# it got. Run from the repository's root after the builds of README.md.

threads=${THREADS:-8}
idle=${IDLE:-900}
# Each idle connection is a task of the Rift server that waits, and each task that
# waits has a mapping of 16 MB of its own until plan 090 takes it away: 10,000 waiting
# tasks made the kernel of macOS panic on 2026-11-15.
if [ "$idle" -gt 900 ]; then
  echo "run.sh: no more than 900 idle connections until plan 090: each is a waiting task of the Rift server with a 16 MB mapping of its own, and 10,000 of them made the kernel of macOS panic" >&2
  exit 1
fi
out=$(mktemp -d)
trap 'kill $server 2>/dev/null; rm -f "$out"/*; rmdir "$out"' EXIT

# Starts server `$1` (rift or go), its output in $out/address, and waits for its address.
start() {
  rm -f "$out/address"
  case $1 in
    rift) target/release/rift run --tasks "$threads" bench/net/rift/server.rift -- 127.0.0.1:0 > "$out/address" & ;;
    go) env GOMAXPROCS="$threads" target/netbench-server 127.0.0.1:0 > "$out/address" & ;;
  esac
  server=$!
  while [ ! -s "$out/address" ]; do sleep 0.05; done
  address=$(head -1 "$out/address")
}

stop() {
  kill $server
  wait $server 2>/dev/null
}

ulimit -n $((2 * idle + 1000))

for side in rift go; do
  start $side
  echo "$side: $(target/netbench-load run "$address" 64 10)"
  stop

  start $side
  mkfifo "$out/hold"
  target/netbench-load idle "$address" "$idle" < "$out/hold" > "$out/ready" &
  load=$!
  exec 3> "$out/hold"
  while [ ! -s "$out/ready" ]; do sleep 0.1; done
  # Until the server has accepted every connection, or 20 seconds.
  k=0
  while [ "$(lsof -p $server 2>/dev/null | grep -c TCP)" -le "$idle" ] && [ $k -lt 200 ]; do
    sleep 0.1
    k=$((k + 1))
  done
  sleep 1
  echo "$side: $idle idle connections, resident $(ps -o rss= -p $server | tr -d ' ') KB"
  exec 3>&-
  wait $load
  rm -f "$out/hold" "$out/ready"
  stop
done

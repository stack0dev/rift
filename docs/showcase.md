# Showcase: a concurrent HTTP service whose failure replays exactly

`examples/kv` is a key-value service over HTTP/1.1, written in Rift only. It has a
concurrency bug in `/transfer`. A load client, also in Rift, finds the bug in a few
rounds. The run of the service is recorded, and the recording replays with the same
output and exit status on 1 thread and on 8, with no client and no network. The trace
shows the order of the two transfers that broke the invariant.

## The service

- `main` listens on the address of its first argument, prints the address, and accepts
  connections in a loop. It sends each connection on a `Channel<Conn>`.
- A fixed number of worker tasks (the second argument, 8 by default) take connections
  from that channel. A worker serves every request of a kept-alive connection, then takes
  the next connection.
- One store task owns a `Map<Text, Bytes>` and a `Map<Text, I64>`. A worker sends it a
  request on one channel and reads the answer on its own reply channel. A channel cannot
  be a record field, so `main` makes a list of reply channels, one per worker, and a
  request carries the worker's number.
- `examples/kv/http.rift` reads requests from `Bytes`: the request line, the headers (names
  compared without case), `Content-Length`, the query string, and percent-encoded keys.
  It has 92 examples, and `examples/kv/laws.rift` has 8 laws.

| Route | Answer |
|---|---|
| `GET /kv/KEY` | 200 with the bytes, or 404 |
| `PUT /kv/KEY` | stores the body, 204 |
| `DELETE /kv/KEY` | 204, or 404 |
| `GET /counter/NAME` | 200 with the number |
| `POST /counter/NAME/add?n=N` | adds `N`, 200 with the new number |
| `POST /transfer?from=A&to=B&n=N` | moves `N` from `A` to `B`, 204, or 409 when `A` holds less than `N` |
| `GET /sum` | the sum of every counter |
| `POST /shutdown` | 204; the service stops accepting, the workers end their connections, and `main` returns |

A head that does not parse is 400, a head above 16 KB or a body above 1 MB is 413,
`Transfer-Encoding` is 501, and the connection is then closed. A key, a name, or a
number that does not decode, or does not fit in `I64`, is 400 and the connection goes
on. Anything else is 404.

## The bug

The worker asks the store for the balance, checks it, and then sends two adds
(`examples/kv/kv.rift`):

```rift
  const balance = store.number(ask(me, asks, reply, store.Op.Count(from)))
  if balance < n {
    return bare(409)
  }
  const _ = ask(me, asks, reply, store.Op.Add(from, -n))
  const _ = ask(me, asks, reply, store.Op.Add(to, n))
```

Between those requests the store serves the other workers. Two transfers from one
counter can both read the same balance, both pass the check, and both take from it, so
the counter goes below zero. The store prints a line when that happens.
`examples/kv_fixed` sends one `Transfer` request, which the store performs in one step.
The two directories differ in this function only; `tests/showcase.rs` checks that.

`examples/kv_load` opens 16 connections, each a task, and sends 200 requests on each,
chosen by a generator from a seed (no `random` effect). It checks every answer one client
can check alone. At the end it checks that the sum is the start sum plus what the
clients added, and that no counter is below zero, neither at the end nor in any answer
a client got. Its exit status is 1 when an invariant is broken.

## Commands

```sh
cargo build --release
target/release/rift run examples/kv --record kv.trace --tasks 8 -- 127.0.0.1:0
target/release/rift run examples/kv_load --tasks 8 -- 127.0.0.1:PORT 16 200 1
target/release/rift run examples/kv_load -- 127.0.0.1:PORT shutdown
target/release/rift run examples/kv --replay kv.trace --tasks 8
sh examples/kv/demo.sh
```

`examples/kv/demo.sh` does all of it on loopback: it starts the service with a recording,
runs the load with a new seed each round until an invariant breaks (50 rounds at most),
sends `/shutdown`, replays the trace 20 times on `--tasks 1` and 20 times on `--tasks 8`,
and prints the trace lines of the two workers and the store around the first counter
that went below zero.

## A run of the demo

Output of `sh examples/kv/demo.sh` on 2026-11-14 (`uptime`: load averages 23.56 24.78
19.01 on a shared machine), with `TRACE` set to a file in a temporary directory. The
number of rounds changes from run to run; in the two runs of the demo before this one,
the invariant broke in round 1.

```
== the service listens on 127.0.0.1:55683 and records to /private/tmp/claude-502/-Users-ericc59-Dev-stack0-umbrella-rift/441e5c7d-6831-4831-ad84-3398416ed470/scratchpad/p088-final.trace
== round 7 of the load (16 connections, 200 requests each, seed 7)
seed 7: 16 connections, 3200 requests, 1002 transfers made, 132 refused, 0 wrong answers
8 answers showed a counter below zero
sum 3829, expected 3829: holds
counters: acct0 595, acct1 1449, acct2 1637, acct3 148
invariants: broken
== an invariant broke in round 7
shutdown: 204
== the service ended with status 0 and printed:
127.0.0.1:55683
store: counter acct0 is -25
store: counter acct2 is -32
store: counter acct3 is -43
store: counter acct2 is -5
store: counter acct0 is -87
store: counter acct0 is -38
store: counter acct3 is -44
store: counter acct0 is -3
store: counter acct1 is -16
store: counter acct3 is -67
store: counter acct3 is -66
store: counter acct3 is -59
store: counter acct3 is -30
store: counter acct3 is -4
store: counter acct3 is -4
store: counter acct3 is -10
store: counter acct3 is -9
store: counter acct3 is -6
stopped after 163 connections and 36645 store requests
== the trace has 192339 lines
== replays on --tasks 1: 20 of 20 printed the same output and ended with status 0
== replays on --tasks 8: 20 of 20 printed the same output and ended with status 0
== the trace around the first counter below zero
counter acct0: the store received the Count of worker task 2 as #2 number 1308 and its Add as number 1311; between them, the Add of the transfer of worker task 8
   7039  task 2  {"effect":"net_read","args":[{"conn":"#12"},65536],"result":{"tag":0,"values":[{"bytes":"POST /transfer?from=acct0&to=acct0&n=67 H
   7040  task 8  {"effect":"net_read","args":[{"conn":"#11"},65536],"result":{"tag":0,"values":[{"bytes":"POST /transfer?from=acct0&to=acct1&n=62 H
   7041  task 2  {"channel":"#2","op":"send","n":1308,"task":"2"}
   7042  task 1  {"channel":"#2","op":"receive","n":1308,"task":"1"}
   7043  task 8  {"channel":"#2","op":"send","n":1309,"task":"8"}
   7045  task 1  {"channel":"#2","op":"receive","n":1309,"task":"1"}
   7048  task 8  {"channel":"#2","op":"send","n":1310,"task":"8"}
   7050  task 2  {"channel":"#2","op":"send","n":1311,"task":"2"}
   7054  task 1  {"channel":"#2","op":"receive","n":1310,"task":"1"}
   7056  task 1  {"channel":"#2","op":"receive","n":1311,"task":"1"}
   7058  task 8  {"channel":"#2","op":"send","n":1313,"task":"8"}
   7059  task 1  {"effect":"print","args":["store: counter acct0 is -25"],"result":null,"task":"1"}
```

How to read the last part. Task 1 is the store; tasks 2 to 9 are the workers; channel
`#2` carries the requests to the store, and `n` is a request's number in that channel's
order. Worker 2 read a transfer of 67 from `acct0` (to `acct0` itself), and worker 8 a
transfer of 62 from `acct0`. The store received worker 2's `Count` (1308), then worker
8's `Count` (1309) and its `Add` of -62 (1310), then worker 2's `Add` of -67 (1311).
Both workers read the balance before either took from it; `acct0` held 42 after worker
8's add and -25 after worker 2's. The trace does not hold the values sent on a channel,
so the reading of 1309 as a `Count` and 1310 as an `Add` comes from the order of the
worker's requests in `transfer`.

No tool of Rift prints a trace for reading. The demo finds these lines with 57 lines of
`awk` over the raw JSON lines.

## The same hunt in Go

The Go toolchain has no record and replay. `go run -race` reports data races on
memory; this bug has none, because every access to the data goes through the store
goroutine and channels. `bench/net/go/kv` is the same service in Go, of the same design
(a worker pool, one store goroutine, channels), with `/transfer` written either way. Run
with the race detector in the buggy form, under the same Rift load, until the load
reported a broken invariant:

```sh
(cd bench/net/go && go build -race -o ../../../target/netbench-kv-race ./kv)
env GOMAXPROCS=8 target/netbench-kv-race 127.0.0.1:0 8 bug
target/release/rift run examples/kv_load --tasks 8 -- 127.0.0.1:PORT 16 200 1
target/release/rift run examples/kv_load -- 127.0.0.1:PORT shutdown
```

The load broke the invariant in round 1 (`1 answers showed a counter below zero`). The
Go service printed this on standard output and nothing on standard error: no `WARNING:
DATA RACE`.

```
127.0.0.1:55113
store: counter acct1 is -30
store: counter acct0 is -16
store: counter acct0 is -15
stopped after 25 connections
```

To find the order of the two transfers in Go, one adds logging and runs again until the
bug shows; the run that showed it cannot be run again.

## Speed

`GET /counter/x` on `kv_fixed` (`--tasks 8`) and on the Go service (`GOMAXPROCS=8`),
each with as many workers as connections, measured with `bench/net/go/load run ADDRESS
CONNECTIONS 10 /counter/x` (10 seconds after 1 second of warm-up). A worker keeps a
kept-alive connection until it closes, so more connections than workers would leave some
unserved. Three runs, on a shared machine whose load averages went from 7 to 32 (the
load generator runs on the same machine):

| Server | Workers and connections | Requests per second | p50 | p99 | `uptime` load averages |
|---|---|---|---|---|---|
| Rift | 64 | 24,490 | 1,831 µs | 13,946 µs | 22.65 22.04 16.66 |
| Go | 64 | 47,932 | 1,070 µs | 4,930 µs | 27.79 23.17 17.12 |
| Rift | 8 | 17,229 | 280 µs | 2,525 µs | 30.46 23.89 17.45 |
| Go | 8 | 19,978 | 239 µs | 3,163 µs | 31.18 24.39 17.74 |
| Rift | 64 | 35,386 | 1,461 µs | 7,156 µs | 28.33 24.65 18.31 |
| Go | 64 | 43,492 | 1,204 µs | 5,561 µs | 30.23 25.29 18.65 |
| Rift | 8 | 16,311 | 300 µs | 2,717 µs | 31.87 25.79 18.91 |
| Go | 8 | 22,965 | 238 µs | 1,622 µs | 32.44 26.10 19.09 |
| Rift | 64 | 97,704 | 603 µs | 1,419 µs | 7.14 8.42 9.99 |
| Go | 64 | 73,355 | 631 µs | 5,673 µs | 8.99 8.77 10.10 |
| Rift | 8 | 75,269 | 102 µs | 182 µs | 16.06 10.28 10.62 |
| Go | 8 | 74,758 | 103 µs | 185 µs | 15.88 10.53 10.70 |

The other work on the machine changes the numbers more than the language does: under
load averages above 20 Go served 1.2 to 2 times the requests Rift served, and under
load averages from 7 to 16 Rift served as many or more, with a lower p99 at 64
connections.

Where Rift's time goes: `sample` of the Rift service for 5 seconds under the
64-connection load, at load averages of 26.39 23.76 17.67 (27,095 samples on all threads; 12,143 of them threads asleep in
`__psynch_cvwait` or `semaphore_wait_trap`). Of the other 14,952: 3,618 (24%) in the
pool's search for work (`Run::spin` and `swtch_pri`), 2,937 (20%) in `recvfrom` and
`sendto`, 2,637 (18%) in `kevent` (the poller thread), 2,586 (17%) waiting for or
handing over locks (most under `Run::next_work`, then `rt_channel`, `Here::net`, and
`Run::push_ready`), 1,033 (7%) in `malloc`, `free`, and memory copies, 1,782 (12%) in
the rest of the runtime, and 359 (2%) in the machine code of the program. Each request
is two network calls and four channel operations (the connection's read and write, a
send and a receive on each side of the store), so the cost is in moving tasks between
threads, not in the program.

## What the language lacked

Each item is something the service wanted and Rift does not have, and what the code
does instead.

- A channel in a record field: a list of reply channels in `main`, and a worker number
  in each request.
- A function that returns a `Conn`: `main` accepts in its own loop; the load's client
  task opens its connection and passes it to `run_client`.
- `select`, and a timeout on a read: `/shutdown` closes the listener from the worker, and
  `main` stops when `net_accept` returns `the listener is closed`. A kept-alive
  connection whose client stays silent holds its worker, and the shutdown, until the
  client closes it.
- A half close of a `Conn` (shutdown of the writing side): after a 4xx that closes the
  connection, the worker reads and drops up to 4 MB until the client closes, so the
  client reads the answer before the close (`drain`, `refuse`: 24 lines).
- Text and bytes helpers on `Bytes`: split, trim, lower case, find a byte, parse a number,
  percent-decoding (241 lines in `http.rift`, 45 more in `load.rift`).
- `==` on `Option`, `Result`, and unions: the examples go through helpers that turn a
  value into text or a number (7 helpers, 65 lines) or through `match`.
- A byte literal: bytes are written as numbers (`37` for `%`) or as
  `bytes_of_text("\r\n")`.
- A block in an arm of a `match` used as a value: such code is a `match` statement that
  sets a `var` or returns.
- A trace printed for reading: the `awk` program of the demo.

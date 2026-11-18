# Showcase: a concurrent HTTP service whose failure replays exactly

`examples/kv` is a key-value service over HTTP/1.1, written in Rift only. It has a
concurrency bug in `/transfer`. A load client, also in Rift, finds the bug in a few
rounds. The run of the service is recorded, and the recording replays with the same
output and exit status on 1 thread and on 8, with no client and no network. `rift trace`
replays the recording and shows the order of the two transfers that broke the invariant,
with the values of the messages.

## The service

- `main` listens on the address of its first argument and prints the address. One task
  accepts connections and sends each on a channel. `main` waits with a `select` for a
  connection or for a stop, and sends each connection on a `Channel<Conn>` to the
  workers.
- A fixed number of worker tasks (the second argument, 8 by default) take connections
  from that channel. A worker serves every request of a kept-alive connection, then takes
  the next connection.
- One store task owns a `Map<Text, Bytes>` and a `Map<Text, I64>`. A worker sends it a
  request on one channel, and the request carries the worker's own reply channel, on
  which the store sends the answer.
- `examples/kv/http.rift` reads requests from `Bytes`: the request line, the headers (names
  compared without case), `Content-Length`, the query string, and percent-encoded keys.
  It has 56 examples, and `examples/kv/laws.rift` has 6 laws.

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
  const balance = store.number(ask(asks, reply, store.Op.Count(from)))
  if balance < n {
    return bare(409)
  }
  const _ = ask(asks, reply, store.Op.Add(from, -n))
  const _ = ask(asks, reply, store.Op.Add(to, n))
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
target/release/rift trace examples/kv --replay kv.trace --format text --grep "store: counter" --limit 1
target/release/rift trace examples/kv --replay kv.trace --format text --around SEQ --context 60 --to SEQ --grep '"NAME"'
sh examples/kv/demo.sh
```

`examples/kv/demo.sh` does all of it on loopback: it starts the service with a recording,
runs the load with a new seed each round until an invariant breaks (50 rounds at most),
sends `/shutdown`, replays the trace 20 times on `--tasks 1` and 20 times on `--tasks 8`,
and calls `rift trace` twice: `--grep` finds the first time the store printed that a
counter went below zero, and `--around` with `--grep` gives the requests for that counter
among the store's 60 events before it.

## A run of the demo

Output of `sh examples/kv/demo.sh` on 2026-11-14 after the rewrite of plan 092 (`uptime`:
load averages 34.20 34.62 30.49 before and 33.48 34.46 30.48 after, on a shared machine),
with `TRACE` set to a file in a temporary directory. The number of rounds changes from run
to run.

```
== the service listens on 127.0.0.1:61597 and records to /private/tmp/claude-502/-Users-ericc59-Dev-stack0-umbrella-rift/441e5c7d-6831-4831-ad84-3398416ed470/scratchpad/p092-demo.trace
== round 1 of the load (16 connections, 200 requests each, seed 1)
seed 1: 16 connections, 3200 requests, 860 transfers made, 256 refused, 0 wrong answers
8 answers showed a counter below zero
sum 940, expected 940: holds
counters: acct0 165, acct1 457, acct2 69, acct3 249
invariants: broken
== an invariant broke in round 1
shutdown: 204
== the service ended with status 0 and printed:
127.0.0.1:61597
store: counter acct1 is -32
store: counter acct1 is -10
store: counter acct1 is -35
store: counter acct1 is -32
store: counter acct1 is -29
store: counter acct1 is -28
store: counter acct1 is -25
store: counter acct1 is -7
store: counter acct3 is -3
store: counter acct0 is -15
store: counter acct0 is -7
store: counter acct3 is -12
store: counter acct2 is -1
store: counter acct2 is -45
store: counter acct2 is -19
store: counter acct2 is -17
stopped after 25 connections and 4931 store requests
== the trace has 26307 lines
== replays on --tasks 1: 20 of 20 printed the same output and ended with status 0
== replays on --tasks 8: 20 of 20 printed the same output and ended with status 0
== the first counter below zero
   5458  1     store.serve(_)           effect  print("store: counter acct1 is -32") -> null  at store.serve (examples/kv/store.rift:191)
== the requests for acct1 that the store received before event 5458
   5317  1     store.serve(_)           receive #2 n=987 from 2: Ask { op: Op.Count("acct1"), reply: Channel 2#1 }  at store.serve (examples/kv/store.rift:183)
   5325  1     store.serve(_)           receive #2 n=989 from 2: Ask { op: Op.Add("acct1", -10), reply: Channel 2#1 }  at store.serve (examples/kv/store.rift:183)
   5348  1     store.serve(_)           receive #2 n=993 from 7: Ask { op: Op.Count("acct1"), reply: Channel 7#1 }  at store.serve (examples/kv/store.rift:183)
   5369  1     store.serve(_)           receive #2 n=997 from 8: Ask { op: Op.Count("acct1"), reply: Channel 8#1 }  at store.serve (examples/kv/store.rift:183)
   5375  1     store.serve(_)           receive #2 n=998 from 8: Ask { op: Op.Add("acct1", -2), reply: Channel 8#1 }  at store.serve (examples/kv/store.rift:183)
   5391  1     store.serve(_)           receive #2 n=1001 from 5: Ask { op: Op.Count("acct1"), reply: Channel 5#1 }  at store.serve (examples/kv/store.rift:183)
   5395  1     store.serve(_)           receive #2 n=1002 from 5: Ask { op: Op.Add("acct1", -46), reply: Channel 5#1 }  at store.serve (examples/kv/store.rift:183)
   5423  1     store.serve(_)           receive #2 n=1006 from 2: Ask { op: Op.Count("acct1"), reply: Channel 2#1 }  at store.serve (examples/kv/store.rift:183)
   5431  1     store.serve(_)           receive #2 n=1008 from 3: Ask { op: Op.Count("acct1"), reply: Channel 3#1 }  at store.serve (examples/kv/store.rift:183)
   5449  1     store.serve(_)           receive #2 n=1012 from 2: Ask { op: Op.Add("acct1", -81), reply: Channel 2#1 }  at store.serve (examples/kv/store.rift:183)
   5455  1     store.serve(_)           receive #2 n=1013 from 3: Ask { op: Op.Add("acct1", -42), reply: Channel 3#1 }  at store.serve (examples/kv/store.rift:183)
```

How to read the last part. Task 1 is the store; tasks 2 to 9 are the workers. Channel
`#2` carries the requests to the store, `n` is a request's number in that channel's
order, and `from` is the task that sent it. Each value is the request as the store
received it, computed again by the replay; `reply` is the reply channel of the worker
that asked (`2#1` is the first channel task 2 made). Worker 2 read the balance of `acct1`
(`Count`, event 5423), then worker 3 read it (5431). Worker 2 took 81 from it (5449),
and worker 3, whose check had passed on the same balance, took 42 (5455): the store then
printed `-32`. The `Count` and `Add` pairs before them are transfers that did not overlap.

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

- ~~A channel in a record field~~ (plan 092): a request carries its reply channel; the
  list of reply channels in `main` and the worker number in each request are gone.
- ~~A function that returns a `Conn`~~ (plan 092): the load's `open` returns its
  connections, and `main` gives one to each client task. The three directories went
  from 3,047 to 3,043 lines of Rift with these two.
- ~~`select`~~ (plan 095): one task accepts and sends each connection on a channel, a
  worker that serves `/shutdown` sends on a stop channel, and `main` waits for the first
  of the two with a `select`, the stop as its first arm. `main` closes the listener, in
  one place. Before, the worker closed the listener, and `main` stopped when
  `net_accept` returned `the listener is closed`. `kv.rift` went from 378 to 429 lines
  in `kv` and from 374 to 425 in `kv_fixed`, and the three directories from 2,545 to
  2,647.
- ~~A timeout on a read~~ (plan 094): a worker reads each request with
  `net_read_within` and a limit of 30 seconds (`read_limit_ms`), so a kept-alive
  connection whose client stays silent holds its worker, and the shutdown, for 30
  seconds and no longer. Before, it held them until the client closed the connection.
  The load reads each answer with the same limit and counts the requests that timed
  out.
- ~~A half close of a `Conn`~~ (plan 094): after a 4xx that closes the connection, the
  worker calls `net_close_write`, so the client reads the answer and then the end, and
  then reads with a time limit until the client closed its side. Before, it read and
  dropped up to 4 MB until the client closed (`drain` and `refuse`: 28 lines with their
  comments); `drain` is gone, and `refuse` is 23 lines. With these two the three
  directories went from 2,518 to 2,545 lines: `kv.rift` from 374 to 378 in `kv` and in
  `kv_fixed`, and `load.rift` from 420 to 439.
- ~~Text and bytes helpers on `Bytes`~~ (plan 092): `bytes_split`, `bytes_trim`,
  `bytes_lower_ascii`, `bytes_equal_ignore_ascii_case`, `bytes_find_byte`,
  `int_of_bytes`, `percent_decode`, and `percent_encode` of the prelude replace eight
  functions of `http.rift` and two of `load.rift`, with their examples and two laws.
  2,885 to 2,518 lines.
- ~~`==` on `Option`, `Result`, and unions~~ (plan 092): the examples say
  `parse_length(b) == Err(413)` and `apply(s, op).answer == Answer.Short`; the helpers
  `shown`, `shown_int`, `shown_bytes`, `hex`, `head_status`, and `store.kind` are gone.
  3,043 to 2,911 lines.
- ~~A byte literal~~ (plan 092): `b'%'` and `b"\r\n"` in place of `37` and
  `bytes_of_text("\r\n")`; the same 2,885 lines, read without a table of byte values.
- ~~A block in an arm of a `match` used as a value~~ (plan 092): `parse_head` returns
  from an arm (`None => { return Err(400) }`), and `name_of` and `text_param` share
  `text_of`, whose arm checks and then gives the text. 2,911 to 2,885 lines.

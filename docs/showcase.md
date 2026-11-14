# Showcase: a concurrent HTTP service whose failure replays exactly

`examples/kv` is a key-value service over HTTP/1.1, written in Rift only. It has a
concurrency bug in `/transfer`. A load client, also in Rift, finds the bug in a few
rounds. The run of the service is recorded, and the recording replays with the same
output and exit status on 1 thread and on 8, with no client and no network. `rift trace`
replays the recording and shows the order of the two transfers that broke the invariant,
with the values of the messages.

## The service

- `main` listens on the address of its first argument, prints the address, and accepts
  connections in a loop. It sends each connection on a `Channel<Conn>`.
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

Output of `sh examples/kv/demo.sh` on 2026-11-14 (`uptime`: load averages 16.10 19.35
19.32 before and 20.66 19.90 19.51 after, on a shared machine), with `TRACE` set to a file
in a temporary directory. The number of rounds changes from run to run.

```
== the service listens on 127.0.0.1:63029 and records to /private/tmp/claude-502/-Users-ericc59-Dev-stack0-umbrella-rift/441e5c7d-6831-4831-ad84-3398416ed470/scratchpad/p091/demo2.trace
== round 3 of the load (16 connections, 200 requests each, seed 3)
seed 3: 16 connections, 3200 requests, 1011 transfers made, 129 refused, 0 wrong answers
1 answers showed a counter below zero
sum 1935, expected 1935: holds
counters: acct0 135, acct1 183, acct2 212, acct3 1405
invariants: broken
== an invariant broke in round 3
shutdown: 204
== the service ended with status 0 and printed:
127.0.0.1:63029
store: counter acct2 is -29
store: counter acct2 is -2
store: counter acct3 is -13
store: counter acct2 is -7
store: counter acct3 is -10
store: counter acct0 is -5
store: counter acct0 is -13
store: counter acct0 is -40
store: counter acct0 is -79
store: counter acct0 is -40
stopped after 71 connections and 15419 store requests
== the trace has 81311 lines
== replays on --tasks 1: 20 of 20 printed the same output and ended with status 0
== replays on --tasks 8: 20 of 20 printed the same output and ended with status 0
== the first counter below zero
  20058  1     store.serve(_, _)        effect  print("store: counter acct2 is -29") -> null  at store.serve (examples/kv/store.rift:205)
== the requests for acct2 that the store received before event 20058
  19898  1     store.serve(_, _)        receive #2 n=3731 from 5: Ask { worker: 3, op: Op.Add("acct2", 28) }  at store.serve (examples/kv/store.rift:197)
  19919  1     store.serve(_, _)        receive #2 n=3735 from 7: Ask { worker: 5, op: Op.Add("acct2", 57) }  at store.serve (examples/kv/store.rift:197)
  19931  1     store.serve(_, _)        receive #2 n=3737 from 3: Ask { worker: 1, op: Op.Count("acct2") }  at store.serve (examples/kv/store.rift:197)
  19937  1     store.serve(_, _)        receive #2 n=3738 from 9: Ask { worker: 7, op: Op.Add("acct2", 2) }  at store.serve (examples/kv/store.rift:197)
  19961  1     store.serve(_, _)        receive #2 n=3742 from 4: Ask { worker: 2, op: Op.Count("acct2") }  at store.serve (examples/kv/store.rift:197)
  19965  1     store.serve(_, _)        receive #2 n=3743 from 4: Ask { worker: 2, op: Op.Add("acct2", -34) }  at store.serve (examples/kv/store.rift:197)
  20015  1     store.serve(_, _)        receive #2 n=3752 from 9: Ask { worker: 7, op: Op.Count("acct2") }  at store.serve (examples/kv/store.rift:197)
  20031  1     store.serve(_, _)        receive #2 n=3755 from 4: Ask { worker: 2, op: Op.Count("acct2") }  at store.serve (examples/kv/store.rift:197)
  20037  1     store.serve(_, _)        receive #2 n=3757 from 6: Ask { worker: 4, op: Op.Count("acct2") }  at store.serve (examples/kv/store.rift:197)
  20039  1     store.serve(_, _)        receive #2 n=3758 from 9: Ask { worker: 7, op: Op.Add("acct2", -82) }  at store.serve (examples/kv/store.rift:197)
  20057  1     store.serve(_, _)        receive #2 n=3760 from 6: Ask { worker: 4, op: Op.Add("acct2", -59) }  at store.serve (examples/kv/store.rift:197)
```

How to read the last part. Task 1 is the store; tasks 2 to 9 are the workers, spawned as
`worker(0, ...)` to `worker(7, ...)`; channel `#2` carries the requests to the store, `n`
is a request's number in that channel's order, and `from` is the task that sent it. Each
value is the request as the store received it, computed again by the replay. Worker 7
read the balance of `acct2` (`Count`, event 20015), then worker 4 read it (20037); both got
112. Worker 7 took 82 from it (20039), and worker 4, whose check had passed on the same
balance, took 59 (20057): the store then printed `-29`. Worker 2's `Count` at 20031 is a
`GET /counter/acct2`, also answered with 112 (`rift trace ... --task 4 --from 20031` shows
the answer and the `net_write` of it).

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
- `select`, and a timeout on a read: `/shutdown` closes the listener from the worker, and
  `main` stops when `net_accept` returns `the listener is closed`. A kept-alive
  connection whose client stays silent holds its worker, and the shutdown, until the
  client closes it.
- A half close of a `Conn` (shutdown of the writing side): after a 4xx that closes the
  connection, the worker reads and drops up to 4 MB until the client closes, so the
  client reads the answer before the close (`drain`, `refuse`: 24 lines).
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

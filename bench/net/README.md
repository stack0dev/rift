# Network benchmark

## Dynamic JSON responses

Run this test separately or use the [full suite](../lang/README.md).

```sh
cargo build --release --locked
python3 -B bench/net/http_bench.py --seconds 5 --output target/http.csv
```

All four servers read HTTP headers on loopback. Each response contains a sequence
number for the connection and a Boolean. The Go client checks the status,
content length, and exact body. It starts a new request after each response.
Latency includes client work. This test uses no TLS, database, or remote network.

Each of five rounds starts fresh servers in random order. The Rift server runs twice:
compiled with `rift build --aot-c`, and with `rift run --tasks 8`. The compiled server
uses up to one worker per processor.
Go uses `GOMAXPROCS=8`. [Rust](rust/server.rs) uses one thread per connection.
Rust formats the fixed JSON schema directly. Go and Rift use JSON encoders.
The client keeps 64 connections open for a one-second warmup and five
measured seconds. The full suite uses 15 measured seconds. It counts requests that start in that period.
It reports throughput and the 50th, 95th, 99th, and 99.9th percentiles of latency.
The runner reads the server's processor time from `ps` twice during the measured time
and divides it by the elapsed time and the request rate. This is the CPU time per request.
A separate process answers one request on each of 256 connections. The runner
waits one second and reads the server's resident memory from `ps` while the
connections remain open. This figure includes the server's base memory.
Listen time measures launch through receipt of the address on stdout.
The executable size of `rift run` includes the shared CLI. The others are
standalone executables.

## Fixed responses

An HTTP/1.1 server that answers every request on a kept-alive connection with the same
200 response of 128 bytes, in Rift (`rift/server.rift`) and in Go (`go/server`). Both
run one task or goroutine per connection, and read each request only as far as the blank
line that ends its head, by hand: the Go server does not use `net/http`. One load
generator in Go (`go/load`) drives both.

Build, then run from the repository's root:

```
cargo build --release
(cd bench/net/go && go build -o ../../../target/netbench-server ./server && go build -o ../../../target/netbench-load ./load)
sh bench/net/run.sh
```

`run.sh` runs each server on 127.0.0.1, port 0, with 8 threads (`--tasks 8`,
`GOMAXPROCS=8`; `THREADS` sets another number), and reads the address the server
prints. For each server it prints:

- `load run ADDRESS 64 10`: 64 connections that each send a request and read its
  answer, again and again, for 10 seconds after one second of warm-up. The requests,
  requests per second, and the 50th, 95th, 99th, and 99.9th percentile of the time from a
  request's write to the end of its answer.
- The resident memory of the server (`ps -o rss=`, in KB) while `load idle ADDRESS
  900` holds 900 connections that send nothing (`IDLE` sets another number, up to 900).
  `run.sh` refuses more: each idle connection is a task of the Rift server that waits,
  and each task that waits has a mapping of 16 MB of its own until plan 090 takes it
  away. 10,000 waiting tasks made the kernel of macOS panic on 2026-11-15
  (`cpt_mapcnt_inc: refcnt overflow`). Do not start the Rift server by hand with more
  idle connections than that either.

`load run ADDRESS CONNECTIONS SECONDS PATH` sends `GET PATH` instead, reads each answer
by its `Content-Length`, and stops at an answer whose status is not 200.

`rift/server_within.rift` is `rift/server.rift` with a time limit of 30 seconds on each
read (`net_read_within`), to measure what the limit costs a request: run it in place of
`server.rift` with the same load.

`go/kv` is the key-value service of `examples/kv` in Go, of the same design: a pool of
worker goroutines and one store goroutine that owns the data, reached through channels.
`kv ADDRESS [WORKERS [bug|fixed]]`; `bug` writes `/transfer` as `examples/kv` does.
`docs/showcase.md` measures it against `examples/kv_fixed` with
`load run ADDRESS 64 10 /counter/x`, and runs it under `go build -race`.

Everything stays on loopback.

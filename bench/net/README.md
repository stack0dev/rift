# Network benchmark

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
  requests per second, and the 50th, 99th, and 99.9th percentile of the time from a
  request's write to the end of its answer.
- The resident memory of the server (`ps -o rss=`, in KB) while `load idle ADDRESS
  10000` holds 10,000 connections that send nothing. It needs 10,000 descriptors in each
  process; `run.sh` sets `ulimit -n 20000`.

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

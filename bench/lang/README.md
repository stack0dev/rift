# Language benchmark

The same ten programs in Rift, Python, JavaScript (Node), Go, and Rust, each printing a
checksum so every language's output can be compared:

- `fib`: recursive calls, fib(32).
- `loop`: 100 million iterations of integer arithmetic.
- `sieve`: primes up to 5 million in a list of Bools.
- `wordfreq`: build 1 million words, split them, count them in a map.
- `sort`: sort 1 million integers.
- `json`: build 100,000 records, write JSON, parse it back.
- `strings`: build a 12 MB text, search it 1,000 times.
- `trees`: build and walk binary trees (allocation).
- `nbody`: 200,000 steps of a five-body simulation (floats).
- `records`: update a record that holds a list, a list of records, and call function values that capture a list.

Build the Go program, then run the comparison:

```
(cd bench/lang/go && go build -o ../../../target/langbench-go .)
cargo build --release
rift run bench/lang/run.rift -- "$PWD/target/release/rift" "$PWD/target/langbench-go" 3
```

The runner prints the best of N runs per program and language: CPU seconds (user plus
system) and peak memory, from `/usr/bin/time -l` (macOS). It marks a language whose
output differs from Rift's. Run it on an idle machine; other programs inflate the times.

## Compiled Rift, Rust, and Go

Run the comparison on an idle Unix machine. Install Python 3, Go, Rust, and a C compiler.
Use a new CSV path for each run.

```sh
cargo build --release --locked
python3 bench/lang/compare.py --output target/compiled.csv
```

The script builds each Rift program with `rift build --aot-c`. It builds Rust with
`-C opt-level=3 -C target-cpu=native` and Go with `go build`. It excludes build time.
Each sample includes process startup. The script runs each binary once to warm up.
It then runs nine rounds in a reproducible random order. It stops on an output
mismatch or a failed process.

The console shows median CPU time in milliseconds. This includes user and system time.
The CSV gives CPU time, elapsed time, peak resident memory in bytes, and the checksum. Use the same machine and
tool versions for comparisons. Check the spread of the samples before you claim a lead.

- Use `--baseline /path/to/old/rift` to compile the same sources with a second Rift compiler.
- Use `--source` to measure `rift run` separately. This includes compilation.
- Use `--scripts` to include Node and Python.
- Use `--checked` to include a second Rust build with integer overflow checks.
- Use `--runs 15` to change the number of rounds.
- Use `--program json --program records` to select programs.

### Refresh the scorecard and homepage

Use an idle Mac for the published comparison. Run the following commands from the
repository root. Install Node in addition to the tools above.

```sh
cargo build --release --locked
python3 bench/lang/compare.py --source --scripts --output target/full.csv
```

Check the results. Copy `target/full.csv` to `bench/lang/results.csv`.
Set the date, machine, operating system, and tool versions in `bench/lang/results.json`.
Use the versions that the runner printed. Run these commands to update both views
and check that they match the samples. The full verification script and CI run
the same check. They do not run the benchmarks.

```sh
python3 -B bench/lang/scorecard.py
python3 -B bench/lang/scorecard.py --check
```

The chart marks a comparison as close if the ranges from the first to the third
quartile overlap. The calculation includes the endpoints of the sample distribution.
This rule describes the spread of the samples. It gives no statistical guarantee.

## Tasks

Two programs measure how tasks spread over threads. Each is in Rift, Go, and Rust, with
the same algorithm and sizes, and prints the same checksum line.

- `tasks`: 64 tasks, each a loop of 16 million integer steps, which the program spawns
  and waits for. Prints `14594044`.
- `tree`: sums a tree 12 levels deep. Each node spawns its two halves and waits for
  both, and each of the 4,096 leaves is a loop of 250,000 steps. Tasks spawn tasks, and
  most of them wait. Prints `434891804`.

The Rift programs are `rift/tasks.rift` and `rift/tree.rift`. `--tasks N` sets the
number of threads:

```
cargo build --release
for n in 1 2 4 8 16; do /usr/bin/time -l target/release/rift run --tasks $n bench/lang/rift/tasks.rift; done
```

The Go programs are `go/tasks/main.go` and `go/tree/main.go`, in the same module as the
ten programs. Each task is a goroutine that sends its result on a channel. `GOMAXPROCS`
sets the number of threads:

```
(cd bench/lang/go && go build -o ../../../target/langbench-go-tasks ./tasks && go build -o ../../../target/langbench-go-tree ./tree)
for n in 1 2 4 8 16; do GOMAXPROCS=$n /usr/bin/time -l target/langbench-go-tasks; done
```

The Rust programs are `rs/tasks.rs` and `rs/tree.rs`, standard library only. Each task
is an OS thread started with `std::thread::scope` and joined. They have no setting for
the number of threads: `tasks` runs 64 threads at once, and `tree` runs up to 8,190.
`build.sh` builds them with the other Rust programs:

```
sh bench/lang/rs/build.sh
/usr/bin/time -l target/langbench-rs/tasks
/usr/bin/time -l target/langbench-rs/tree
```

`run.rift` does not run these programs.

## Channels

One program measures channels, in Rift (`rift/channels.rift`) and Go
(`go/channels/main.go`), with the same algorithm and sizes. Its first argument names
the part, and each part prints the part and a checksum:

- `a`: one producer task and one consumer (the entry) pass 10 million `I64` values
  through a channel of capacity 64. Prints `a 994650007`.
- `b`: 8 producer tasks and 8 consumer tasks pass 10 million values in all through one
  channel of capacity 64. Prints `b 994650007`.
- `c`: a ring of 100 tasks (the entry and 99 spawned), each with a channel of capacity 1
  to the next, passes one token around the ring 100,000 times. Prints `c 19900000`.

```
cargo build --release
for p in a b c; do for n in 1 2 8 28; do /usr/bin/time -l target/release/rift run --tasks $n bench/lang/rift/channels.rift -- $p; done; done
(cd bench/lang/go && go build -o ../../../target/langbench-go-channels ./channels)
for p in a b c; do for n in 1 2 8 28; do GOMAXPROCS=$n /usr/bin/time -l target/langbench-go-channels $p; done; done
```

`run.rift` does not run this program.

## Sleeping tasks

One program measures tasks that sleep, in Rift (`rift/sleep.rift`) and Go
(`go/sleep/main.go`): N tasks (the first argument, 1,000 without one) each sleep
until one moment, MS milliseconds (the second argument, 5,000) after the start. It
prints the number of tasks and the time from that moment until the last one woke, such
as `1000 woke within 2 ms`. The peak resident memory of `/usr/bin/time -l`, less
that of a run with 0 tasks, divided by N, is the memory of a sleeping task.

```
cargo build --release
(cd bench/lang/go && go build -o ../../../target/langbench-go-sleep ./sleep)
for n in 0 1000; do /usr/bin/time -l target/release/rift run --tasks 8 bench/lang/rift/sleep.rift -- $n 5000; done
for n in 0 1000; do GOMAXPROCS=8 /usr/bin/time -l target/langbench-go-sleep $n 5000; done
```

The Rift program refuses more than 1,000 tasks. Each task that waits has a mapping of
16 MB of its own until plan 090 takes it away, and 10,000 sleeping tasks made the
kernel of macOS panic (`cpt_mapcnt_inc: refcnt overflow`). Do not run the Go program
with more beside it either: the numbers are compared at the same count.

`run.rift` does not run this program.

## Hashing

One program measures `Bytes` and the bit operators, in Rift (`rift/hash.rift`), Go
(`go/hash/main.go`), Rust (`rs/hash.rs`), Python (`py/hash.py`), and Node
(`js/hash.js`), with the same algorithm and sizes. Each builds a 16 MB buffer one byte at
a time (byte `i` is the low 8 bits of `i * 31 + (i >> 8)`), then hashes it. SHA-256 is
written out with shifts in every language, not taken from a library, since Go's
`crypto/sha256` uses the hardware's SHA instructions. The first argument names the part:

- `build`: only the buffer. Prints `build 16777216`.
- `fnv`: the buffer, then FNV-1a 64. Prints `fnv 70ae89e197322325`.
- `sha`: the buffer, then SHA-256. Prints
  `sha 42d0f11043681c9109fdf8c8880470bbb7fdc00f450184b6f3161cb82c466c06`.
- `write PATH` (Rift only): writes the buffer to a file, so that `shasum -a 256 PATH`
  can check the digest.

The time of a hash is the time of its part less the time of `build`.

```
cargo build --release
(cd bench/lang/go && go build -o ../../../target/langbench-go-hash ./hash)
sh bench/lang/rs/build.sh
for p in build fnv sha; do
  /usr/bin/time target/release/rift run bench/lang/rift/hash.rift -- $p
  /usr/bin/time target/langbench-go-hash $p
  /usr/bin/time target/langbench-rs/hash $p
done
```

`run.rift` does not run this program.

## Rust

`bench/lang/rs/` has the same ten programs in Rust, one file per program, built with
`rustc` alone (no Cargo, no crates). Each uses the same algorithm and sizes and prints
the same checksum line as the Rift program. `json.rs` has its own small JSON writer and
parser, because the Rust standard library has none.

```
sh bench/lang/rs/build.sh
```

This builds twenty-six binaries (the ten programs, `tasks`, `tree`, and `hash`) into
`target/langbench-rs/`: `NAME` with
`-C opt-level=3 -C target-cpu=native`, and `NAME-checked` with
`-C overflow-checks=on` as well. Rust always checks list indexes, so `NAME-checked`
keeps two of Rift's run-time checks: integer overflow and index range. `run.rift` does
not run the Rust programs yet.

## C

`bench/lang/c/` has three of the ten programs in C: `loop`, `sieve`, and `nbody`, with
the same algorithm and sizes and the same checksum line as the Rift programs. C checks
no overflow and no index, so they are what a program costs with none of Rift's run-time
checks (plan 097).

```
sh bench/lang/c/build.sh
for p in loop sieve nbody; do /usr/bin/time -l target/langbench-c/$p; done
```

This builds three binaries into `target/langbench-c/` with `cc -O2`. `run.rift` does
not run the C programs.

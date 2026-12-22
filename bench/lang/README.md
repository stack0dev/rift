# Language benchmark

The separate [Rift AOT and Metal comparison](metal/README.md) measures six
integer loops at seven sizes on the same ARM64 Linux machine.

## Reproduce the scorecard

Use an idle 64-bit Mac or Linux host. Install Python 3.10 or later, Rust, Cargo,
Go 1.25.4 or later, Node, a JDK (17 or later), a C compiler, and `ps`. Run this
command from the repository root. Choose a new output directory for each run.

```sh
python3 -B bench/lang/run_suite.py --output target/benchmarks
```

The script builds Rift in release mode. It records the date, processor, operating
system, compiler revision, and tool versions in `results.json`. It runs the core
programs, additional workloads, compiler tests, replay tests, and loopback HTTP
tests. It measures script startup and repeated calls. It also measures CLI and search applications. It saves seven CSV files.
It checks the samples before it prints the core summary. It leaves the published
results unchanged. The [agent trials](../README.md) need a separate model and
time budget.

Shared runners can have different loads and CPUs. Use the same idle host and tool
versions to measure a change.

The before and after tables use separate runs. The `PAIRS` entries in
`scorecard.py` list the programs and required pair count for each CSV.
The runner checks each answer against its fixture. Run
`python3 -B bench/lang/scorecard.py --check` to check the published tables.
The check rejects missing or repeated runs and inconsistent answers.
Omit `--check` to generate the tables from the recorded samples.

### Worker scaling

Save the earlier release binary as `target/rift-before`. Install Go 1.25.4
or later and a nightly Rust toolchain with `std::sync::mpmc`. Only the
benchmark uses this experimental Rust API. Run the following commands
from the repository root on an idle host. Use a new output path.

```sh
cargo build --release
python3 -B bench/lang/worker_scaling.py --baseline target/rift-before --output target/scaling.csv
```

The [runner](worker_scaling.py) tests 1, 2, 4, 8, 16 and 28 workers.
It runs one warmup and nine measured rounds per case. Each round starts
a new process for each build in random order. It checks every answer.
Rift includes compilation in each process. Go and Rust compile once
before timing. The runner uses the same compiler options at each limit.

For a regression check, add `--fail-regression 10` to the runner command.
This example fails if any median elapsed time increases by more than 10%
and the middle 50% of the new and baseline samples do not overlap.
Choose the limit for your host. The runner saves all rows before it reports
regressions. This check needs at least five rounds.

- The [calculation](scaling/compute.rift) divides 112 seeds evenly among
  the workers. Each seed goes through 250,000 modular multiplications.
  Python computes the expected sum with modular exponentiation. The
  [Go program](scaling/compute.go) starts one goroutine per worker.
  The [Rust program](scaling/compute.rs) starts one thread per worker.
- The [channel test](controls/contention.rift) uses the four pairs from
  [Channel contention](#channel-contention). The number of pairs stays
  fixed as the worker limit changes. The [Go program](scaling/channels.go)
  sets `GOMAXPROCS` to the Rift worker limit. The [Rust program](scaling/channels.rs)
  uses one native thread for each sender and receiver. It runs only at
  eight threads. The standard library's multi-consumer channel lets the
  four receivers share one queue without an extra application lock.

The [scorecard](../../docs/scorecard.md#worker-scaling) and homepage use
[these samples](scaling/results.csv). The host was an Apple M3 Ultra with
28 cores and macOS. It ran Go 1.25.4 and Rust 1.102.0-nightly (`5b7b37aef`).
Rust 1.98.1 built both Rift binaries. The baseline has SHA-256
`239b6096fb42393ee7f63cef3dcbe4440ec60ff9a4a8a48c77c5e1829d3477ee`.
The new build has SHA-256
`9d1f8024135b0dc7763d05f7aadfac5573cc6cc5a49d4bc987c207103222022b`.

### Native core workloads

Run both executables from [Worker scaling](#worker-scaling) on the same host.
The [core tests](controls/worker_core.csv) check each answer against
`expected.json`. Each test includes startup and compilation. The runner
measures CPU time, elapsed time and peak resident memory.

```sh
python3 -B bench/lang/native_core.py --baseline target/rift-before --output target/worker_core.csv
python3 -B bench/lang/runtime_controls.py --baseline target/rift-before --output target/worker_controls.csv
python3 -B bench/lang/contention.py --runs 41 --baseline target/rift-before --output target/worker_contention.csv
python3 -B bench/lang/contention.py --independent --runs 101 --baseline target/rift-before --output target/worker_rechecks.csv
python3 -B bench/lang/contention.py --sustained --runs 21 --baseline target/rift-before --output target/worker_sustained.csv
cargo test --release --test channel_latency -- --ignored --nocapture
```

The [runtime tests](controls/worker_controls.csv) use the same builds.
They compare signed arithmetic, queues and transfers in 21 pairs of runs.
The [contention tests](controls/worker_contention.csv) use 41 pairs.
The [longer tests](controls/worker_rechecks.csv) use 101 pairs at each of the
six worker limits, with and without a buffer.
The [sustained tests](controls/worker_sustained.csv) use 21 pairs at four,
eight and 28 workers. They repeat both channel layouts with ten times
as many messages. Each run checks the sum of the received integers.

The latency test supplies monotonic nanoseconds for the clock effect in
[`latency.rift`](controls/latency.rift). Run it through the Rust test host.
The normal clock reports milliseconds. Each output row starts with
`latency,` and contains the [sample columns](controls/latency.csv) in order.
The host takes both timestamps. This includes contention for the host.
The test checks the number of messages and rejects negative intervals.
The [throughput test](#worker-scaling) checks message checksums separately.

### Shorter idle scans

The [trial build](controls/reduced_scans.csv) used the new channel wait code.
It divided 128 by the worker count to set the number of scans. The minimum
was four and the maximum was 64. The trial used the same baseline and
`--sustained` command as [Native core workloads](#native-core-workloads).
The trial build had SHA-256
`b67aa938ddef93e33be0f05767b96db59a26422a94f46a8a4a4e466dff68bd3e`.

### Channel storage

The earlier [scaling](scaling/channel_storage.csv), [core](controls/buffer_core.csv),
[storage](controls/runtime_controls.csv), [contention](controls/buffer_contention.csv)
and [independent](controls/buffer_rechecks.csv) samples used the same commands
without the sustained tests. Both builds used a limit of 64 worker scans.
The baseline had SHA-256
`f961a86938e03d6180270095d58ec9a98e534f97fd5c11f8b7e2fe4aaa8baabc`.
The second build is the baseline in [Worker scaling](#worker-scaling).
The [combined comparison](controls/worker_combined.csv) uses the earlier
baseline above with the current runner. Use the same `--independent` command
with that earlier binary as `target/rift-before`.

### Worker scans

The earlier [scaling](scaling/short_spin.csv), [core](controls/native_core.csv)
and [channel](controls/channel_rechecks.csv) tests used the shared channel
backoff build as the baseline. Its SHA-256 was
`724be3ec5b2754c16c2e2d58fe3e1d08a687832d8997635271f069eb7216d77a`.
The second build limited each worker to 64 scans. It is the baseline in
[Channel storage](#channel-storage). The [intermediate build](controls/before_short_spin.csv)
allowed 1,024 scans. Use `--recheck` in place of `--independent` to run
those three cases. The intermediate build had SHA-256
`8b0365ef182a088ac6335399af1d3b195f53920776a6ce143d448f973df1e7fc`.

### Shared channel backoff

The [earlier scaling run](scaling/backoff.csv) and these channel tests
compare the [buffered transfers](#buffered-channels-and-step-counting)
build (`ebbb89af63dc2eccf984805d6bbfe5b503bd86b68de244ca0cf0adcd586f3f90`)
with the baseline from [Worker scans](#worker-scans).

```sh
python3 -B bench/lang/contention.py --baseline target/rift-before --output target/backoff.csv
python3 -B bench/lang/contention.py --shared-buffered --runs 41 --baseline target/rift-before --output target/backoff_shared.csv
```

The [scorecard](../../docs/scorecard.md#shared-channel-backoff) uses
[21 pairs per workload](controls/backoff.csv) and [41 more pairs](controls/backoff_shared.csv)
for the shared buffered tests on two and four workers. Each runner checks
the result of each process. The numbers measure the whole program. They
do not measure how long one caller waits for a message.

### Buffered channels and step counting

The [earlier scaling run](scaling/buffered.csv) and the transfer tests below
use the following builds. The baseline supports direct transfers
on unbuffered channels. Its SHA-256 is
`b785a0c050a0a3eebfd7411000eaf0d570a97bde77f884f7a24295b0ac99130a`.
The build with buffered transfers and step counts per worker has SHA-256
`ebbb89af63dc2eccf984805d6bbfe5b503bd86b68de244ca0cf0adcd586f3f90`.

The [earlier measurements](scaling/exchange.csv) compare the second build
in [Channel contention](#channel-contention) with the direct transfer build.
The SHA-256 of that earlier build is
`20953ed6b710f4baf675d3f2dbd226fde0c427128ee290137ec5ede6dbff4fd1`.

```sh
python3 -B bench/lang/transfers.py --baseline target/rift-before --output target/refills.csv
python3 -B bench/lang/contention.py --shared-buffered --runs 41 --baseline target/rift-before --output target/shared.csv
```

The [transfer tests](#channel-transfers-and-record-updates) include channels
with one slot. The [scorecard](../../docs/scorecard.md#buffered-channels-and-step-counting)
uses [21 pairs per test](controls/refills.csv). The second command repeats
two [shared channel tests](controls/shared.csv) with 41 pairs per test.
It uses the same workloads as the scaling run at two and four workers.

### Channel contention

Save the previous release binary as `target/rift-before`. Build the new
release. Run the comparison on an idle host with a new output path.

```sh
cargo build --release
python3 -B bench/lang/contention.py --baseline target/rift-before --output target/contention.csv
```

The [runner](contention.py) sets the worker limit to two or eight. In
[contention.rift](controls/contention.rift), four producers divide the
integers from zero to `n - 1` into four equal ranges. Each producer sends
one range.
Four consumers each receive one quarter of the messages. The runner checks
the combined sum against `n * (n - 1) / 2` for all `n` messages. It also
repeats five [transfer tests](transfers.py) with fewer tasks.

The [scorecard](../../docs/scorecard.md#channel-contention) uses
[21 pairs per test](controls/contention.csv). The baseline is the measured
build in the next section. Its SHA-256 is
`879f89c0013d76a4f2b1591fb998ac61b8d8e750a6394727c06ccbf0f7f5028a`.
The measured build has SHA-256
`20953ed6b710f4baf675d3f2dbd226fde0c427128ee290137ec5ede6dbff4fd1`.

### Channel transfers and record updates

Save the previous release binary as `target/rift-before`. Run these commands
from the repository root with a new output path.

```sh
cargo build --release
python3 -B bench/lang/transfers.py --baseline target/rift-before --output target/transfers.csv
```

The [runner](transfers.py) runs 21 pairs and checks the answer from each
process. [transfer.rift](controls/transfer.rift) sends consecutive integers
from zero. The producer closes the channel after the last send. The consumer
adds the values until it sees the close, then waits for the producer.
The runner uses `--tasks 1` and `--tasks 2`. The limit allows two workers
to share the work. The scheduler can run both tasks on one worker.

The [scorecard](../../docs/scorecard.md#channel-transfers-and-record-updates)
reports CPU and elapsed time separately. It uses [these samples](controls/transfers.csv).
The published baseline is the local release build after the temporary value
and channel storage changes. Its SHA-256 is
`b54e0cde8323ce3e10ee5d3046cb8e0ce6c811454f02dca9c843fae5fb640b21`.
The measured build has SHA-256
`879f89c0013d76a4f2b1591fb998ac61b8d8e750a6394727c06ccbf0f7f5028a`.

### Temporary values and channels

Save the earlier release binary as `target/rift-before`. Build the new release.
Use a new output path. The default run compares 21 pairs of fresh processes.

```sh
cargo build --release
python3 -B bench/lang/allocations.py --baseline target/rift-before --output target/allocations.csv
```

The [runner](allocations.py) generates 256 list readers. It also runs the
temporary record, optional integer, idle channel, message and task tests.
The tree, record and JSON programs come from the core suite.
See the [results](../../docs/scorecard.md#temporary-values-and-channels).

### Counting errors in 1 GiB of logs

The [log benchmark](logs.py) runs separately from the core suite.
It needs jq, Python 3 and an extra 1 GiB of temporary disk space.
Follow the [build and run instructions](../../tools/rift-log/README.md#benchmark).
To refresh the comparison, review all five rounds. Copy the complete CSV to
`bench/lang/controls/logs.csv`. Check the tool versions and machine description
in `scorecard.py`. Regenerate the scorecard and homepage together.

### JSON containers in the native runner

Save the older release binary as `target/rift-before`. Choose a new output path.

```sh
cargo build --release
python3 -B bench/lang/containers.py --baseline target/rift-before --output target/containers.csv
```

The [document program](controls/json_document.rift) reads a file, parses
the document and writes the complete result. Each file contains 50,000
items. The first two files alternate between two short arrays or two
short objects. The next three use distinct numeric arrays, distinct
objects and objects with a longer string. The runner compares the SHA-256
digest of the output with compact JSON from Python.

The other cases use the [JSON lines](#json-lines-in-the-native-runner)
fixtures and the core JSON program. The runner checks each answer.
Each build runs once to warm up. The runner randomizes the order in
each of 21 pairs. Each process includes startup, compilation and output.

### TOML scans in the native runner

Save the older release binary as `target/rift-before`. Use Python 3.11 or later
and choose a new output path.

```sh
cargo build --release
python3 -B bench/lang/toml.py --scans --baseline target/rift-before --output target/toml_scans.csv
```

The [program](controls/toml.rift) reads each file, parses it with `std_toml`
and writes the result as JSON. The runner checks the SHA-256 digest against
Python's `tomllib` and `json`. The cases include a 1 MiB comment, 1 MiB of
spaces and tabs, and 32,768 comment lines with Windows line endings.
The string cases cover 1,024 quoted values, a 384 KiB literal and 32,768
line continuations. The integer arrays contain 32,768 consecutive values
around zero or 4,096 pairs of the signed 64-bit limits.

The other four cases reuse the small document, 4,096 keys, inline tables
and nested tables from the [TOML comparison](#toml-in-the-native-runner).
The runner warms up each build once and randomizes the order in each of
21 pairs. The measurements include startup, compilation, file input and output.

### Decimal output in the native runner

Save the older release binary as `target/rift-before`. Choose a new output path.

```sh
cargo build --release
python3 -B bench/lang/decimals.py --baseline target/rift-before --output target/decimals.csv
```

The [program](controls/decimals.rift) divides 200,000 consecutive integers
from −100,000 through 99,999 by a fixed divisor. It writes one number per
line or one JSON array. The text cases use divisors of 1, 100, 10,000 and 7.
The fixed cases print two decimal places. Division by 8 includes exact ties.
Division by 1,000 includes values on either side of a rounding boundary.
The arrays use divisors of 100 and 7.

The runner compares the SHA-256 digest of the output with a reference
from Python. It uses `repr` for ordinary numbers and `format(x, ".2f")`
for fixed output. It changes `-0.00` to `0.00` for Rift's fixed format.
It also checks the core JSON, n-body and string programs. Each sample
includes startup, compilation and output. Each build runs once to warm
up. The runner randomizes the order in each of 21 pairs.

### File reads in the native runner

Save the older release binary as `target/rift-before`. Use an unused output path.

```sh
cargo build --release
python3 -B bench/lang/file_reads.py --baseline target/rift-before --output target/file_reads.csv
```

The [file reader](controls/read_file.rift) prints the number of characters
in a text file or the number of bytes in a binary file. The small file
contains 4 KiB of ASCII. Three 32 MiB files contain ASCII, repetitions
of `a界🦀`, or all 256 byte values in order. The other programs read JSON
lines, group one million temperatures by station, filter a grayscale
image and check a run-length encoding.

The runner checks each answer. Each process includes startup, compilation,
file input and the work on the data. The runner warms up each build once
and randomizes the order in each of 21 pairs. The operating system can
cache the files. These measurements do not give disk throughput.

### Unicode positions in the native runner

Save the older release binary as `target/rift-before`. Choose a new output path.

```sh
cargo build --release
python3 -B bench/lang/indices.py --baseline target/rift-before --output target/indices.csv
```

The [program](controls/indices.rift) adds the positions of all occurrences
of `a` in the order it visits the characters. Python checks the sum.
Positions count Unicode scalar values. Each walk asks for the length
at each step and takes a slice of one character.

- `small` walks 32 characters. `ascii` walks 32,768 ASCII characters.
- `asciiLarge` and `asciiBack` walk 1,048,576 ASCII characters in each direction.
- `forward` and `reverse` walk 16,384 characters made by repeating `aé界🙂`.
- `random` visits the same text in a fixed order. Each step advances
  12,347 positions modulo 16,384. It reads the length once.
- `find` uses `text_find_from` to locate each match in that text.
- `sparse` walks 16,384 characters. Each group of 32 ends with `é`.
  The other 31 characters use one byte each.

Each sample includes startup, compilation, file input and output.
The runner warms up each build once. It measures 21 pairs in random order.

### Calendar dates in the native runner

Use the [timestamp method](#timestamps-in-the-native-runner) with the
two revisions in the calendar report. Use a separate output file.

```sh
python3 -B bench/lang/timestamps.py --baseline target/rift-before --output target/calendar.csv
```

The four calendar programs use the same inputs as the earlier timestamp
test. The `strings` program provides a control. Each time includes
startup and compilation.

### Byte searches in the native runner

Save the older release binary as `target/rift-before`. Choose a new output path.

```sh
cargo build --release
python3 -B bench/lang/delimiters.py --baseline target/rift-before --output target/delimiters.csv
```

The [byte program](controls/delimiters.rift) adds the positions of line
endings. It looks for LF in `byte` and CRLF in `pair`. Each input has
65,536 records of 256 bytes. The `short` input has 250,000 records of
seven bytes. These files include zero bytes or bytes outside UTF-8.

The other byte tests split the input. They add one to each part's
length and multiply by its position, starting at one. Python checks
the sum. The tests include a missing separator in 16 MiB, 150,000
fields with a two-byte separator and 150,000 partial matches followed
by a complete match. Two 4 MiB inputs repeat `ab`. The last byte of
the pattern occurs often in `fallback` and never in `repeat`.

The final four programs use the [text field tests](#split-fields-in-the-native-runner).
The runner checks each output, warms up each build once and measures
21 pairs in random order. Times include startup and compilation.

### List literals in the native runner

Save the older release binary as `target/rift-before`. Choose a new output path.

```sh
cargo build --release
python3 -B bench/lang/lists.py --literals --baseline target/rift-before --output target/literals.csv
```

The [program](controls/literals.rift) builds one million short lists.
Each iteration reads one element at a changing index. The inputs cover
integers, booleans, floating-point numbers and text. Python checks the
sum or count. The other cases use the core JSON, n-body and record
programs. The runner checks each output, warms up each build once and
measures 21 pairs in random order. Times include startup and compilation.

### TOML in the native runner

Save the earlier release binary as `target/rift-before`. Use Python 3.11
or later for its TOML parser. Choose an unused output path.

```sh
cargo build --release
python3 -B bench/lang/toml.py --baseline target/rift-before --output target/toml.csv
```

The [Rift program](controls/toml.rift) parses one document and prints
the complete tree as JSON. The runner compares the SHA-256 digest of
that output with the digest of Python's JSON output from `tomllib`.
This checks nested values and key order.

The first document contains one setting. The next three contain 256,
1,024 and 4,096 keys at the root. The remaining documents each have
1,024 entries. They cover one section, dotted keys, separate headers,
arrays of tables, inline tables and nested tables.

Each sample includes startup, compilation, file input and JSON output.
The runner warms up each build once and randomizes their order in
each of 21 pairs.

### Loading built-in functions at startup

The [paired measurements](controls/run_prelude.csv) compare two local release
builds. The first loaded the full prelude. The second selected the functions
a standalone run can use. This includes functions referenced by standard
modules, other built-ins and the compiler. Both builds checked the same
source on each run. See [Compilation and short runs](#compilation-and-short-runs)
for the seven inputs.

Save the earlier binary as `target/rift-before`. Use an unused output path.

```sh
cargo build --release
python3 -B bench/lang/compiler.py --baseline target/rift-before --runs 61 --output target/run_prelude.csv
```

The measured executables had these SHA-256 hashes.

| Build | SHA-256 |
|---|---|
| Full prelude | `a46aa8b8361af98abab4762527f54a5c977c6d62d9eb6c758bd7ae69154f8fd5` |
| Selected functions | `5c8b66e63243f0afea4df90763aead8a9fac0b3760c0e9af4a05e0f9a674db02` |

### Compilation and short runs

Save the earlier release binary as `target/rift-before`. Build the new
revision. Choose an unused output path.

```sh
cargo build --release
python3 -B bench/lang/compiler.py --baseline target/rift-before --output target/compiler.csv
```

Each sample starts a new `rift run` process. The time includes loading
the executable, checking the source, generating code and running it.
The operating system can cache files. The two builds run in random
order in each of 21 pairs after one warmup per build.

- `greet` prints one greeting from the example script.
- `paths` reads one file name and prints its parts.
- `timestamps` parses the Unix epoch in RFC 3339 format.
- `short` finds three digits in the same six characters as the regex test.
- `toml` parses one setting and reads its value.
- `nbody` and `records` run the full core benchmarks.

The runner checks each output. These comparisons measure changes
between Rift builds. They do not change the language rankings.

### Regular expression searches in the native runner

Save the earlier release binary as `target/rift-before`. Build the new
revision. Choose an unused output path.

```sh
cargo build --release
python3 -B bench/lang/regex_search.py --baseline target/rift-before --output target/regex-search.csv
```

The [search program](controls/regex_search.rift) reads a file and
compiles the pattern each time. The runner uses Python's `re` module
to check match positions, counts and the sum of all start and end
positions. It checks a SHA-256 digest of each split or replacement
output.

- `short` finds three digits in a six-character file.
- `tail` matches after 120,000 copies of `é`.
- `absent` searches 110,000 characters for digits.
- `anchored` fails at the first character of a 120,000-character file.
- `greedy` matches 110,000 consecutive letters.
- `fields` finds 4,000 runs of digits.
- `empty` includes matches that consume no characters.
- `split` splits at 8,000 commas with optional spaces.
- `capture` reverses the fields of 3,000 key and value pairs.
- `regex` runs the existing true or false search on 10,000 log lines.

Each sample includes startup and compilation. After one warmup per
build, the runner measures 21 pairs in random order.

### Timestamps in the native runner

Save the older release binary as `target/rift-before`. Build the new
revision. Choose an unused output path.

```sh
cargo build --release
python3 -B bench/lang/timestamps.py --baseline target/rift-before --output target/timestamps.csv
```

The [timestamp program](controls/timestamps.rift) reads 100,000 rows
per input. The runner uses Python's `datetime` to prepare the same
dates for both builds. Each process reads its own input from disk.

- `utc` parses UTC timestamps with whole seconds.
- `offsets` parses milliseconds with UTC and four nonzero offsets.
- `reject` replaces a digit in the year, day, minute or second.
  The program checks the error for each row.
- `dates` converts Unix milliseconds to calendar dates and back.
  It checks each result and adds the weekday to the sum.
- `strings` runs the core string benchmark as a control.

The runner checks each sum, error count or control output. It runs
each build once to warm up. It measures 21 pairs in random order.
The timings include startup, compilation and file processing.

### File paths in the native runner

Save the older release binary as `target/rift-before`. Build the new
revision. Choose an unused output path.

```sh
cargo build --release
python3 -B bench/lang/paths.py --baseline target/rift-before --output target/paths.csv
```

The [path program](controls/paths.rift) reads one path per line.
It prints the parent directory, file name and extension. Each file
name ends in `.tar.gz`. The runner checks the SHA-256 digest of the
complete output against Python's `posixpath` results.

- `files` has 50,000 names without a directory.
- `short` has the same names under `src/lib/`.
- `deep` has 3,000 names under 96 directories named `src`.
- `unicode` has 3,000 names under 96 directories that alternate
  between `文書` and `été`.
- `strings` runs the core string benchmark as a control.

The runner starts a new process for each sample. It runs each build
once to warm up. It then measures 21 pairs in random order. Each timing
includes startup, compilation and input and output.

### Range loops and list construction in the native runner

Save the older release binary as `target/rift-before`. Build the new
revision. Use the same host and an unused output path.

```sh
cargo build --release
python3 -B bench/lang/lists.py --baseline target/rift-before --output target/lists.csv
```

The [range program](controls/ranges.rift) reads the bounds from the
command line. The input contains four million integers starting at 17.
`scan` sums all the integers. `first` stops at the first multiple of
1,024. `shared` adds the first list element to the sum after the loop.
This last read requires the list.

The [list program](controls/fills.rift) builds and reads each list.
`flags` counts four million true values. `numbers` sums two million
copies of 7. The control `varying` sums two million distinct integers.
The runner also measures three programs from the core suite.
[sieve](rift/sieve.rift) fills a list with false values.
[records](rift/records.rift) uses constant range bounds.
[loop](rift/loop.rift) computes a fixed sum.

Each build runs once before measurement. The runner then measures
21 pairs per program in random order within each pair. It checks the
sum against the arithmetic series formula. Each sample includes startup
and compilation.

### Direct function calls in the native runner

Save the older release binary as `target/rift-before`. Build the new
revision. Use the same host and an unused output path.

```sh
cargo build --release
python3 -B bench/lang/calls.py --baseline target/rift-before --output target/calls.csv
```

The runner starts each build once before measurement. It then runs
21 pairs per program. It varies the order within each pair and checks
each result. Each process reads, checks, compiles and runs the source.

- [local](controls/local.rift) calls a function one million times.
  The function reads a list and adds an offset.
- [captured](controls/captured.rift) filters 500,000 indices, maps the
  remaining indices to weights and sums the scores. Each function reads
  a different list from the enclosing function.
- [searches](controls/searches.rift) runs three predicates. Each must
  visit all 500,000 items to find the answer.
- [escape](controls/escape.rift) passes a function to another function.
  The loop still calls the function through its value.
- [records](rift/records.rift) runs the core benchmark without changes.

### JSON lines in the native runner

Save the older release binary as `target/rift-before`. Build the new
revision. Use the same host and an unused output path.

```sh
cargo build --release
python3 -B bench/lang/fields.py --json --baseline target/rift-before --output target/json-lines.csv
```

The [event reader](workloads/events.rift) parses one JSON object per
line. The runner checks the count and sum of the IDs. The `events` input
has 30,000 rows. Each of the following inputs has 50,000 rows.

| Input | Data in each object |
|---|---|
| tiny | One integer ID |
| unique | Two new keys and a new text value beside the ID |
| escaped | Escaped names, quotes, tabs and Unicode text |
| long | A string with 88 four-byte characters |
| many | The ID and 13 other integer fields |
| nested | An array with nested objects, arrays, a boolean and null |

The [json](rift/json.rift) program builds 100,000 records. It writes
one JSON array, reads it and sums the IDs. The runner checks both the
sum and the count. It measures each program in 21 pairs after one warmup.
It randomizes the order within each pair. Each sample includes startup
and compilation. Input generation happens before the timer starts.

For documents of up to 256 bytes, a native run starts to reuse parser
storage on the second call with a small document. It keeps up to 256
object keys, 128 strings of at most 16 bytes each and both boolean values.
It compares decoded text before it reuses a key or string. Larger
documents use separate storage. A parse error clears unfinished arrays.
The writer keeps its two innermost containers on the stack. It stores
outer containers in a vector when it writes a deeper value.

### Split fields in the native runner

Save the old release binary as `target/rift-before`. Build the new revision
on the same host. Run the comparison with an unused output path.

```sh
cargo build --release
python3 -B bench/lang/fields.py --baseline target/rift-before --output target/fields.csv
```

Add `--rows` to include [two numeric inputs](controls/rows.rift).
Both contain 100,000 rows. Each row starts with a name and a signed
integer. The program sums the second field. The `longRows` input adds
an unused third field of 288 UTF-8 bytes to each row.

The runner checks each answer. It runs one warmup and 21 measured pairs
per program. It randomizes the order of the two builds in each pair.
Each sample includes startup and compilation in a new `rift run` process.
The CSV records CPU time, elapsed time and peak resident memory.

- [stations](workloads/stations.rift) groups 100,000 rows by 128 station
  names. `stationsWide` uses the same program with one million rows and
  4,096 names. The runner checks a SHA-256 digest of all output rows.
- [events](workloads/events.rift) reads 30,000 lines of JSON.
- [wordfreq](rift/wordfreq.rift) counts one million words.
- [json](rift/json.rift), [records](rift/records.rift) and
  [strings](rift/strings.rift) check the cost of changes to the runtime
  in programs without a split loop.

The native compiler can read one field at a time when a loop is the
only reader of a split list. The separator must be a single ASCII byte
in a literal. The loop keeps the source text alive. If the field only
serves as a key for `map_get_or` and `map_set` in the same block, the map
can read it directly. Only a new key needs a copy. A loop that keeps
its fields in another list still uses the full split.

If a program reads only fields zero and one, the compiler can skip the
list and the rest of the row. It checks for a missing second field when
the program reads it. This preserves the location of the error.
If a loop splits each row and only checks whether the row is empty
before the split, Rift can use offsets into the input. It searches
for the separator up to the end of that row. It can parse a number
in the second field without copying the field. If the program also
uses the full row elsewhere, the loop keeps the row text.

The compiler can also parse an integer while it skips one literal ASCII
byte. This removes the temporary text in calls such as
`int_of_text(text_replace(s, ".", ""))`. Both calls still take their steps.
Proof audits use the original code.

A native run can reuse discarded storage for records with up to eight
fields and texts of up to 256 bytes. It clears the record fields first.
It keeps one record per size and up to 16 texts longer than 20 bytes.
Shared values keep their contents. All spares expire at the end of the run.

### Fixed sums in the native runner

Use two release builds. Save the older executable as `target/rift-before`.
Then build the new revision and run the comparison on the same host.

```sh
cargo build --release
python3 -B bench/lang/series.py --baseline target/rift-before --output target/series.csv
```

The runner starts a new `rift run` process for each sample. It checks
each output. It runs one warmup and 31 measured pairs per program.
It randomizes the order of the builds in each pair. The CSV records CPU
time, elapsed time, and peak resident memory. Both builds use the typed JIT.

- [loop](rift/loop.rift) sums multiples of seven and takes a remainder.
- [linear](controls/linear.rift) adds decreasing terms. It includes the
  last index in the result. The iteration count leaves a partial group.
- [weighted](workloads/weighted.rift) reads 8 MiB of input at runtime.
  The runner calculates the expected sum before it starts the timer.

These pairs compare two Rift builds. They are separate from the language
rankings.

### Script startup

The full suite includes this test. To run it alone, use Python and Node.

```sh
cargo build --release
python3 -B bench/lang/startup.py --output target/startup.csv
```

Each process reads one argument and prints `Hello, Ada!`. The runner checks
the output. It uses [the greeting script](../../examples/greet) for the Rift
file and redirects that file to standard input for `rift run -`. For inline
Rift and the module body, it removes the interpreter line. The module declares
the `io` and `env` effects. All four commands use the typed JIT.
Node and Python run equivalent inline code.

The runner measures 31 rounds after one warmup per command. It changes the order
with a fixed random seed. Elapsed time includes process startup, reading source,
compilation, output, and shutdown. The operating system can cache files.
The ten core program totals exclude this test.

### Repeated script calls

Use the same release CLI to measure the cost of repeated calls.

```sh
python3 -B bench/lang/batch.py --output target/batch.csv
```

Each round runs 20 greetings with distinct arguments. The runner uses either
20 separate CLI processes or one `rift run --batch` process. It tests both
inline code and the [script file](../../examples/greet). It checks each
response before sending the next input. After the first request, each batch
reply must report reuse and zero new JIT compilations.

The clock starts before launch and stops after the last process exits.
It includes client work, JSON messages, file reads, and output checks.
The runner shuffles the four cases with a fixed seed. It measures 31 rounds
after one warmup round. Each round starts with an empty compilation cache.

### How the runner measures a program

Each implementation runs once for warmup. The runner then starts a new process
for each of nine rounds. It shuffles the order within each round with a fixed
seed. The runtime suites include process startup and output. They exclude input
file generation and ahead-of-time compilation. `rift run` includes compilation.
Java and Node include VM startup. These tests do not measure steady-state VM
throughput.

The runner uses `wait4` for CPU time (user plus system) and peak resident memory.
It uses a monotonic clock for elapsed time. On Linux, a
[small launcher](measure_linux.c) forks each child to keep the Python interpreter's
memory out of the peak. The CSV reports bytes. The charts use decimal MB.
The summary compares medians. It marks results as close if the inclusive
first-to-third quartile intervals overlap, including at one endpoint. This rule
describes the sample spread. It gives no statistical guarantee.

Rift AOT uses `rift build --aot-c`. Rust uses `-C opt-level=3 -C target-cpu=native`.
Go uses `go build`. C uses `-O3 -ffp-contract=off`. The runner checks the output
of every process, including warmups, against [expected.json](expected.json).
It ignores trailing line endings. A checksum can miss errors in fields that it
does not cover. Check the source before you compare different algorithms.

## Core programs


The same ten programs in Rift, Python, JavaScript (Node), Go, and Rust, each printing a
checksum so every language's output can be compared:

- `fib`: recursive calls, fib(32).
- `loop`: a fixed sum over 100 million integers. Some compilers remove the loop.
- `sieve`: primes up to 5 million in a list of Bools.
- `wordfreq`: build 1 million words, split them, count them in a map.
- `sort`: sort 1 million integers.
- `json`: build 100,000 records, write JSON, parse it back.
- `strings`: build a 12 MB text, search it 1,000 times.
- `trees`: build and walk binary trees (allocation).
- `nbody`: 200,000 steps of a five-body simulation (floats).
- `records`: update a record that holds a list, a list of records, and call function values that capture a list.

### Rift compiler optimizations

The C backend can change how a program stores or processes its data.
These optimizations apply to other programs with the same operations.

- In `trees`, the compiler stores each temporary node as an array of child
  pointers. A null pointer represents a leaf. The program releases the whole
  tree after the traversal. The long-lived tree keeps its reference counts.
- In `json`, the parser can share object keys within a read-only result.
  It checks the bytes before it reuses a key.
- In `strings`, the C backend writes literals and decimal integers directly
  into the join buffer when each temporary text has a single use.
- In `records`, the compiler can calculate the remainder once after a sum.
  It checks the list length and the range of the operands. If the checks
  fail, it runs the original fold with its integer overflow checks.

Native `rift run` can share storage for repeated pairs of values in union
cases. This matters for `trees`, where many branches are identical. Rift
still builds and visits each logical node. The runtime checks the field
values and the tags of child cases. It shares a nested pair only if it
already holds both child payloads. It stops probing after 64 misses.
This test does not predict the cost of trees with distinct labels.

To check how much repeated values affect the result, run both controls.
Each builds and walks 32 trees of depth 15. The first uses four labels.
The second uses 32,768 different labels per tree. The expected sums are
6,291,456 and 51,539,607,552. These controls are separate from the scorecard.

```sh
target/release/rift run bench/lang/controls/labels.rift -- repeated
target/release/rift run bench/lang/controls/labels.rift -- distinct
```

For `records`, the native compiler can call the local lookup function
directly. It can do this when it can identify every use as a call.
The function can read a captured list. If the program stores or passes
the function elsewhere, the compiler keeps the function value.

The native compiler can also call a known function directly inside
`list_map`, `list_filter`, `list_fold`, `list_any`, `list_all` and
`list_find`. Its arguments and result must be scalars. It can capture
numbers, booleans and values that it only reads.

The native compiler can calculate each integer in a `list_range` loop
from the start and the index. The bounds can come from input.
The loop must check the index against the length before each read.
The runner can skip the allocation for up to 4,194,304 integers.
It can also skip the allocation if only the length is needed.
Larger ranges still use the original allocation check. The compiler
keeps the list if another operation reads it. Proof audits use the
original code.

For a fixed loop that appends the same integer, Boolean or floating-point
value to an empty list, the native runner can allocate the list once.
The loop must append 64 to 8,388,608 elements. The runner first counts
the original steps. If the step limit stops the loop, it skips the
allocation. A loop that changes the value on each pass keeps its pushes.

In `loop` and `weighted`, the native and C backends can take the remainder
once after the loop. The loop must run a known positive number of times.
The starting value and each term must be nonnegative. The divisor must be
a positive constant. The compiler must prove that the entire sum fits in
`I64` and that only the final result is visible. If that proof fails,
Rift can still replace a remainder with one conditional subtraction when
the sum stays between zero and twice the divisor, excluding the upper
limit. Otherwise it keeps the remainder.

For `loop`, all inputs are constants. In the published build, Clang
computed the Rift AOT result at compile time. Rust did the same for the
tuned program. Those times mainly measure startup and output.

The native runner can now calculate a fixed sum during compilation.
The counter must start at zero and increase by one. The bound must give
at least 64 iterations. Each term must be a linear expression in the
counter, such as `3 * i + 2`. The compiler checks each intermediate
expression at both ends of the range. The terms must all be nonnegative
or all be nonpositive. This lets the compiler prove that the partial
sums fit in `I64`. The loop must have no other effects.

Rift still counts every step. On ARM64 it checks up to 64 steps at once.
If the budget runs out in a group, Rift counts those steps individually
at the original source location. On x86-64 Rift counts one step at a time.
Use `weighted` to test a sum that depends on data from a file.

In `strings` and `wordfreq`, native `rift run` can write each new piece
of text to a buffer. The loop must start with an empty list. It must
append one piece per pass. Only `text_join` can read the list. The
separator must be a short literal. The buffer and the final text both
use memory during the last copy.

For a private join of decimal integers, Rift writes the digits into
the buffer without allocating a text for each number. A number can have
a prefix, a suffix, or both. Rift loads a literal prefix or suffix once
if only the join reads it. Other uses of the formatted number keep
the original conversion. The loop keeps its steps and error locations.

The [numbered text control](controls/generated.rift) joins 500,000
numbered strings with a vertical bar. It prints the length, 3,888,889.
It measures text construction without the 1,000 searches in `strings`.

```sh
target/release/rift run bench/lang/controls/generated.rift
```

If the loop appends the same text literal on each pass, native Rift
can count the pushes instead. It still executes each loop step.
At the join, it uses the count and separator to write the final text
in one allocation. The separator can come from a function argument.
Rift keeps the list if another operation reads it.

The following control joins 500,000 copies of one letter with a
one-character separator. It prints the length, 999,999. This control
is separate from the scorecard.

```sh
target/release/rift run bench/lang/controls/short.rift
```

In `json`, native `rift run` can write each new object to a buffer
before the next pass. The loop must build a private list for a single
call to `json_text(Json.Array(items))`. Rift still builds each object,
writes the entire document, parses it, and sums the IDs.

Native `rift run` can reuse storage for short temporary texts. This applies
to `strings`, `wordfreq`, and the station workloads. A run can keep one
buffer for each byte length from 0 to 20, up to 16 buffers for lengths
from 21 to 256 bytes and one list for two text fields. It reuses a buffer only when the length and ASCII flag match and no other
value refers to it. A large split can also share repeated short fields.
The cache has 4,096 slots. Each slot holds up to two fields.
Rift compares the full field before sharing it.

When parsing JSON documents of at least 4 KiB, the Rift runtime can share
the values of repeated booleans and up to 128 short strings per document.
It compares the decoded strings and stops looking for repeated strings
after 256 consecutive misses. This applies to the native `json` workload.
The C backend has a separate JSON parser.

Both native `rift run` and the C backend can index a text after repeated
searches. This applies to `strings`. The Rust and Go programs call their
standard substring search functions for each query. The result includes
the cost of building the index and the benefit of reusing it.

Rift considers texts from 256 KiB to 16 MiB and patterns of 9 to 256 bytes.
It builds the index after scanning the equivalent of 24 full texts. It
samples six bytes at every fourth position and checks each candidate
against the full pattern. A long chain of candidates triggers a direct scan.
The index uses about one byte per input byte plus 512 KiB. Native execution
can retain one indexed text per run. Compiled C can keep one index per
function call and clears it when the source variable changes.

### Tuned implementations

The [Rust](rs/tuned) and [Go](go/tuned) alternatives solve the same tasks.
Some change the algorithm or memory layout. The comparison measures the whole
implementation. It cannot isolate compiler quality.

| Program | Changes from the original |
|---|---|
| loop | Take the remainder once after the loop. The full sum fits in a signed 64-bit integer. |
| sieve | Allocate the complete array at the start. |
| wordfreq | Write words into one buffer. Count borrowed slices in Rust. Use a split iterator in Go. |
| sort | Reserve space. Use Rust `sort_unstable` and Go `slices.Sort`. Equal integers are interchangeable. |
| json | Rust writes the fixed schema directly and reuses the original parser. Go encodes and decodes typed records. |
| strings | Rust writes into a single buffer. The original Go code already uses a builder. |
| trees | Store child indices in an array. Reuse storage between trees. |
| records | Reserve space for histories. Combine the map and reduction loops. |

The tuned view always selects these versions where available, even if they
take longer. It uses the original code for `fib`, `nbody`, and Go `strings`.
The Rust JSON tests use the parser in this repository. They do not measure
`serde_json`. Submit faster implementations with their source, build flags,
and output checks. Keep the original measurements available for comparison.

### Compare two Rift compilers

```sh
python3 -B bench/lang/compare.py --baseline /path/to/older/rift \
  --fail-regression 10 --output target/paired.csv
```

The runner compiles the same sources with both compilers. It runs both builds
in the same rounds. The example exits with an error if the median AOT CPU time
increases by more than 10% and the quartile intervals do not overlap. Inspect
the samples and repeat the test before you attribute a change to the compiler.

Add `--source` to compare `rift run` with both compilers in the same rounds.
The runner checks `source` against `sourceBaseline` and checks AOT separately.
Either mode can fail the regression check.

Use `--program json --program records` to select programs. Use `--runs 15` for
more rounds. The options `--source`, `--scripts`, and `--tuned` add `rift run`,
Node and Python, and the tuned comparisons. Use `--checked` to add a Rust build
with integer overflow checks.

## Additional workloads

[extended.py](extended.py) generates fixed inputs. It runs only the implementations
listed for each program. An empty cell in the scorecard means no comparison.
The [sources](workloads) use standard libraries and the packages in this repository.

| Program | Input and output check |
|---|---|
| stations | Aggregate 100,000 temperatures for 128 UTF-8 station names. |
| stationsWide | Aggregate 1,000,000 temperatures for 4,096 names. |
| csv_rows | Parse 20,000 rows with quotes, commas, and embedded newlines. Check row count, amount sum, and character count. |
| events | Parse 30,000 nested JSON lines with escapes and UTF-8. Check the count and ID sum. |
| regex | Match an anchored request pattern against 10,000 lines. Check the number of matches. |
| unicode | Replace text in 80,000 lines. Check the number and sum of Unicode code points. |
| graph | Build a graph with 500,000 vertices and three edges per vertex. Check the breadth-first traversal order by checksum. |
| lru | Access a 256-entry cache one million times with 1,024 integer keys. Check hits and the first and last keys. |
| weighted | Read 8 MiB of bytes. Multiply each byte by its position, starting at one. Sum the products modulo 1,000,000,007. |
| image | Apply a 3 by 3 box filter to the interior of a 1,024 by 1,024 grayscale image. Sum the output pixels. |
| rle | Encode byte runs of lengths 1 to 511. Check the compressed size and exact decoded bytes. |
| matmul, axpy | Compare checksums with C for ten 200 by 200 matrix products and 50 vector updates of one million elements. |
| fnv, sha | Build a 16 MiB buffer and hash it with FNV-1a or SHA-256. All versions implement the algorithm directly. |
| loop, sieve, nbody | Repeat these core programs with C in separate rounds. |

For `weighted`, Python generates the file with seed 219 and calculates
the expected sum with arbitrary-precision integers. All three languages
read the same file during each timed run. The Rust and Go programs take
the remainder once after the loop. The Rift source takes a remainder on
each pass so the compiler must prove it can move that operation.

The station tests use synthetic files. Temperatures range from −99.9 to 99.9.
Each program prints the count, sum, minimum, and maximum for each station in
sorted order. Values use tenths of a degree. The runner checks the SHA-256 digest
of all output against a separate Python calculation. These are scaled tests.
The scorecard has no billion-row result. To try a different size, run

```sh
python3 -B bench/lang/extended.py --program stations --station-rows 500000 \
  --runs 3 --output target/stations.csv
```

## Tools and HTTP

[toolchain.py](toolchain.py) measures five checks and C builds after warmup.
It verifies every executable. It reads the static analysis counts from
`rift check --json`. It also reproduces a recorded overdraft and checks the
corrected program during execution, recording, and replay on different thread
counts. The [network runner](../net/README.md) measures dynamic JSON responses
and idle memory separately.

## Application benchmarks

Run the following commands on an idle Unix host.

```sh
cargo build --release --locked
python3 -B bench/lang/applications.py --output target/apps.csv
```

Each application runs once before timing. The runner saves the first
`--cached-aot` launch separately. It uses a different temporary home for
each application. Each measured round starts a new process for every build
in random order. The runner uses the same file and argument bytes for each
implementation. It reads and checks output after timing.

- The greeting reads one name. The packaged CLI uses the release workflow
  setting `CARGO_PROFILE_RELEASE_STRIP=symbols`. The local CLI keeps symbols.
- The station CLI uses the three programs in `workloads/stations.*`. Python
  generates 100,000 readings and checks the complete sorted report.
- The [search tool](../../tools/rift-search/README.md) reads the guide.
  The runner replaces each character outside printable ASCII with one space.
  One line is one document. Each process builds an index and answers 48
  queries. The [Rust](apps/search.rs) and [Go](apps/search.go) implementations
  target this ASCII input and a limit of ten hits. A Python scan checks all
  hits, including ties, text and scores. The relative score tolerance is
  1e-12. The CSV stores a digest of the verified reference answer so that
  differences in JSON formatting do not affect comparisons.

Elapsed time includes the complete launch. Peak memory comes from the OS.
The cached launcher replaces its process image with the executable. The
OS can report only the final image for this metric. The executable size
column excludes cache storage. The cache column counts the native program.
It excludes the checksum and filesystem overhead. The HTTP comparison uses
a [separate client and server test](../net/README.md#dynamic-json-responses).

## Refresh the scorecard and homepage

Review the hardware, tool versions, output checks, and sample spread first.
Use one complete run for all files. From the repository root, run

```sh
cp target/benchmarks/results.json target/benchmarks/results.csv target/benchmarks/extended.csv target/benchmarks/toolchain.csv target/benchmarks/applications.csv bench/lang/
cp target/benchmarks/http.csv bench/net/results.csv
cp target/benchmarks/startup.csv target/benchmarks/batch.csv bench/lang/controls/
python3 -B bench/lang/scorecard.py
python3 -B bench/lang/scorecard.py --check
```

CI and `scripts/verify.sh` check that both views match the samples.
The older macOS runner in `run.rift` reports best times in seconds.
Keep those historical results separate.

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

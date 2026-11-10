# Language benchmark

The same ten programs in Rift, Python, JavaScript (Node), and Go, each printing a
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

fib rift | 2178309 | target/release/rift run bench/lang/rift/fib.rift
fib go | 2178309 | target/langbench-go fib
fib rust | 2178309 | target/langbench-rs/fib
fib rust-checked | 2178309 | target/langbench-rs/fib-checked
loop rift | 405000007 | target/release/rift run bench/lang/rift/loop.rift
loop go | 405000007 | target/langbench-go loop
loop rust | 405000007 | target/langbench-rs/loop
loop rust-checked | 405000007 | target/langbench-rs/loop-checked
sieve rift | 348513 | target/release/rift run bench/lang/rift/sieve.rift
sieve go | 348513 | target/langbench-go sieve
sieve rust | 348513 | target/langbench-rs/sieve
sieve rust-checked | 348513 | target/langbench-rs/sieve-checked
wordfreq rift | 512 2089 | target/release/rift run bench/lang/rift/wordfreq.rift
wordfreq go | 512 2089 | target/langbench-go wordfreq
wordfreq rust | 512 2089 | target/langbench-rs/wordfreq
wordfreq rust-checked | 512 2089 | target/langbench-rs/wordfreq-checked
sort rift | 0 999999 260645284 | target/release/rift run bench/lang/rift/sort.rift
sort go | 0 999999 260645284 | target/langbench-go sort
sort rust | 0 999999 260645284 | target/langbench-rs/sort
sort rust-checked | 0 999999 260645284 | target/langbench-rs/sort-checked
json rift | 100000 4999950000 | target/release/rift run bench/lang/rift/json.rift
json go | 100000 4999950000 | target/langbench-go json
json rust | 100000 4999950000 | target/langbench-rs/json
json rust-checked | 100000 4999950000 | target/langbench-rs/json-checked
strings rift | 11888890 1000 LINE 0 | target/release/rift run bench/lang/rift/strings.rift
strings go | 11888890 1000 LINE 0 | target/langbench-go strings
strings rust | 11888890 1000 LINE 0 | target/langbench-rs/strings
strings rust-checked | 11888890 1000 LINE 0 | target/langbench-rs/strings-checked
trees rift | 8947456 131071 | target/release/rift run bench/lang/rift/trees.rift
trees go | 8947456 131071 | target/langbench-go trees
trees rust | 8947456 131071 | target/langbench-rs/trees
trees rust-checked | 8947456 131071 | target/langbench-rs/trees-checked
nbody rift | -0.169267132 | target/release/rift run bench/lang/rift/nbody.rift
nbody go | -0.169267132 | target/langbench-go nbody
nbody rust | -0.169267132 | target/langbench-rs/nbody
nbody rust-checked | -0.169267132 | target/langbench-rs/nbody-checked
records rift | 499500000 1000000 599360 537049050 464499997 | target/release/rift run bench/lang/rift/records.rift
records go | 499500000 1000000 599360 537049050 464499997 | target/langbench-go records
records rust | 499500000 1000000 599360 537049050 464499997 | target/langbench-rs/records
records rust-checked | 499500000 1000000 599360 537049050 464499997 | target/langbench-rs/records-checked
fib hand fib | 2178309 | target/ceiling/fib
fib hand fib-no-steps | 2178309 | target/ceiling/fib-no-steps
fib hand fib-no-overflow | 2178309 | target/ceiling/fib-no-overflow
fib hand fib-no-depth | 2178309 | target/ceiling/fib-no-depth
sieve hand sieve | 348513 | target/ceiling/sieve
sieve hand sieve-no-steps | 348513 | target/ceiling/sieve-no-steps
sieve hand sieve-no-overflow | 348513 | target/ceiling/sieve-no-overflow
sieve hand sieve-no-index | 348513 | target/ceiling/sieve-no-index
nbody hand nbody | -0.169267132 | target/ceiling/nbody
nbody hand nbody-no-steps | -0.169267132 | target/ceiling/nbody-no-steps
nbody hand nbody-no-overflow | -0.169267132 | target/ceiling/nbody-no-overflow
fib-large rift | 102334155 | target/release/rift run target/ceiling/large/rift/fib.rift
fib-large go | 102334155 | target/ceiling/large/go fib
fib-large rust | 102334155 | target/ceiling/large/rust/fib
fib-large rust-checked | 102334155 | target/ceiling/large/rust/fib-checked
sieve-large rift | 3001134 | target/release/rift run target/ceiling/large/rift/sieve.rift
sieve-large go | 3001134 | target/ceiling/large/go sieve
sieve-large rust | 3001134 | target/ceiling/large/rust/sieve
sieve-large rust-checked | 3001134 | target/ceiling/large/rust/sieve-checked
nbody-large rift | -0.169297681 | target/release/rift run target/ceiling/large/rift/nbody.rift
nbody-large go | -0.169297681 | target/ceiling/large/go nbody
nbody-large rust | -0.169297681 | target/ceiling/large/rust/nbody
nbody-large rust-checked | -0.169297681 | target/ceiling/large/rust/nbody-checked
sort-large rift | 0 999999 575245123 | target/release/rift run target/ceiling/large/rift/sort.rift
sort-large go | 0 999999 575245123 | target/ceiling/large/go sort
sort-large rust | 0 999999 575245123 | target/ceiling/large/rust/sort
sort-large rust-checked | 0 999999 575245123 | target/ceiling/large/rust/sort-checked
records-large rift | 994999972 10000000 1485500 664992958 644999966 | target/release/rift run target/ceiling/large/rift/records.rift
records-large go | 994999972 10000000 1485500 664992958 644999966 | target/ceiling/large/go records
records-large rust | 994999972 10000000 1485500 664992958 644999966 | target/ceiling/large/rust/records
records-large rust-checked | 994999972 10000000 1485500 664992958 644999966 | target/ceiling/large/rust/records-checked
fib-large hand fib | 102334155 | target/ceiling/fib 40
fib-large hand fib-no-steps | 102334155 | target/ceiling/fib-no-steps 40
fib-large hand fib-no-overflow | 102334155 | target/ceiling/fib-no-overflow 40
fib-large hand fib-no-depth | 102334155 | target/ceiling/fib-no-depth 40
sieve-large hand sieve | 3001134 | target/ceiling/sieve-large
sieve-large hand sieve-no-steps | 3001134 | target/ceiling/sieve-no-steps-large
sieve-large hand sieve-no-overflow | 3001134 | target/ceiling/sieve-no-overflow-large
sieve-large hand sieve-no-index | 3001134 | target/ceiling/sieve-no-index-large
nbody-large hand nbody | -0.169297681 | target/ceiling/nbody-large
nbody-large hand nbody-no-steps | -0.169297681 | target/ceiling/nbody-no-steps-large
nbody-large hand nbody-no-overflow | -0.169297681 | target/ceiling/nbody-no-overflow-large

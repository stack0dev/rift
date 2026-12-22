# rlog

`rlog` reads JSON Lines from standard input. It writes one JSON value per output line.
It can filter events, extract a nested field, or count values of a field.

Build from the repository root with a Rift binary built from this checkout.

```sh
cargo build --release
target/release/rift build --aot-c --deny-open tools/rift-log -o target/rlog
```

## Count failed requests by status

```sh
target/rlog --where level '"error"' --count-by http.code --limit 2 <<'JSON'
{"level":"error","http":{"code":503}}
{"level":"info","http":{"code":200}}
{"level":"error","http":{"code":503}}
{"level":"error","http":{"code":500}}
JSON
```

The most frequent status comes first. Equal counts keep the order of first occurrence.

```jsonl
{"key":503,"count":2}
{"key":500,"count":1}
```

To run the same code without a separate build, use
`target/release/rift run tools/rift-log -- --count-by http.code < events.jsonl`.

## Options

| Option | Behavior |
| --- | --- |
| `--where PATH JSON` | Keep a row if the field equals the JSON value. Repeat to require all conditions. |
| `--select PATH` | Print the selected JSON value. Skip rows with no such field. |
| `--count-by PATH` | Count each compact JSON representation of the field. Skip missing fields. |
| `--limit N` | Write at most N rows. N must be between 1 and 1,000,000. |
| `--help` | Print the command syntax. |

Use dots between object keys. A path cannot address array positions, empty keys, or keys that contain dots.
Use `--where ok false` for a Boolean. Use `--where ok '"false"'` for a string.
A missing field differs from a field that contains `null`.

Use at most one of `--select` and `--count-by`. Without either option, the tool writes the original matching lines.
It skips blank lines. It stops reading when it reaches the output limit in filter or select mode.
Count mode reads all input. It keeps a table of groups and sorts the keys before output.
It rejects more than 1,000,000 distinct groups. Large keys and large lines can still use substantial memory.
Object keys in different orders produce different group strings.

The exit status is 0 on success, 1 for a data error, and 2 for an option error.
A parse error includes the physical line number. Earlier output remains on standard output.

## Benchmark

Run these commands from the project root. Install jq and Python 3 first.
The test needs 1 GiB of temporary disk space. Use a new output file.

```sh
cargo build --release
target/release/rift build --aot-c --deny-open tools/rift-log -o target/rlog
python3 -B bench/lang/logs.py --output /tmp/rift-logs.csv
```

The runner generates 1 GiB of JSON Lines data before it starts the timer.
It repeats a 1 MiB block of 2,048 events. Each event has a level, an ID,
an HTTP status and path, and a fixed message. Some status 500 events have
level `info`. The filter must exclude them.

Each process reads the file from standard input. The runner compares compiled
`rlog`, `rift run`, jq with `reduce inputs`, and Python with `json.loads`
and `Counter`. All four stream the input. The runner checks the exact output
against the expected counts. It randomizes the order in each round.
The CSV excludes the first round. It contains CPU time, elapsed time, peak
resident memory and output for each process.

For a short check, add `--mib 4 --runs 1`. See the
[full results](../../docs/scorecard.md#counting-errors-in-1-gib-of-logs).

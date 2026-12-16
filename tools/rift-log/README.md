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

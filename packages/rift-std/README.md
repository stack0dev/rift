# rift-std

Pure-Rift standard library modules for everyday application and tooling tasks: typed JSON extraction and builders, UTC dates and timestamps, URL parsing and resolution, POSIX paths, declarative CLI flags, regular expressions, CSV tables, and TOML configuration. Every module is written in pure Rift with zero C FFI dependencies and returns typed `Result` / `Option` values on malformed input instead of trapping.

## Using `rift-std`

All `std_*` modules are embedded lazily in the `rift` compiler, so `import std_json`, `import std_time`, or `import std_url` works out of the box with zero install.

To pin or override a specific version in a project (a package module shadows the built-in copy), add `rift-std` from a local checkout or Git repository:

```sh
rift pkg init
rift pkg add rift-std /path/to/rift/packages/rift-std
rift pkg audit
rift check .
```

Import each module by name, for example `import std_time` or `import std_url`.

| Module | Use |
| --- | --- |
| `std_json` | Typed JSON parsing and extraction (`parse`, `stringify`, `parse_object`, `parse_array`, `get_*`, `req_*`), dot-separated path lookup with array indices (`get_path`, `get_path_*`), and concise builders (`field`, `object`, `array`, `set`, `merge`). |
| `std_time` | O(1) Gregorian civil calendar conversion (`from_unix_ms`, `to_unix_ms`, `is_leap_year`, `days_in_month`, `weekday`), RFC 3339 parsing and formatting (`parse_rfc3339`, `format_rfc3339`, `format_rfc3339_ms`, `now_rfc3339`), RFC 9110 HTTP dates (`format_http_date`), and duration helpers (`ms_of_seconds`, `ms_of_minutes`, `ms_of_hours`, `ms_of_days`, `format_duration`). |
| `std_url` | RFC 3986 URL parsing, formatting, and relative reference resolution (`parse`, `format`, `effective_port`, `resolve`) with userinfo, IPv6 literals, port validation, and `x-www-form-urlencoded` query helpers (`parse_query`, `query_get`, `query_get_all`, `format_query`). |
| `std_path` | POSIX path manipulation (`is_abs`, `normalize`, `join`, `basename`, `dirname`, `extension`, `stem`, `with_extension`, `split_components`) and traversal-safe path joining (`safe_join`). |
| `std_cli` | Declarative CLI option and flag parsing (`parse_args`, `parse_program`) supporting `--flag`, `--no-flag`, `--opt val`, `--opt=val`, `-f`, `-o val`, `-oval`, combined short flags `-vf`, `--` end-of-options, typed accessors (`has_flag`, `get_text`, `get_text_or`, `get_int`, `get_all`, `positionals`), and `format_help`. |
| `std_regex` | Pure-Rift regular expression compilation, matching, searching, capture groups, splitting, and replacement without exponential backtracking. |
| `std_csv` | RFC 4180 CSV parsing and serialization with quoted fields, escaped quotes, embedded newlines, custom delimiters, and header-keyed row helpers. |
| `std_toml` | TOML configuration parsing into typed values with tables, arrays of tables, inline tables, strings, integers, floats, booleans, and nested lookup helpers. |

## Time and RFC 3339 (`std_time`)

```rift
import std_time

const ts = std_time.parse_rfc3339("2024-02-29T12:34:56.5+05:30")?
const utc = std_time.format_rfc3339_ms(ts)      // "2024-02-29T07:04:56.500Z"
const http = std_time.format_http_date(ts)      // "Thu, 29 Feb 2024 07:04:56 GMT"
const span = std_time.format_duration(std_time.ms_of_hours(2) + std_time.ms_of_minutes(15))
```

The UTC conversions support every signed 64-bit millisecond timestamp.
`to_unix_ms` returns an error for a date outside that range.
`unix_days` rounds down, so the last millisecond of 1969 is on day −1.
The `ms_of_*` functions require a result that fits in an `I64`.
`days_from_civil` counts days from 1970-01-01. Its range starts on June 7
of year −25252734927764585 and ends on July 27 of year 25252734927768524.
Use `days_in_month` to validate the day before you call it.
The complete `std_time` module passes `rift check --deny-open`.

## URLs and query strings (`std_url`)

```rift
import std_url

const base = std_url.parse("https://api.example.com/v1/items?page=1")?
const next = std_url.resolve(base, "../users?role=admin#list")?
const params = std_url.parse_query(match next.query { Some(q) => q None => "" })
const role = std_url.query_get(params, "role")  // Some("admin")
```

## Paths and safe joins (`std_path`)

```rift
import std_path

const clean = std_path.join("/var/log", "app/../nginx/access.log") // "/var/log/nginx/access.log"
const ext = std_path.extension("archive.tar.gz")                   // Some("gz")
const safe = std_path.safe_join("/srv/static", "assets/app.js")?   // "/srv/static/assets/app.js"
```

## CLI flag parsing (`std_cli`)

```rift
import std_cli

const spec = std_cli.CliSpec {
  name: "serve",
  summary: "Start the HTTP server",
  options: [
    std_cli.OptionSpec { name: "verbose", short: Some("v"), takes_value: false, help: "Verbose logging" },
    std_cli.OptionSpec { name: "port", short: Some("p"), takes_value: true, help: "Listen port" }
  ]
}
const parsed = std_cli.parse_program(spec)?
const port = match std_cli.get_int(parsed, "port")? { Some(p) => p None => 8080 }
```

## JSON extraction and builders (`std_json`)

```rift
import std_json

const doc = std_json.parse("{\"users\":[{\"name\":\"Ada\",\"score\":42}]}")?
const name = std_json.get_path_text(doc, "users.0.name")   // Some("Ada")
const payload = std_json.object([
  std_json.field("ok", Json.Bool(true)),
  std_json.field("user", Json.Text("Ada"))
])
const wire = std_json.stringify(payload)
```

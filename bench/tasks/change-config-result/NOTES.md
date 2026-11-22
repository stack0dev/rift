# change-config-result

Kind: change an interface with many callers. Domain: parsing a small configuration format. Difficulty: medium. Four files, 422 lines; `ConfigError` is thrown in 22 places and the five changed functions are called in about 15.

The change: functions that threw `ConfigError` at the first problem return a `Result` instead (`{ ok: true, value }` or `{ ok: false, issues }`), and the two that read many things (`parseConfig`, `readSettings`) report every problem, not only the first. `ConfigError` is removed. Codes and line numbers stay the same; the check compares codes, never message text.

What makes it more than mechanical:

- `parseConfig` must keep going after a bad line and must treat the line as absent. A bad or duplicate section header therefore leaves the previous section current, and the keys after it go there (and can produce `duplicate_key`). A key whose value was bad is not set, so a later line may set it without `duplicate_key`.
- `readSettings` has eight getters that each threw. They must all run, and each report at most one issue, in table order.
- `loadServerSettings` has an ordering rule: parse issues alone; otherwise override issues first, then setting issues, with good overrides still applied.
- The list parser inside `parseValue` calls the scalar parser per item and must stop at the first bad item (one issue per value).

The oracle wraps each call so that a thrown error prints "THREW" instead of stopping the run. The solution's getters record the issue and return a placeholder; any design that gives the same results is fine.

A language with exceptions as its normal error style still has to do this change as written: the point of the task is the result type and the collection of all issues.

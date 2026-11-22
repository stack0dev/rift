# change-session-milliseconds

Kind: change an interface with many callers. Domain: login session expiry. Difficulty: hard. Four files; times and durations are used in about 30 places.

The change: every time and duration goes from whole seconds to whole milliseconds. Three policy fields are renamed (`ttlSeconds` to `ttlMs` and so on). Policy text keeps its meaning and gains the unit `ms`. Printed text stays in whole seconds, rounded down.

Why it is hard: the values stay plain numbers, so the type checker finds only the three renamed fields. Everything else has to be found by reading:

- `CLOCK_SKEW = 5` in `sessions.ts` must become 5000.
- `UNIT_SECONDS` in `policy.ts` (and the default unit) must be scaled, and `ms` added. The pattern must still refuse `5sm`, `5msm`, `ms`.
- `DEFAULT_POLICY` values.
- `parsePolicy`: "ttl must be at least one second" is now `< 1000`. `ttl=999ms` must be refused and `ttl=1000ms renew=999ms` accepted.
- `describePolicy` must divide and round down.
- `formatDuration` takes milliseconds and rounds down to seconds before splitting.
- `cookieFor`: `Max-Age` stays in seconds, rounded down.
- `creationsPerHour` divides by 3600; must be 3600000.
- `main.ts` literals.

The oracle uses times that are not multiples of 1000, and checks each boundary one millisecond either side: the idle limit, the renew window, expiry plus the five seconds, the `within` of `expiringSoon`.

No clock is read anywhere; the caller passes the time in.

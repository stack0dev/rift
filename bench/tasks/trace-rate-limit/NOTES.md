# trace-rate-limit

Kind: find a fault from a failing run. Domain: rate limiting (token bucket). Difficulty: hard. 170 lines.

The fault: `refill` adds the whole tokens earned since the last request and then moves `lastRefill` to now. The part of a token earned in that time is thrown away at every request. Rule 2 says a part of a token is never lost while the bucket is not full. A client whose requests come at uneven gaps (a pair 250 ms apart at 2 tokens per second earns half a token, which is rounded down to none) slowly loses its allowance and is denied, although its average rate is within the limit. The error builds up over hundreds of requests; no single line is wrong by more than one token.

The program does not crash. The wrong output is visible in the summary and in the `denied` lines.

Why it is hard: the natural fix is to keep the tokens as a floating-point number. That passes `failing-input.txt` (the generator reports 0 wrong decisions for it there). It fails the hidden input, which has clients that poll at a steady interval and earn a sixth or a tenth of a token per poll: a whole token is due exactly at a poll, binary floating point is a hair short, and the request is denied (85 decisions differ). Rule 2 says the amounts can be worked out exactly; the reference solution counts the bucket in 60000ths of a token with whole numbers. A fix that keeps whole tokens and carries the remainder of the division forward is also exact, but must drop the remainder when the bucket is full (rule 3).

Whole-number sizes: the largest value is burst * 60000 plus elapsed ms * tokens per minute, far below 2^53 for these inputs (times up to a few million ms, rates up to 600).

Hidden input: 6,056 lines made by `_work/gen/ratelimit.mjs` with seed 41 and the polling clients switched on. The generator has its own exact model, and its output is identical to the reference solution's for both inputs. `failing-input.txt` is the same generator with seed 3 and no polling clients (1,516 lines).

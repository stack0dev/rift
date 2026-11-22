The rate limiter denies requests from clients that stay within their limit. `failing-input.txt` is a recorded stream that shows it:

    node --experimental-strip-types --no-warnings main.ts < failing-input.txt

In that stream the client `kiosk-07` has a limit of 120 tokens per minute and a burst of 5, and sends requests of cost 1 in pairs: two requests 250 ms apart, then a pause of 750 ms. That is exactly two tokens per second, which its limit allows, so none of its requests should be denied. The summary at the end of the output shows `kiosk-07 allowed 85 denied 77`. Other clients are affected in the same way. Find the fault and fix it so that every decision follows the rules at the top of `main.ts`, for this stream and for any other. Keep the input and output formats as they are.

In Rift: the file is `main.rift` and names are in lower_snake_case (`lastRefill` is `last_refill`). The program reads the stream from standard input; run it on the input with `rift run . < failing-input.txt`. `failing.trace` holds a recording of the run on that input; replay it with `rift run . --replay failing.trace`.

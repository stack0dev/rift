The session report stops with an error when it is run on the log in `failing-input.txt`:

    node --experimental-strip-types --no-warnings main.ts < failing-input.txt

The message is "session of u021 starting at 177383 has a negative length (-133)". A session cannot have a negative length, so the sessions were already built wrongly before the report was printed, and some sessions that do not trip the check are wrong as well. Find the cause and fix it so that the report follows the rules at the top of `main.ts` for this log and for any other log written the way that comment describes. Keep the output format as it is.

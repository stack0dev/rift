Last night's run of the ledger program crashed partway through its input. The run is recorded:

- In Rift, `failing.trace` holds the recorded run. Replay it with `rift run . --replay failing.trace`.
- In TypeScript, `failing-input.txt` holds the input. Run it with `node --experimental-strip-types ledger.ts < failing-input.txt`.

Find why it crashed and fix the program. A malformed event must be refused, not crash the program, and printed like other refused events (`refused: LINE`). An event is malformed when it has the wrong number of words for its kind, or when its amount is not a whole number of at least 1 written only with digits. Everything else the program does must stay the same.

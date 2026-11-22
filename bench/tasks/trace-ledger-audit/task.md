The ledger program stops with an audit failure when it is run on the commands in `failing-input.txt`:

    node --experimental-strip-types --no-warnings main.ts < failing-input.txt

The message is "audit failed for acct02: the journal gives 1791, the ledger carries 553". The audit is doing its job: by the time it runs, the ledger has already gone wrong somewhere earlier in the input. Find the fault and fix it, so that the program handles this input, and any other input, by the rules written at the top of `ledger.ts`. The audit must stay as strict as it is, and the output format described in `main.ts` must not change.

In Rift: the files are `ledger.rift` and `main.rift`, names are in lower_snake_case (`balanceOf` is `balance_of`), and a function that raises an error in TypeScript returns `Err`. The program reads the commands from standard input; run it on the input with `rift run . < failing-input.txt`. `failing.trace` holds a recording of the run on that input; replay it with `rift run . --replay failing.trace`.

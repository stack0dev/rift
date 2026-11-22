The meter program stops with an audit failure when it is run on the commands in `failing-input.txt`:

    node --experimental-strip-types --no-warnings main.ts < failing-input.txt

The message is "audit failed for M004: this program has 952, the utility's records have 6927". The utility's figure is right, so the program lost usage for this meter somewhere before the audit line. Find the fault and fix it so that the program follows the rules at the top of `meters.ts` for this input and for any other. Do not change what `audit` checks, and keep the output format described in `main.ts`.

In Rift: the files are `meters.rift` and `main.rift`, and names are in lower_snake_case (`lastCounter` is `last_counter`). The program reads standard input; run it on the input with `rift run . < failing-input.txt`. `failing.trace` holds a recording of the run on those commands; replay it with `rift run . --replay failing.trace`. A function that raises an error in TypeScript returns `Err`.

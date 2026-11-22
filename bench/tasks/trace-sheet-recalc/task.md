The sheet program stops with a fault when it replays the commands in `failing-input.txt`:

    node --experimental-strip-types --no-warnings main.ts < failing-input.txt

Its last line of output is "760: FAULT due carries 124 but its definition gives 260". The audit that reports this is correct: the cell has carried a wrong value since some earlier command. Find the fault and fix it so that every cell always has the value the rules at the top of `sheet.ts` give it, for this input and for any other. Do not change `recalculateAll` or make `define` call it, and keep the output format described in `main.ts`.

In Rift: the files are `sheet.rift` and `main.rift`, and names are in lower_snake_case (`recalculateAll` is `recalculate_all`). The program reads standard input; run it on the input with `rift run . < failing-input.txt`. `failing.trace` holds a recording of the run on that input; replay it with `rift run . --replay failing.trace`.

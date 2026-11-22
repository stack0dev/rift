The quota program stops with a fault when it replays the commands in `failing-input.txt`:

    node --experimental-strip-types --no-warnings main.ts < failing-input.txt

Its last line of output is "880: FAULT /vault/out carries 870 bytes but its files add up to 2286". The recount that reports this is correct: the figure the directory carries went wrong at some earlier command, and other output before line 880 is wrong as well. Find the fault and fix it so that the program follows the rules at the top of `tree.ts` for this input and for any other. Do not change `recount`, and keep the output format described in `main.ts`.

In Rift: the files are `tree.rift` and `main.rift`, and names are in lower_snake_case (`isBelow` is `is_below`). The program reads standard input; run it on the input with `rift run . < failing-input.txt`. `failing.trace` holds a recording of the run on that input; replay it with `rift run . --replay failing.trace`.

The share ledger stops with a fault when it replays the trades in `failing-input.txt`:

    node --experimental-strip-types --no-warnings main.ts < failing-input.txt

Its last line of output is "790: FAULT statement for CORE: broker has 126, holdings have 60". The broker's statement is right, so the program's holdings of CORE went wrong at some earlier line. Find the fault and fix it so that the program follows the rules at the top of `lots.ts` for this input and for any other. Keep the checks and the output format described in `main.ts` as they are.

In Rift: the files are `lots.rift` and `main.rift`, and names are in lower_snake_case (`sharesHeld` is `shares_held`). The program reads standard input; run it on the input with `rift run . < failing-input.txt`. `failing.trace` holds a recording of the run on that input; replay it with `rift run . --replay failing.trace`.

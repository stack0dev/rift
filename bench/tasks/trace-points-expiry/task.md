Members of the loyalty scheme are shown balances that are too high. Replay the events in `failing-input.txt`:

    node --experimental-strip-types --no-warnings main.ts < failing-input.txt

Line 875 of the output is "875: balance ellis 6310". By the rules of the scheme the balance of ellis on that day is 6270. The program does not stop or report anything; several later balance lines, some refund lines and the closing totals are wrong too, and in other runs redemptions were accepted that the member did not have the points for. Find the fault and fix it so that the program follows the rules at the top of `points.ts` for this input and for any other. Keep the output format described in `main.ts`.

In Rift: the files are `points.rift` and `main.rift`, and names are in lower_snake_case (`sortedTotals` is `sorted_totals`). The program reads standard input; run it on the input with `rift run . < failing-input.txt`. `failing.trace` holds a recording of the run on that input; replay it with `rift run . --replay failing.trace`.

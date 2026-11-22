The reconciliation report lists double payments that did not happen. Run it on the lines in `failing-input.txt`:

    node --experimental-strip-types --no-warnings main.ts < failing-input.txt

One of the exceptions it prints is `P-0010 double_payment 23250 2024-03-08/2`. The bank paid P-0010 once: line 2 of 2024-03-08 is the only bank line for that payment, and the feed delivered that line twice. The accounts team has found many such false double payments in this report, though most replayed lines are handled correctly, and the counts in the summary are off as a result. Find the fault and fix it so that the report follows the rules at the top of `reconcile.ts` for this input and for any other. Keep the report format described in `report.ts`.

In Rift: the files are `reconcile.rift`, `report.rift`, and `main.rift`, and names are in lower_snake_case (`renderReport` is `render_report`). The program reads standard input; run it on the input with `rift run . < failing-input.txt`. `failing.trace` holds a recording of the run on those lines; replay it with `rift run . --replay failing.trace`. A function that raises an error in TypeScript returns `Err`.

# trace-share-lots

Kind: find a fault from a failing run. Domain: share holdings by purchase lot. Difficulty: medium. 267 lines in two files.

The fault: `split` in `lots.ts` multiplies the shares only of lots bought before the day of the split (`lot.day < day`). Rule 5 says a split applies to every lot that exists when the split line is read, including lots bought earlier on the same day. A lot bought on the day of the split keeps its old share count.

In `failing-input.txt` (1,000 lines): line 180 buys 33 CORE on day 60 and line 182 splits CORE 3 for 1 on day 60. The holdings should be 126; the program has 60 (the older lots tripled, the new one not). Nothing shows until line 790, the next broker statement for CORE, where the program prints the FAULT line and exits with code 1. That is 608 lines after the split.

The fix removes the day test. Until the statement, sales of the affected symbol can also be refused wrongly or take cost from the wrong lots.

Hidden input: 4,000 lines from `_work/gen/lots.mjs`, seed 71, with 20 splits on a day the symbol was bought. The generator's own model predicts the same output as the reference solution for both inputs.

Language independence: a wrong boundary in a rule (a day comparison that excludes the same day). Lots are records of whole numbers in a list; every function returns a new value.

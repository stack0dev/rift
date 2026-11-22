Drivers and the car park operator have reported wrong parking fees.

- A driver who left exactly 15 minutes after entering was charged for one block. The first 15 minutes are free.
- A driver entered at 19:40 and left at 20:05, one block, and paid 0.50. The block started during the day rate and costs 1.50.
- A car entered at 08:00 on one day and left at 12:00 the next day. The first 24 hours reach the daily limit of 20.00 and the last four hours cost 12.00, so the fee is 32.00; the machine asked for 37.00.

The rules are in the comment at the top of `parking.ts`. Make `fee` follow them in every case; `cappedPeriods` in its result is the number of 24-hour periods whose blocks cost more than the limit before it was applied. Keep the exported names, their parameters and results, and the receipt text as they are. A sample runs with `node --experimental-strip-types --no-warnings main.ts`.

In Rift: the file is `parking.rift`, names are in lower_snake_case (`cappedPeriods` is `capped_periods`), and the sample runs with `rift run . --entry main.main`. The result of `fee` is a `FeeResult`: `Charged(Fee)` for a fee or `Refused(Reason)`.

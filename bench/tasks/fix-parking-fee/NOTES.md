# fix-parking-fee

Kind: fix a bug from a report. Domain: car park tariff. Difficulty: medium. 159 lines.

Faults in `fee` in `parking.ts`:

1. A stay of exactly 15 minutes is charged (`<` for `<=`, rule 3).
2. A block is charged at the rate in force when it ends, not when it starts (rule 6).
3. The daily limit is applied to the whole stay as (number of 24-hour periods) times 2000. Rule 7 gives each period its own limit. The two agree when every period is over the limit or the stay is one period; they differ when one period is over and another is under (08:00 to 12:00 next day: 3200 correct, 3700 from the starter). `cappedPeriods` is then also wrong.

The check prints 40 stays with fee, block count and capped periods, the rate at 8 times of day, block starts, and the operator summary. Cases beyond the report: validated tickets whose charging starts in another rate or another period, periods counted from entry and not from midnight, a week-long stay.

Language independence: boundaries and an accumulation that must be done per period. Times and money are whole numbers; division is done by subtracting the remainder, so no rounding function is involved.

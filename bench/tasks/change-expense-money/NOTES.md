# change-expense-money

Kind: change an interface with many callers. Domain: expense reports. Difficulty: medium. Five files; `amountCents` is used in about 20 places.

The change: an amount is no longer a bare number of cents but a `Money` value (cents and a currency code), and every total becomes a list with one entry per currency. `task.md` gives the new names and the exact report format.

What the type checker forces: every read and write of `amountCents`, `limitCents`, `overByCents`, the total functions' result types, the report.

What it does not force (the places a careless change misses):

- `findDuplicates` builds a text key from the fields. After the rename it still compiles with only the cents in the key; E2/E5 (EUR) and E6/E11 (USD) in the oracle data have the same cents, employee, date and category and must be two groups, not one.
- `findViolations` must skip an expense whose currency differs from the limit's. E8 is 64.00 USD against a 50.00 EUR limit and must not be reported.
- `topExpenses` must filter by currency before sorting.
- The amount parser must refuse a lower-case code, a four-letter code, two spaces, no space, and the code before the number.

The solution adds three helpers to `money.ts` that the task does not ask for by name (`parseMoney`, `sumByCurrency`, `formatTotals`); the oracle does not use them. The oracle uses only names that `task.md` gives or that already exist.

The check fails on the starter at the type check, because the oracle is written against the new interface. One line of `expected.txt` ends with a space ("JPY: ", a list with no entries).

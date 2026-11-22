# fix-recurring-dates

Kind: fix a bug from a report. Domain: calendar date arithmetic and recurrence. Difficulty: hard.

The program does its own calendar arithmetic and never asks the platform for a date, so it is exact everywhere.

Faults in `recurrence.ts`:

1. `walk` steps from the previous occurrence (`advance(nominal, rule)`), so once a monthly or yearly rule is clamped to a short month the smaller day number sticks (Jan 31, Feb 29, Mar 29, ...). Rule 3 says each occurrence is counted from the start date. The fix computes occurrence k from the start.
2. `occurrencesBetween` excludes the last day of the range (`< to` instead of `<= to`).
3. `isLeapYear` has no century rule, so 2100, 2200 and 2300 are treated as leap years. This shifts every day number and weekday from 2100-03-01 on, makes 2100-02-29 a valid date, and changes where the weekdays option moves dates.

Why it is hard: fault 1 needs a change of structure, not a changed operator, and the weekdays option, count and until must keep working with it (count and until apply to the date before the weekend move, rule 4; two occurrences moved onto the same Monday are listed once, rule 5). The starter already does those parts correctly, and a rewrite can break them.

The check prints leap years, month lengths, day numbers with weekday and round trip for 14 dates, `addDays` and `addMonths` samples, 38 rule-and-range listings, 13 `nextOccurrence` results, and whether 11 invalid inputs are refused.

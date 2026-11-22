Customers who set up recurring items have reported wrong dates.

- A rent reminder that repeats monthly from 2024-01-31 is due on 2024-02-29, which is right, but after that it is due on the 29th of every month (2024-03-29, 2024-04-29, and so on) instead of on the last day of the month.
- The list for March 2024 (from 2024-03-01 to 2024-03-31) leaves out an item that is due on 2024-03-31. An item due on the last day of any range is missing from that range.
- One customer with long-running contracts says that dates in the year 2100 and later are a day off, and that the weekday shown for them is wrong.

The rules are in the comment at the top of `recurrence.ts`. Make the functions in that file follow them for every valid rule and range. Keep the exported names and their parameters and results as they are. You can run a sample with `node --experimental-strip-types --no-warnings main.ts`.

In Rift: the file is `recurrence.rift`, names are in lower_snake_case (`occurrencesBetween` is `occurrences_between`), a function that raises an error in TypeScript returns `Err`, and the sample runs with `rift run . --entry main.main`.

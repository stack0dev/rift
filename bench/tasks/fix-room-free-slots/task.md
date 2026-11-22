The room booking screen shows wrong free time. Reports from the office staff:

- Room 2 has a block from 09:00 to 12:00 and a meeting from 09:30 to 10:00 inside it. The screen offers the room as free from 10:00, in the middle of the block.
- Room 5 has a gap of exactly 30 minutes between two meetings. Asking for free slots of at least 30 minutes does not list it.
- Room 7 closes at 18:00 and has an evening event from 19:00 to 21:00. The screen offers a free slot that runs until 19:00.

The rules are in the comment at the top of `availability.ts`. Make the functions in that file follow them in every case. Keep the exported names and their parameters and results as they are. You can run a sample with `node --experimental-strip-types --no-warnings main.ts`.

In Rift: the file is `availability.rift`, names are in lower_snake_case (`mergeBusy` is `merge_busy`), a function that raises an error in TypeScript returns `Err`, and the sample runs with `rift run . --entry main.main`.

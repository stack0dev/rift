# change-shift-times

Kind: change an interface with many callers. Domain: staff shift roster. Difficulty: easy. Three files; shift times are used in about 25 places.

The change: a time of day goes from `HH:MM` text to a number of minutes after midnight, in `Shift`, `Gap` and five function parameters. `toMinutes` is replaced by `parseTime` (which now refuses bad text) and `formatTime`. No output text changes.

What the type checker forces: `localeCompare` in the sort, `toMinutes(shift.end)`, comparisons of a time with a text parameter.

What it does not force: every place that puts a time into text. In TypeScript a number goes into a template string without complaint, so these compile and print `540` instead of `09:00`:

- `formatShift` (and through it `exportShifts`, which must still be readable by `parseShifts`)
- the day heading, the shift lines and the "no cover" lines of `renderRoster`
- the `day@time` keys of `sharedStarts`

The check prints all of these, includes times before 10:00 and minutes below 10 (so missing zero padding shows), and builds one shift by hand with start 5 and end 65.

In a language where a number cannot be put into text without a conversion, the compiler finds these places and the task is easier still.

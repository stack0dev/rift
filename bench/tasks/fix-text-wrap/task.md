The text formatter that wraps release notes and email bodies has three reported problems.

- Lines are broken one word too early. With a width of 10, "aaaa bbbbb cc" comes out as "aaaa" and "bbbbb cc", although "aaaa bbbbb" is exactly 10 characters and fits.
- When a paragraph contains a word longer than the width, such as a long link, the words before the link are printed after the link.
- With justification on, the last line of a paragraph is stretched to the full width when another paragraph follows it. Only the last paragraph is left alone.

The formatting rules are in the comment at the top of `wrap.ts`. Make the functions in that file follow them in every case. Keep the exported names and their parameters and results as they are. You can run a sample with `node --experimental-strip-types --no-warnings main.ts`.

In Rift: the file is `wrap.rift`, names are in lower_snake_case (`breakLines` is `break_lines`), a function that raises an error in TypeScript returns `Err`, and the sample runs with `rift run . --entry main.main`.

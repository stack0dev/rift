# fix-text-wrap

Kind: fix a bug from a report. Domain: text processing (word wrap and justification). Difficulty: medium.

Faults in `wrap.ts`:

1. `breakLines` tests "current + 1 + word < width", so a line that would be exactly `width` long is broken early (rule 2).
2. `breakLines` pushes the pieces of an over-long word before it pushes the line collected so far, so earlier words come out after the long word (rule 3).
3. `wrapText` decides "last line" by position in the whole text, so with `justify` the last line of every paragraph except the final one is padded (rule 5).

The check prints the wrapped lines between bars for 26 inputs (so trailing spaces show), counts lines longer than the width, prints `splitParagraphs`, `breakLines` and `justifyLine` results directly, and checks that three bad widths are refused. Cases beyond the report: a long word at the start, at the end, with a length that is a multiple of the width, two long words, a word of exactly the width, width 1, blank lines made of spaces and tabs, empty text.

Lengths are counted in characters; all test text is ASCII, so bytes and characters agree.

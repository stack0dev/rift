Players of the card game have reported wrong results at the showdown.

- A hand of ace, 2, 3, 4, 5 in mixed suits lost to a pair. It is a straight.
- With two pairs each, 4 4 9 9 K beat J J 3 3 A when the cards were dealt in that order. The jacks should win.
- Two players held the same five ranks in different suits. The pot was given to one of them; it should be shared.

The rules are in the comment at the top of `hands.ts`. Make the functions in that file follow them for every hand, in whatever order its cards are written. Keep the exported names, their parameters and their results as they are. A sample runs with `node --experimental-strip-types --no-warnings main.ts`.

In Rift: the file is `hands.rift`, names are in lower_snake_case (`evaluateText` is `evaluate_text`), and the sample runs with `rift run . --entry main.main`. A hand or a card that is not valid is `None`: `evaluate` and `evaluate_text` return `Option<HandValue>`, and `parse_card` returns `Option<Card>`.

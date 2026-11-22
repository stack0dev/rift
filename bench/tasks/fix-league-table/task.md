Clubs have complained about the league table.

- Riverside and Harbour both have 10 points. Riverside has scored 9 and conceded 4, Harbour has scored 11 and conceded 9. The table puts Harbour first; the league's rules put the better goal difference first.
- The result Ajax 2, Brava 0 was reported by mistake and corrected to Ajax 2, Brava 1. The table shows both teams with one match too many, and Ajax with three points too many.
- Three teams finished level on points, goal difference and goals scored. The table lists them in alphabetical order, although one of them beat both of the others.

The rules are in the comment at the top of `league.ts`. Make the functions in that file follow them in every case. Keep the exported names, their parameters and results, and the rendered text as they are. A sample runs with `node --experimental-strip-types --no-warnings main.ts`.

In Rift: the file is `league.rift`, names are in lower_snake_case (`countedResults` is `counted_results`), and the sample runs with `rift run . --entry main.main`.

# fix-league-table

Kind: fix a bug from a report. Domain: sports league standings. Difficulty: medium. 177 lines.

Faults in `league.ts`:

1. `compareOverall` compares goals scored before goal difference; rule 5 puts goal difference first.
2. `countedResults` keeps both results when a result is corrected; rule 2 says the later one replaces the earlier one for the same home and away team (the return match, with home and away swapped, is another match).
3. `orderGroup` builds the head-to-head table from every match in which at least one team belongs to the group. Rule 5d counts only matches where both do. With the outside matches included, the teams' head-to-head points equal their overall points, which are level by definition, so the rule never decides anything and names do.

The check prints 16 tables. The head-to-head scenarios are built so that the teams really are level on points, goal difference and goals scored, and so that alphabetical order gives the wrong answer.

Language independence: all three faults are wrong rules (an order of comparisons, a missing replace, a filter with "or" for "and") over plain records and whole numbers. The sorts use comparators that never return 0 for two different teams, so no property of a library sort matters.

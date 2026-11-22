# change-vote-ranking

Kind: change an interface with many callers. Domain: election counting. Difficulty: hard. 173 lines.

The change: a ballot goes from one choice to a ranking, and the count goes from one pass to rounds with eliminations. `Tally` loses `counts` and gains `rounds`. `task.md` gives the counting rules in full. The parts that are easy to get wrong:

- a majority is more than half of the votes counted in the round, so exhausted ballots lower the bar;
- every candidate tied for the fewest votes is eliminated together, and candidates with no votes go first;
- the order of the three ending conditions (no votes, a majority, everybody equal);
- a ballot counts for its highest candidate still in the count, skipping eliminated ones, and becomes exhausted when none is left;
- spoiled ballots (empty, unknown name, repeated name) are counted apart and never as exhausted;
- `margin` reads the last round; a lone remaining candidate's margin is its votes;
- the whole election is counted from all ballots, not from district results (in the oracle one candidate wins two districts and another wins overall).

The oracle prints every round of 22 small elections, five districts and the whole, the report text, and 11 what-if questions.

Language independence: ballots are records with a list of names; the change is an algorithm. Nothing depends on a library beyond lists and loops.

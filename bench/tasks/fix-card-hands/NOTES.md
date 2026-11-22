# fix-card-hands

Kind: fix a bug from a report. Domain: card game hand ranking. Difficulty: medium. 243 lines.

Faults in `hands.ts`:

1. `straightTop` does not know the straight A 2 3 4 5 (rule 2), so that hand is a high card, or a flush instead of a straight flush.
2. `groupsOf` orders the groups of equal ranks by how often they occur, but leaves groups that occur equally often in the order the cards were written. Rule 3 needs the higher rank first among them: the higher pair of two pairs, the kickers from the highest down. The result therefore depends on the order of the cards in the hand.
3. `showdown` gives each place to one player; equal hands must share a place, in alphabetical order (rule 5).

The check evaluates 50 hand texts (the same hands in several card orders, and invalid ones), compares 34 pairs both ways round, and runs 7 showdowns.

Language independence: a missing case, a missing second sort key, and a missing tie. The sorting in the starter is written out as insertion loops, so it behaves the same everywhere; cards are records of a number and a one-letter text.

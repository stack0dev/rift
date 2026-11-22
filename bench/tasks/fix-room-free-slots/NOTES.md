# fix-room-free-slots

Kind: fix a bug from a report. Domain: scheduling (room availability). Difficulty: easy.

Faults in `availability.ts`:

1. `mergeBusy` sets the merged end to the later interval's end instead of the larger of the two ends, so an interval inside another one shortens it. It also does not merge intervals that touch (rule 1).
2. `freeSlots` drops a gap of exactly `minLength` (uses "greater than").
3. `freeSlots` does not stop at closing time: a busy interval after closing produces a slot that ends after `closesAt`, and a busy interval that crosses closing time leaves the cursor past `closesAt`.

The report names the contained interval, the exact-length gap, and the slot past closing time. It does not name touching intervals; rule 1 does. The check also covers busy time before opening, a room busy all day, a day of 00:00 to 24:00, and that inputs are not changed (rule 5). Invalid inputs are checked only for being refused.

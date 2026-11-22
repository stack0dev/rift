# trace-sheet-recalc

Kind: find a fault from a failing run. Domain: spreadsheet recalculation. Difficulty: medium. 340 lines in two files.

The fault: after a definition, `refreshDependents` in `sheet.ts` works out the cells that depend on the changed cell in the order it discovers them, breadth first, each cell once. That is right when a dependent is reached by one route, or by routes of the same length. When a cell depends on the changed cell both directly and through a longer chain, it is worked out before the cells of the chain, with their old values, and is not worked out again.

In `failing-input.txt` (900 lines), lines 200 to 203 define `rate`, `net` (rate times c1), `tax` (net plus net) and `due` (rate plus tax). Line 204 sets `rate` to 7: `net` and `due` are worked out first, `due` with the old `tax`, then `tax`. `due` is stale from then on (every later change of `rate`, at lines 226 and 305, leaves it stale again). The first audit after that is at line 760, where the program prints the FAULT line and exits with code 1: 556 lines later.

The fix must order the affected cells so that each comes after every affected cell it names (the reference collects them all, then repeatedly works out those with no affected input left). Working out a cell again every time it is reached also gives right values; calling `recalculateAll` from `define` is ruled out by `task.md`.

Hidden input: 3,000 lines from `_work/gen/sheet.mjs`, seed 64. The generator keeps the correct sheet and the sheet the faulty program would carry; in the hidden input 322 definitions leave the faulty one newly stale. Its predicted output equals the reference solution's for both inputs. Values stay below 10^5 in size.

Language independence: the fault is the order of an algorithm, right on chains and trees and wrong on a shape with two routes of different length. Cells are records in a list, every step returns a new list, and no stale value is hidden by sharing or mutation.

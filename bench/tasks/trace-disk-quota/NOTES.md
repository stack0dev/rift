# trace-disk-quota

Kind: find a fault from a failing run. Domain: file tree with space quotas. Difficulty: hard. 400 lines in two files.

The fault: `isBelow` in `tree.ts` decides that a path is below a directory when it is longer and starts with the same characters. It does not require the next character to be "/". So `/vault/imgs` counts as below `/vault/img` (rule 6 says it is not). `remove` and `move` use `isBelow` to find what goes with a directory, and `move` uses it for the into-itself test:

- removing or moving `/vault/img` also removes or renames `/vault/imgs` and everything in it, while the space figures of the directories above are changed only by the size of `/vault/img`;
- a move to a destination such as `/a/b2` from `/a/b` is refused as `into_itself`.

It goes unnoticed unless two entries of one directory have names where one is the beginning of the other.

In `failing-input.txt` (1,100 lines): line 249 is `mv /vault/img /vault/out/v1`. The program also renames `/vault/imgs` to `/vault/out/v1s`, with its files, but adds only the 870 bytes of `/vault/img` to `/vault/out`. No `verify` runs until line 880, where the recount finds 2,286 bytes under `/vault/out` and the program prints the FAULT line and exits with code 1: 631 lines later.

The fix is one more condition in `isBelow`. Patching the space figures after a move, or the recount, does not bring the lost directory back and fails the hidden check.

Hidden input: 3,500 lines from `_work/gen/quota.mjs`, seed 83, with 89 commands that meet such a neighbour. The generator's model works out space by walking its own tree, with no carried figures, and predicts the same output as the reference solution for both inputs.

Language independence: the fault is a missing condition in a rule about text paths, written as a loop over characters. The tree is a list of records and every operation returns a new list; nothing is shared or changed in place.

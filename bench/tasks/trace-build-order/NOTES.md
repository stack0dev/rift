# trace-build-order

Kind: find a fault from a failing run. Domain: dependency graph (build order). Difficulty: medium. 219 lines in two files.

The fault: `BuildGraph.addDependency` refuses a dependency of a target on itself and a dependency that would close a cycle of two targets (B already needs A). It does not look further, so a dependency that closes a cycle through three or more targets is recorded. Rule 3 forbids every cycle. Nothing goes wrong until a plan reaches one of the targets on the cycle; then the planner finds the target it is already placing and throws.

In `failing-input.txt` (1,000 lines): lines 175 to 178 record test-42 needs crypto-43, crypto-43 needs cli-44, cli-44 needs net-45, and line 179 is `dep net-45 test-42`, which must be refused with `cycle`. No plan touches these targets until line 782, where a new target that needs test-42 is planned. The crash is 603 lines after the cause.

The fix is a reachability search in `addDependency` (the reference adds a private `reaches`). Catching the cycle in `plan` and printing an error there fails the hidden check: the `dep` line itself must print `refused cycle`, the dependency must not be recorded, and later plans, `users` lines and `remove` commands must behave as if it never was.

The planner in the starter detects the cycle itself and throws, instead of recursing without end, so that the failure is the same in every language.

Hidden input: 4,000 lines made by `_work/gen/build.mjs` with seed 37, with 67 dependencies that would close a cycle of three or more targets, some planted as chains and some arising by chance. The generator has its own model and its predicted output is identical to the reference solution's for both inputs.

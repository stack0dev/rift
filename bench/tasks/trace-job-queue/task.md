The job queue replay stops with an invariant failure when it is run on the commands in `failing-input.txt`:

    node --experimental-strip-types --no-warnings main.ts < failing-input.txt

The message is "worker w1 is recorded as working on j0110, but that job is done". The check that raises it is correct, and it runs only at a `stats` line, so the queue's records went wrong at some earlier command and stayed wrong. Find the fault and fix it so that the queue follows the rules at the top of `queue.ts` for this input and for any other. Do not weaken `checkInvariants`, and keep the output format described in `main.ts`.

In Rift: the files are `queue.rift` and `main.rift`, names are in lower_snake_case (`checkInvariants` is `check_invariants`), and a function that raises an error in TypeScript returns `Err`. The program reads standard input; run it on the input with `rift run . < failing-input.txt`. `failing.trace` holds a recording of the run on that input; replay it with `rift run . --replay failing.trace`.

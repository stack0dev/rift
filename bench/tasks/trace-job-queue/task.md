The job queue replay stops with an invariant failure when it is run on the commands in `failing-input.txt`:

    node --experimental-strip-types --no-warnings main.ts < failing-input.txt

The message is "worker w1 is recorded as working on j0110, but that job is done". The check that raises it is correct, and it runs only at a `stats` line, so the queue's records went wrong at some earlier command and stayed wrong. Find the fault and fix it so that the queue follows the rules at the top of `queue.ts` for this input and for any other. Do not weaken `checkInvariants`, and keep the output format described in `main.ts`.

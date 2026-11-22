# trace-job-queue

Kind: find a fault from a failing run. Domain: job queue with leases, retries and a dead list. Difficulty: hard. 410 lines in two files.

The fault: `leaseFor` in `queue.ts`, which `ack` and `fail` both use, returns the job's lease whenever the job has one. It does not check that the lease belongs to the worker that is reporting. Rule 3 says a report from any other worker is stale, including a worker that held the job earlier and lost it to a timeout while another worker holds it now. When that happens, the queue ends the other worker's lease, clears the reporting worker's record (which may be for a different job), and leaves the real holder recorded as working on a job it no longer has.

In `failing-input.txt` (1,100 lines): line 261 leases j0064 to w1, line 262 moves time by 30028 ms so the lease times out, line 266 leases j0064 to w5, and line 267 is `fail w1 j0064`, which must be refused as stale. The starter accepts it, counts a third failure and marks j0064 dead while w5 is still recorded on it. From there the starter's history differs from the correct one: w5 is "busy" for the rest of the run, other workers get other jobs. There is no `stats` line between 255 and 862, so the invariant check first runs 595 lines later, and the job named in the message (j0110) is not the job of the stale report. The lease lines of the input do not name jobs, so finding the cause needs the program's own output or added tracing.

The fix is one condition in `leaseFor`.

Hidden input: 4,500 lines made by `_work/gen/queue.mjs` with seed 91, with 36 stale reports on a job that another worker holds and 144 `stats` lines. The generator has its own model of the rules and its predicted output is identical to the reference solution's for both inputs.

All times are whole milliseconds passed in by `tick`; the program reads no clock.

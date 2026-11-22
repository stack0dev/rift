// A job queue with leases, retries and a dead list.
//
// Time is a number of milliseconds that starts at 0 and moves only when the
// queue is told to (`tick`). Nothing here reads a clock.
//
// A job is in exactly one state:
//
//   waiting    can be leased
//   delayed    failed, and waits for its retry time
//   leased     a worker is working on it
//   done       acknowledged by the worker that held it
//   dead       failed or timed out three times
//   cancelled  taken out before it was done
//
// Rules
//
//  1. A job id can be used once. A priority is a whole number from 0 to 9;
//     0 is the most urgent.
//  2. A worker holds at most one job. `lease` gives a free worker the waiting
//     job with the lowest priority number; among those, the one that has been
//     waiting longest; among those, the one enqueued first. The attempt number
//     reported with a lease is the number of failures so far plus one.
//  3. Only the worker that holds a job now may acknowledge it or report it
//     failed. An `ack` or a `fail` from any other worker is refused as stale.
//     This includes a worker that held the job earlier and lost it, whether or
//     not another worker holds the job in the meantime.
//  4. A failure is a `fail` from the holder, or a lease that has lasted
//     30000 ms or more when time moves. After a job's third failure it is dead.
//     Before that, a job that failed by `fail` is delayed for 1000 ms after its
//     first failure and 2000 ms after its second, and a job whose lease timed
//     out is waiting again at once.
//  5. When time moves, leases that timed out are handled first, oldest lease
//     first (among equals, the job enqueued first). Then every delayed job
//     whose retry time has come is waiting again; it counts as waiting since
//     its retry time, not since the tick.
//  6. `cancel` takes a waiting or delayed job out. `retry` puts a dead job back
//     in the waiting state with no failures. `drain` takes a worker off its
//     job: the job is waiting again, and this is not a failure.
//  7. A refused command changes nothing.
//
// `checkInvariants` verifies that the records agree with each other. A
// disagreement means the queue has a fault, and stops the program.

export type JobState = "waiting" | "delayed" | "leased" | "done" | "dead" | "cancelled";

export type Reason = "duplicate" | "busy" | "idle" | "unknown_job" | "stale" | "not_waiting" | "not_dead";

export interface Job {
  id: string;
  priority: number;
  sequence: number;
  state: JobState;
  failures: number;
  // When the job last became waiting. Meaningful in the waiting state.
  waitingSince: number;
  // When a delayed job becomes waiting. Meaningful in the delayed state.
  retryAt: number;
}

interface Lease {
  job: Job;
  worker: string;
  since: number;
}

export type Refusal = { ok: false; reason: Reason };
const refuse = (reason: Reason): Refusal => ({ ok: false, reason });

export const LEASE_MS = 30000;
export const MAX_FAILURES = 3;
export const FIRST_DELAY_MS = 1000;

export class InvariantError extends Error {}

export class JobQueue {
  private now = 0;
  private readonly jobs = new Map<string, Job>();
  private readonly leases = new Map<string, Lease>(); // by job id
  private readonly working = new Map<string, string>(); // worker -> job id

  enqueue(id: string, priority: number): { ok: true } | Refusal {
    if (this.jobs.has(id)) {
      return refuse("duplicate");
    }
    this.jobs.set(id, {
      id, priority, sequence: this.jobs.size, state: "waiting", failures: 0, waitingSince: this.now, retryAt: 0,
    });
    return { ok: true };
  }

  // The job a free worker gets, or undefined when nothing is waiting.
  private nextWaiting(): Job | undefined {
    let best: Job | undefined;
    for (const job of this.jobs.values()) {
      if (job.state !== "waiting") {
        continue;
      }
      if (best === undefined || job.priority < best.priority ||
          (job.priority === best.priority && job.waitingSince < best.waitingSince)) {
        best = job;
      }
    }
    return best;
  }

  lease(worker: string): { ok: true; job: Job | undefined; attempt: number } | Refusal {
    if (this.working.has(worker)) {
      return refuse("busy");
    }
    const job = this.nextWaiting();
    if (job === undefined) {
      return { ok: true, job: undefined, attempt: 0 };
    }
    job.state = "leased";
    this.leases.set(job.id, { job, worker, since: this.now });
    this.working.set(worker, job.id);
    return { ok: true, job, attempt: job.failures + 1 };
  }

  // The lease under which the worker may acknowledge or fail the job.
  private leaseFor(worker: string, jobId: string): Lease | Refusal {
    if (!this.jobs.has(jobId)) {
      return refuse("unknown_job");
    }
    const lease = this.leases.get(jobId);
    if (lease === undefined || lease.worker !== worker) {
      return refuse("stale");
    }
    return lease;
  }

  private endLease(lease: Lease, worker: string): void {
    this.leases.delete(lease.job.id);
    this.working.delete(worker);
  }

  ack(worker: string, jobId: string): { ok: true } | Refusal {
    const lease = this.leaseFor(worker, jobId);
    if ("ok" in lease) {
      return lease;
    }
    this.endLease(lease, worker);
    lease.job.state = "done";
    return { ok: true };
  }

  // Counts one failure. Returns true when the job is dead now.
  private countFailure(job: Job): boolean {
    job.failures += 1;
    if (job.failures >= MAX_FAILURES) {
      job.state = "dead";
      return true;
    }
    return false;
  }

  fail(worker: string, jobId: string): { ok: true; dead: boolean } | Refusal {
    const lease = this.leaseFor(worker, jobId);
    if ("ok" in lease) {
      return lease;
    }
    this.endLease(lease, worker);
    const job = lease.job;
    if (this.countFailure(job)) {
      return { ok: true, dead: true };
    }
    job.state = "delayed";
    job.retryAt = this.now + FIRST_DELAY_MS * 2 ** (job.failures - 1);
    return { ok: true, dead: false };
  }

  // Moves time forward. Returns the leases that timed out, in the order they
  // were handled, each with whether its job is dead now.
  tick(ms: number): Array<{ job: string; worker: string; dead: boolean }> {
    this.now += ms;
    const timedOut = [...this.leases.values()]
      .filter((lease) => this.now - lease.since >= LEASE_MS)
      .sort((a, b) => (a.since !== b.since ? a.since - b.since : a.job.sequence - b.job.sequence));
    const result: Array<{ job: string; worker: string; dead: boolean }> = [];
    for (const lease of timedOut) {
      this.endLease(lease, lease.worker);
      const dead = this.countFailure(lease.job);
      if (!dead) {
        lease.job.state = "waiting";
        lease.job.waitingSince = this.now;
      }
      result.push({ job: lease.job.id, worker: lease.worker, dead });
    }
    for (const job of this.jobs.values()) {
      if (job.state === "delayed" && job.retryAt <= this.now) {
        job.state = "waiting";
        job.waitingSince = job.retryAt;
      }
    }
    return result;
  }

  cancel(jobId: string): { ok: true } | Refusal {
    const job = this.jobs.get(jobId);
    if (job === undefined) {
      return refuse("unknown_job");
    }
    if (job.state !== "waiting" && job.state !== "delayed") {
      return refuse("not_waiting");
    }
    job.state = "cancelled";
    return { ok: true };
  }

  retry(jobId: string): { ok: true } | Refusal {
    const job = this.jobs.get(jobId);
    if (job === undefined) {
      return refuse("unknown_job");
    }
    if (job.state !== "dead") {
      return refuse("not_dead");
    }
    job.state = "waiting";
    job.failures = 0;
    job.waitingSince = this.now;
    return { ok: true };
  }

  // Takes the worker off its job. Returns the id of the job that is waiting again.
  drain(worker: string): { ok: true; job: string } | Refusal {
    const jobId = this.working.get(worker);
    const lease = jobId === undefined ? undefined : this.leases.get(jobId);
    if (jobId === undefined || lease === undefined) {
      return refuse("idle");
    }
    this.endLease(lease, worker);
    lease.job.state = "waiting";
    lease.job.waitingSince = this.now;
    return { ok: true, job: jobId };
  }

  counts(): Record<JobState, number> {
    const counts: Record<JobState, number> = { waiting: 0, delayed: 0, leased: 0, done: 0, dead: 0, cancelled: 0 };
    for (const job of this.jobs.values()) {
      counts[job.state] += 1;
    }
    return counts;
  }

  deadJobs(): string[] {
    return [...this.jobs.values()].filter((job) => job.state === "dead").map((job) => job.id).sort();
  }

  checkInvariants(): void {
    for (const [worker, jobId] of this.working) {
      const lease = this.leases.get(jobId);
      if (lease === undefined || lease.worker !== worker) {
        const state = this.jobs.get(jobId)?.state ?? "unknown";
        throw new InvariantError(`worker ${worker} is recorded as working on ${jobId}, but that job is ${state}` +
          (lease === undefined ? "" : ` and its lease belongs to ${lease.worker}`));
      }
    }
    for (const lease of this.leases.values()) {
      if (lease.job.state !== "leased") {
        throw new InvariantError(`job ${lease.job.id} has a lease but is ${lease.job.state}`);
      }
      if (this.working.get(lease.worker) !== lease.job.id) {
        throw new InvariantError(`job ${lease.job.id} is leased to ${lease.worker}, but that worker is not recorded as working on it`);
      }
    }
    const leased = this.counts().leased;
    if (leased !== this.leases.size) {
      throw new InvariantError(`${leased} jobs are in the leased state but there are ${this.leases.size} leases`);
    }
  }
}

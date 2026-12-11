export interface Job {
  id: string;
  intervalMin: number;
  offsetMin: number;
  durationMin: number;
  priority: number;
}

export interface RunSlot {
  minute: number;
  jobId: string;
  priority: number;
}

export interface Conflict {
  minute: number;
  jobA: string;
  jobB: string;
}

export type Res<T> = { ok: true; value: T } | { ok: false; error: string };

export function validateJob(j: Job): Res<null> {
  if (!j.id) return { ok: false, error: "empty job id" };
  if (!Number.isSafeInteger(j.intervalMin) || j.intervalMin < 1) {
    return { ok: false, error: "interval must be >= 1" };
  }
  if (!Number.isSafeInteger(j.offsetMin) || j.offsetMin < 0 || j.offsetMin >= j.intervalMin) {
    return { ok: false, error: "offset out of range" };
  }
  if (!Number.isSafeInteger(j.durationMin) || j.durationMin < 1 || j.durationMin > j.intervalMin) {
    return { ok: false, error: "duration out of range" };
  }
  if (!Number.isSafeInteger(j.priority) || j.priority < 0) {
    return { ok: false, error: "priority must be >= 0" };
  }
  return { ok: true, value: null };
}

export function nextRun(j: Job, fromMin: number): Res<number> {
  const v = validateJob(j);
  if (!v.ok) return v;
  if (!Number.isSafeInteger(fromMin) || fromMin < 0) {
    return { ok: false, error: "fromMin must be >= 0" };
  }
  if (fromMin <= j.offsetMin) return { ok: true, value: j.offsetMin };
  const delta = fromMin - j.offsetMin;
  const r = delta % j.intervalMin;
  const step = r === 0 ? 0 : j.intervalMin - r;
  const res = fromMin + step;
  if (!Number.isSafeInteger(res)) return { ok: false, error: "nextRun overflow" };
  return { ok: true, value: res };
}

function validateAll(jobs: Job[], startMin: number, endMin: number): Res<null> {
  if (!Number.isSafeInteger(startMin) || !Number.isSafeInteger(endMin) || startMin < 0 || endMin < startMin) {
    return { ok: false, error: "invalid window" };
  }
  const seen = new Set<string>();
  for (const j of jobs) {
    const v = validateJob(j);
    if (!v.ok) return v;
    if (seen.has(j.id)) return { ok: false, error: `duplicate job id: ${j.id}` };
    seen.add(j.id);
  }
  return { ok: true, value: null };
}

export function scheduleWindow(jobs: Job[], startMin: number, endMin: number): Res<RunSlot[]> {
  const v = validateAll(jobs, startMin, endMin);
  if (!v.ok) return v;
  const out: RunSlot[] = [];
  for (const j of jobs) {
    const first = nextRun(j, startMin);
    if (!first.ok) return first;
    let t = first.value;
    while (t < endMin) {
      out.push({ minute: t, jobId: j.id, priority: j.priority });
      if (j.intervalMin >= endMin - t) break;
      t += j.intervalMin;
    }
  }
  out.sort((a, b) => {
    if (a.minute !== b.minute) return a.minute - b.minute;
    if (a.priority !== b.priority) return b.priority - a.priority;
    return a.jobId < b.jobId ? -1 : a.jobId > b.jobId ? 1 : 0;
  });
  return { ok: true, value: out };
}

function isRunningAt(j: Job, m: number): boolean {
  if (m < j.offsetMin) return false;
  const phase = (m - j.offsetMin) % j.intervalMin;
  return phase < j.durationMin;
}

export function detectConflicts(jobs: Job[], startMin: number, endMin: number): Res<Conflict[]> {
  const v = validateAll(jobs, startMin, endMin);
  if (!v.ok) return v;
  const out: Conflict[] = [];
  for (let i = 0; i < jobs.length; i++) {
    for (let k = i + 1; k < jobs.length; k++) {
      const ja = jobs[i];
      const jb = jobs[k];
      for (let m = startMin; m < endMin; m++) {
        if (isRunningAt(ja, m) && isRunningAt(jb, m)) {
          const [jobA, jobB] = ja.id < jb.id ? [ja.id, jb.id] : [jb.id, ja.id];
          out.push({ minute: m, jobA, jobB });
          break;
        }
      }
    }
  }
  out.sort((a, b) => {
    if (a.minute !== b.minute) return a.minute - b.minute;
    if (a.jobA !== b.jobA) return a.jobA < b.jobA ? -1 : 1;
    return a.jobB < b.jobB ? -1 : a.jobB > b.jobB ? 1 : 0;
  });
  return { ok: true, value: out };
}

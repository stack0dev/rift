import { nextRun, scheduleWindow, detectConflicts, type Job } from "./scheduler.ts";

const j: Job = { id: "a", intervalMin: 10, offsetMin: 3, durationMin: 4, priority: 2 };
const f = (r: { ok: boolean; value?: number }) => (r.ok ? String(r.value) : "ERR");
console.log(`next=${f(nextRun(j, 13))},${f(nextRun(j, 14))},${f(nextRun(j, 0))}`);

const jobs: Job[] = [
  { id: "low", intervalMin: 10, offsetMin: 0, durationMin: 5, priority: 1 },
  { id: "high_b", intervalMin: 10, offsetMin: 0, durationMin: 2, priority: 9 },
  { id: "high_a", intervalMin: 10, offsetMin: 0, durationMin: 2, priority: 9 },
  { id: "adj", intervalMin: 10, offsetMin: 5, durationMin: 5, priority: 3 },
];
const win = scheduleWindow(jobs, 0, 20);
console.log(win.ok ? "win=" + win.value.map((s) => `${s.minute}:${s.jobId}`).join(",") : "win=ERR");
const conf = detectConflicts(jobs, 0, 20);
console.log(conf.ok ? "conf=" + conf.value.map((c) => `${c.minute}:${c.jobA}-${c.jobB}`).join(",") : "conf=ERR");
const dup: Job[] = [
  { id: "same", intervalMin: 5, offsetMin: 0, durationMin: 1, priority: 1 },
  { id: "same", intervalMin: 10, offsetMin: 0, durationMin: 1, priority: 2 },
];
console.log("dup=" + (scheduleWindow(dup, 0, 20).ok ? "OK" : "ERR"));

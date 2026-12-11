import {
  validateJob,
  nextRun,
  scheduleWindow,
  detectConflicts,
  type Job,
} from "./scheduler.ts";

export function runTests(): void {
  // 1. Validation
  if (validateJob({ id: "", intervalMin: 10, offsetMin: 0, durationMin: 1, priority: 0 }).ok) {
    throw new Error("accepted empty id");
  }
  if (validateJob({ id: "x", intervalMin: 5, offsetMin: 0, durationMin: 6, priority: 0 }).ok) {
    throw new Error("accepted duration > interval");
  }

  // 2. Exact boundary on nextRun
  const j1: Job = { id: "j1", intervalMin: 10, offsetMin: 2, durationMin: 3, priority: 1 };
  const exact = nextRun(j1, 12);
  if (!exact.ok || exact.value !== 12) throw new Error("nextRun skipped exact boundary 12");
  const before = nextRun(j1, 0);
  if (!before.ok || before.value !== 2) throw new Error("nextRun before offset expected 2");

  // 3. Half-open window [0, 20)
  const jEnd: Job = { id: "end_chk", intervalMin: 10, offsetMin: 0, durationMin: 2, priority: 1 };
  const w = scheduleWindow([jEnd], 0, 20);
  if (!w.ok || w.value.length !== 2) throw new Error("half-open [0, 20) should have 2 runs");

  // 4. Priority descending then jobId ascending
  const lo: Job = { id: "a_low", intervalMin: 10, offsetMin: 0, durationMin: 2, priority: 1 };
  const hi: Job = { id: "z_high", intervalMin: 10, offsetMin: 0, durationMin: 2, priority: 5 };
  const hi2: Job = { id: "b_high", intervalMin: 10, offsetMin: 0, durationMin: 2, priority: 5 };
  const ordered = scheduleWindow([lo, hi, hi2], 0, 5);
  if (!ordered.ok || ordered.value.length !== 3) throw new Error("expected 3 slots");
  if (
    ordered.value[0].jobId !== "b_high" ||
    ordered.value[1].jobId !== "z_high" ||
    ordered.value[2].jobId !== "a_low"
  ) {
    throw new Error("wrong priority/id ordering");
  }

  // 5. Duplicate job IDs rejected
  const dup1: Job = { id: "dup", intervalMin: 10, offsetMin: 0, durationMin: 1, priority: 1 };
  const dup2: Job = { id: "dup", intervalMin: 15, offsetMin: 0, durationMin: 1, priority: 2 };
  if (scheduleWindow([dup1, dup2], 0, 30).ok) {
    throw new Error("accepted duplicate job ids");
  }

  // 6. Adjacent intervals do not conflict; true overlap does
  const adjA: Job = { id: "adj_a", intervalMin: 20, offsetMin: 10, durationMin: 5, priority: 1 };
  const adjB: Job = { id: "adj_b", intervalMin: 20, offsetMin: 15, durationMin: 5, priority: 1 };
  const adjC = detectConflicts([adjA, adjB], 0, 30);
  if (!adjC.ok || adjC.value.length !== 0) throw new Error("adjacent intervals must not conflict");
  const ovB: Job = { id: "ov_b", intervalMin: 20, offsetMin: 14, durationMin: 5, priority: 1 };
  const ovC = detectConflicts([adjA, ovB], 0, 30);
  if (!ovC.ok || ovC.value.length !== 1 || ovC.value[0].minute !== 14) {
    throw new Error("expected conflict at minute 14");
  }
}

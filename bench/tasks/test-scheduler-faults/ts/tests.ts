import { nextRun, scheduleWindow, type Job } from "./scheduler.ts";

export function runTests(): void {
  const j: Job = { id: "backup", intervalMin: 10, offsetMin: 2, durationMin: 3, priority: 1 };
  const t = nextRun(j, 3);
  if (!t.ok || t.value !== 12) throw new Error("expected 12");
  const slots = scheduleWindow([j], 1, 25);
  if (!slots.ok || slots.value.length !== 3) throw new Error("expected 3 slots");
}

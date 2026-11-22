// The weekly roster and questions about cover.

import { DAYS, durationMinutes, formatShift, minutesByEmployee, needsBreak, toMinutes } from "./shifts.ts";
import type { Shift } from "./shifts.ts";

export interface Gap {
  start: string;
  end: string;
}

// The shifts of one day, by start time, then end time, then employee.
export function shiftsOn(shifts: Shift[], day: string): Shift[] {
  return shifts.filter((shift) => shift.day === day).sort((a, b) => {
    if (a.start !== b.start) {
      return a.start.localeCompare(b.start);
    }
    if (a.end !== b.end) {
      return a.end.localeCompare(b.end);
    }
    return a.employee.localeCompare(b.employee);
  });
}

// The employees at work on the day at the given time, in alphabetical order.
// A shift covers its start time but not its end time.
export function onDutyAt(shifts: Shift[], day: string, time: string): string[] {
  return shifts
    .filter((shift) => shift.day === day && shift.start <= time && time < shift.end)
    .map((shift) => shift.employee)
    .sort();
}

// The times between opening and closing on the day when nobody is at work.
export function coverGaps(shifts: Shift[], day: string, opens: string, closes: string): Gap[] {
  const gaps: Gap[] = [];
  let covered = opens;
  for (const shift of shiftsOn(shifts, day)) {
    if (shift.end <= covered) {
      continue;
    }
    if (shift.start >= closes) {
      break;
    }
    if (shift.start > covered) {
      gaps.push({ start: covered, end: shift.start });
    }
    covered = shift.end;
  }
  if (covered < closes) {
    gaps.push({ start: covered, end: closes });
  }
  return gaps;
}

// The earliest start and the latest end on the day, or undefined when the day
// has no shifts.
export function daySpan(shifts: Shift[], day: string): Gap | undefined {
  const today = shifts.filter((shift) => shift.day === day);
  if (today.length === 0) {
    return undefined;
  }
  let start = today[0].start;
  let end = today[0].end;
  for (const shift of today) {
    if (shift.start < start) {
      start = shift.start;
    }
    if (shift.end > end) {
      end = shift.end;
    }
  }
  return { start, end };
}

// Shifts that start at the same time on the same day, as "day@time" -> ids.
// Only times with two or more shifts are listed, in day order and then by time.
export function sharedStarts(shifts: Shift[]): Array<[string, string[]]> {
  const groups = new Map<string, string[]>();
  for (const day of DAYS) {
    for (const shift of shiftsOn(shifts, day)) {
      const key = `${shift.day}@${shift.start}`;
      const ids = groups.get(key);
      if (ids === undefined) {
        groups.set(key, [shift.id]);
      } else {
        ids.push(shift.id);
      }
    }
  }
  return [...groups.entries()].filter(([, ids]) => ids.length > 1);
}

function formatHours(minutes: number): string {
  return `${Math.floor(minutes / 60)}h${String(minutes % 60).padStart(2, "0")}`;
}

export function renderRoster(shifts: Shift[], opens: string, closes: string): string {
  const out: string[] = [];
  for (const day of DAYS) {
    const today = shiftsOn(shifts, day);
    if (today.length === 0) {
      continue;
    }
    const span = daySpan(shifts, day);
    out.push(`${day} (${span?.start} to ${span?.end})`);
    for (const shift of today) {
      const flag = needsBreak(shift) ? " +break" : "";
      out.push(`  ${shift.start}-${shift.end} ${shift.employee} (${shift.role}) ${formatHours(durationMinutes(shift))}${flag}`);
    }
    for (const gap of coverGaps(shifts, day, opens, closes)) {
      out.push(`  no cover ${gap.start}-${gap.end} (${toMinutes(gap.end) - toMinutes(gap.start)} min)`);
    }
  }
  out.push("hours");
  for (const [employee, minutes] of minutesByEmployee(shifts)) {
    out.push(`  ${employee} ${formatHours(minutes)}`);
  }
  return out.join("\n");
}

// The shifts as lines that parseShifts reads back, in day order and then as
// shiftsOn orders them.
export function exportShifts(shifts: Shift[]): string {
  const lines: string[] = [];
  for (const day of DAYS) {
    for (const shift of shiftsOn(shifts, day)) {
      lines.push(formatShift(shift));
    }
  }
  return lines.join("\n");
}

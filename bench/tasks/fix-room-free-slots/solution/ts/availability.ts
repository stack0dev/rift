// Free time in a meeting room for one day.
//
// A time is a number of minutes after midnight (0 to 1440). An interval covers
// start up to but not including end, and always has start < end.
//
// Rules
//
// 1. mergeBusy returns the busy time as intervals sorted by start, where no two
//    intervals overlap or touch. Two intervals that overlap, or where one ends
//    exactly when the other starts, become one interval. An interval that lies
//    inside another one changes nothing.
// 2. freeSlots returns the gaps in the busy time between opensAt and closesAt,
//    sorted by start. Busy time outside opening hours is ignored, and a busy
//    interval that crosses opening or closing time counts only for the part inside.
//    No free slot starts before opensAt or ends after closesAt.
// 3. A gap is returned only if it is at least minLength minutes long. A gap of
//    exactly minLength minutes is returned.
// 4. firstFit returns the earliest start time at which a meeting of the given length
//    fits in a free slot, or undefined when none fits.
// 5. The input is not changed by any function.

export interface Interval {
  start: number;
  end: number;
}

export interface Room {
  name: string;
  opensAt: number;
  closesAt: number;
  busy: Interval[];
}

export class AvailabilityError extends Error {}

function checkInterval(interval: Interval): void {
  if (!Number.isInteger(interval.start) || !Number.isInteger(interval.end)) {
    throw new AvailabilityError("times must be whole minutes");
  }
  if (interval.start < 0 || interval.end > 1440) {
    throw new AvailabilityError("times must be within one day");
  }
  if (interval.start >= interval.end) {
    throw new AvailabilityError("an interval must start before it ends");
  }
}

export function mergeBusy(intervals: Interval[]): Interval[] {
  intervals.forEach(checkInterval);
  const sorted = [...intervals].sort((a, b) => a.start - b.start);
  const merged: Interval[] = [];
  for (const current of sorted) {
    const last = merged[merged.length - 1];
    if (last !== undefined && current.start <= last.end) {
      last.end = Math.max(last.end, current.end);
    } else {
      merged.push({ start: current.start, end: current.end });
    }
  }
  return merged;
}

export function freeSlots(room: Room, minLength: number): Interval[] {
  if (room.opensAt >= room.closesAt) {
    throw new AvailabilityError("a room must open before it closes");
  }
  if (!Number.isInteger(minLength) || minLength < 1) {
    throw new AvailabilityError("the minimum length must be at least one minute");
  }
  const busy = mergeBusy(room.busy);
  const slots: Interval[] = [];
  let cursor = room.opensAt;
  for (const interval of busy) {
    if (interval.end <= room.opensAt) {
      continue;
    }
    if (interval.start >= room.closesAt) {
      break;
    }
    if (interval.start - cursor >= minLength) {
      slots.push({ start: cursor, end: interval.start });
    }
    cursor = Math.max(cursor, interval.end);
  }
  if (room.closesAt - cursor >= minLength) {
    slots.push({ start: cursor, end: room.closesAt });
  }
  return slots;
}

export function firstFit(room: Room, length: number): number | undefined {
  const slots = freeSlots(room, length);
  return slots.length > 0 ? slots[0].start : undefined;
}

export function totalFreeMinutes(room: Room): number {
  return freeSlots(room, 1).reduce((sum, slot) => sum + (slot.end - slot.start), 0);
}

export function formatTime(minutes: number): string {
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return `${String(hours).padStart(2, "0")}:${String(rest).padStart(2, "0")}`;
}

export function formatIntervals(intervals: Interval[]): string {
  if (intervals.length === 0) {
    return "none";
  }
  return intervals.map((i) => `${formatTime(i.start)}-${formatTime(i.end)}`).join(" ");
}

// Parses "09:00-10:30 13:00-14:00" into intervals.
export function parseIntervals(text: string): Interval[] {
  const result: Interval[] = [];
  for (const part of text.split(" ")) {
    if (part === "") {
      continue;
    }
    const match = /^(\d{2}):(\d{2})-(\d{2}):(\d{2})$/.exec(part);
    if (match === null) {
      throw new AvailabilityError(`cannot read interval "${part}"`);
    }
    const start = Number(match[1]) * 60 + Number(match[2]);
    const end = Number(match[3]) * 60 + Number(match[4]);
    result.push({ start, end });
  }
  return result;
}

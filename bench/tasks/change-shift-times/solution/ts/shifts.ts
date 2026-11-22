// Work shifts for one week.
//
// A shift line reads:
//
//   <id> <employee> <day> <start>-<end> <role>
//
// for example  S1 ana mon 09:00-17:30 cashier
//
// Days are mon, tue, wed, thu, fri, sat, sun. Times are written HH:MM in the
// 24-hour clock, always with two digits each, and a shift ends later on the
// same day than it starts. In a Shift a time is held as the number of minutes
// after midnight.

export interface Shift {
  id: string;
  employee: string;
  day: string;
  start: number; // minutes after midnight
  end: number; // minutes after midnight
  role: string;
}

export class ShiftError extends Error {}

export const DAYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

const TIME_PATTERN = /^([01]\d|2[0-3]):[0-5]\d$/;

export function isValidTime(text: string): boolean {
  return TIME_PATTERN.test(text);
}

// "09:30" -> 570
export function parseTime(text: string): number {
  if (!isValidTime(text)) {
    throw new ShiftError(`cannot read time "${text}"`);
  }
  return Number(text.slice(0, 2)) * 60 + Number(text.slice(3, 5));
}

// 570 -> "09:30"
export function formatTime(minutes: number): string {
  const hours = String(Math.floor(minutes / 60)).padStart(2, "0");
  const rest = String(minutes % 60).padStart(2, "0");
  return `${hours}:${rest}`;
}

export function parseShift(line: string): Shift {
  const words = line.trim().split(/\s+/);
  if (words.length !== 5) {
    throw new ShiftError(`expected 5 fields in "${line}"`);
  }
  const [id, employee, day, times, role] = words;
  if (!DAYS.includes(day)) {
    throw new ShiftError(`unknown day "${day}"`);
  }
  const parts = times.split("-");
  if (parts.length !== 2 || !isValidTime(parts[0]) || !isValidTime(parts[1])) {
    throw new ShiftError(`cannot read times "${times}"`);
  }
  const start = parseTime(parts[0]);
  const end = parseTime(parts[1]);
  if (start >= end) {
    throw new ShiftError(`shift ${id} must end after it starts`);
  }
  return { id, employee, day, start, end, role };
}

export function parseShifts(text: string): Shift[] {
  return text.split("\n").filter((line) => line.trim() !== "").map(parseShift);
}

export function formatShift(shift: Shift): string {
  return `${shift.id} ${shift.employee} ${shift.day} ${formatTime(shift.start)}-${formatTime(shift.end)} ${shift.role}`;
}

export function durationMinutes(shift: Shift): number {
  return shift.end - shift.start;
}

// Two shifts overlap when they are on the same day and share some time. A shift
// that starts exactly when another ends does not overlap it.
export function overlaps(a: Shift, b: Shift): boolean {
  return a.day === b.day && a.start < b.end && b.start < a.end;
}

// Pairs of shifts of the same employee that overlap, each pair once, in list order.
export function findConflicts(shifts: Shift[]): Array<[string, string]> {
  const conflicts: Array<[string, string]> = [];
  for (let i = 0; i < shifts.length; i++) {
    for (let j = i + 1; j < shifts.length; j++) {
      if (shifts[i].employee === shifts[j].employee && overlaps(shifts[i], shifts[j])) {
        conflicts.push([shifts[i].id, shifts[j].id]);
      }
    }
  }
  return conflicts;
}

// Minutes worked per employee, employees in alphabetical order.
export function minutesByEmployee(shifts: Shift[]): Map<string, number> {
  const totals = new Map<string, number>();
  for (const shift of shifts) {
    totals.set(shift.employee, (totals.get(shift.employee) ?? 0) + durationMinutes(shift));
  }
  return new Map([...totals.entries()].sort((a, b) => (a[0] < b[0] ? -1 : 1)));
}

// Minutes of the shift that fall at or after the evening start.
export function eveningMinutes(shift: Shift, eveningStart: number): number {
  if (shift.end <= eveningStart) {
    return 0;
  }
  return shift.end - Math.max(shift.start, eveningStart);
}

// A shift of more than six hours must include a break.
export function needsBreak(shift: Shift): boolean {
  return durationMinutes(shift) > 360;
}

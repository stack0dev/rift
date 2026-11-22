// Dates of a recurring item (a payment, a reminder) inside a date range.
//
// Dates are calendar dates in the Gregorian calendar, with no time of day and no
// time zone. Years 1970 to 2399 are supported.
//
// Rules
//
//  1. A year is a leap year when it is divisible by 4, except that a year
//     divisible by 100 is a leap year only when it is also divisible by 400.
//  2. A rule has a start date, a frequency (daily, weekly, monthly, yearly) and an
//     interval n (1 or more). Occurrence number 0 is the start date. Occurrence
//     number k is the start date plus k*n days, k*n weeks, k*n months or k*n years.
//  3. Adding months or years keeps the day of the month of the START date. When
//     the target month is shorter, the occurrence is the last day of that month.
//     A short month does not change later occurrences: a rule that starts on
//     January 31 gives February 28 (or 29) and then March 31.
//  4. A rule may have a count or an until date, not both. With count c, only
//     occurrences 0 to c-1 exist. With an until date, only occurrences on or
//     before that date exist. Both are applied before rule 5.
//  5. With the weekdays option, an occurrence that falls on a Saturday or a Sunday
//     is moved to the Monday after it. Moving one occurrence does not change any
//     other. If two occurrences end on the same date, that date is listed once.
//  6. occurrencesBetween returns the dates, after rule 5, that are on or after
//     `from` and on or before `to`, in order. Both ends of the range are included.
//  7. nextOccurrence returns the first date, after rule 5, that is strictly after
//     the given date, or undefined when there is none.
//
// Rule text, as read by parseRule:
//
//   <frequency> from <date> [every <n>] [count <n> | until <date>] [weekdays]
//
// for example "monthly from 2024-01-31 every 2 until 2025-06-30 weekdays".

export interface CalendarDate {
  year: number;
  month: number; // 1 to 12
  day: number; // 1 to 31
}

export type Frequency = "daily" | "weekly" | "monthly" | "yearly";

export interface RecurrenceRule {
  start: CalendarDate;
  frequency: Frequency;
  interval: number;
  count?: number;
  until?: CalendarDate;
  weekdays: boolean;
}

export class DateError extends Error {}

const MIN_YEAR = 1970;
const MAX_YEAR = 2399;
const DAYS_IN_MONTH = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

export function isLeapYear(year: number): boolean {
  return year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
}

export function daysInMonth(year: number, month: number): number {
  if (month === 2 && isLeapYear(year)) {
    return 29;
  }
  return DAYS_IN_MONTH[month - 1];
}

export function isValidDate(date: CalendarDate): boolean {
  const { year, month, day } = date;
  if (!Number.isInteger(year) || !Number.isInteger(month) || !Number.isInteger(day)) {
    return false;
  }
  if (year < MIN_YEAR || year > MAX_YEAR || month < 1 || month > 12) {
    return false;
  }
  return day >= 1 && day <= daysInMonth(year, month);
}

export function parseDate(text: string): CalendarDate {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(text);
  if (match === null) {
    throw new DateError(`cannot read date "${text}"`);
  }
  const date = { year: Number(match[1]), month: Number(match[2]), day: Number(match[3]) };
  if (!isValidDate(date)) {
    throw new DateError(`no such date "${text}"`);
  }
  return date;
}

export function formatDate(date: CalendarDate): string {
  const month = String(date.month).padStart(2, "0");
  const day = String(date.day).padStart(2, "0");
  return `${date.year}-${month}-${day}`;
}

export function compareDates(a: CalendarDate, b: CalendarDate): number {
  if (a.year !== b.year) {
    return a.year - b.year;
  }
  if (a.month !== b.month) {
    return a.month - b.month;
  }
  return a.day - b.day;
}

// Number of days from 1970-01-01 to the date. 1970-01-01 is day 0.
export function toDayNumber(date: CalendarDate): number {
  let days = 0;
  for (let year = MIN_YEAR; year < date.year; year++) {
    days += isLeapYear(year) ? 366 : 365;
  }
  for (let month = 1; month < date.month; month++) {
    days += daysInMonth(date.year, month);
  }
  return days + date.day - 1;
}

export function fromDayNumber(dayNumber: number): CalendarDate {
  let rest = dayNumber;
  let year = MIN_YEAR;
  while (rest >= (isLeapYear(year) ? 366 : 365)) {
    rest -= isLeapYear(year) ? 366 : 365;
    year += 1;
  }
  let month = 1;
  while (rest >= daysInMonth(year, month)) {
    rest -= daysInMonth(year, month);
    month += 1;
  }
  return { year, month, day: rest + 1 };
}

// 0 is Monday, 6 is Sunday. 1970-01-01 was a Thursday.
export function weekday(date: CalendarDate): number {
  return (toDayNumber(date) + 3) % 7;
}

export function addDays(date: CalendarDate, days: number): CalendarDate {
  return fromDayNumber(toDayNumber(date) + days);
}

export function addMonths(date: CalendarDate, months: number): CalendarDate {
  const index = date.year * 12 + (date.month - 1) + months;
  const year = Math.floor(index / 12);
  const month = (index % 12) + 1;
  const day = Math.min(date.day, daysInMonth(year, month));
  return { year, month, day };
}

function moveOffWeekend(date: CalendarDate): CalendarDate {
  const day = weekday(date);
  if (day === 5) {
    return addDays(date, 2);
  }
  if (day === 6) {
    return addDays(date, 1);
  }
  return date;
}

// Occurrence number k, always counted from the start date (rule 3).
function nthOccurrence(rule: RecurrenceRule, k: number): CalendarDate {
  switch (rule.frequency) {
    case "daily":
      return addDays(rule.start, k * rule.interval);
    case "weekly":
      return addDays(rule.start, k * rule.interval * 7);
    case "monthly":
      return addMonths(rule.start, k * rule.interval);
    case "yearly":
      return addMonths(rule.start, k * rule.interval * 12);
  }
}

function checkRule(rule: RecurrenceRule): void {
  if (!isValidDate(rule.start)) {
    throw new DateError("bad start date");
  }
  if (!Number.isInteger(rule.interval) || rule.interval < 1) {
    throw new DateError("interval must be 1 or more");
  }
  if (rule.count !== undefined && rule.until !== undefined) {
    throw new DateError("a rule cannot have both count and until");
  }
  if (rule.count !== undefined && (!Number.isInteger(rule.count) || rule.count < 0)) {
    throw new DateError("count must be 0 or more");
  }
  if (rule.until !== undefined && !isValidDate(rule.until)) {
    throw new DateError("bad until date");
  }
}

// Calls visit with each occurrence (after rule 5) in order until visit returns
// false or the rule has no more occurrences on or before `limit`.
function walk(rule: RecurrenceRule, limit: CalendarDate, visit: (date: CalendarDate) => boolean): void {
  checkRule(rule);
  let nominal = rule.start;
  let produced = 0;
  let previous: CalendarDate | undefined;
  while (compareDates(nominal, limit) <= 0 && nominal.year <= MAX_YEAR) {
    if (rule.count !== undefined && produced >= rule.count) {
      return;
    }
    if (rule.until !== undefined && compareDates(nominal, rule.until) > 0) {
      return;
    }
    const actual = rule.weekdays ? moveOffWeekend(nominal) : nominal;
    if (previous === undefined || compareDates(actual, previous) !== 0) {
      if (!visit(actual)) {
        return;
      }
    }
    previous = actual;
    produced += 1;
    nominal = nthOccurrence(rule, produced);
  }
}

export function occurrencesBetween(rule: RecurrenceRule, from: CalendarDate, to: CalendarDate): CalendarDate[] {
  if (!isValidDate(from) || !isValidDate(to)) {
    throw new DateError("bad range");
  }
  const result: CalendarDate[] = [];
  walk(rule, to, (date) => {
    if (compareDates(date, from) >= 0 && compareDates(date, to) <= 0) {
      result.push(date);
    }
    return true;
  });
  return result;
}

export function nextOccurrence(rule: RecurrenceRule, after: CalendarDate): CalendarDate | undefined {
  if (!isValidDate(after)) {
    throw new DateError("bad date");
  }
  let found: CalendarDate | undefined;
  walk(rule, { year: MAX_YEAR, month: 12, day: 31 }, (date) => {
    if (compareDates(date, after) > 0) {
      found = date;
      return false;
    }
    return true;
  });
  return found;
}

export function parseRule(text: string): RecurrenceRule {
  const words = text.split(" ").filter((word) => word !== "");
  const frequency = words[0];
  if (frequency !== "daily" && frequency !== "weekly" && frequency !== "monthly" && frequency !== "yearly") {
    throw new DateError(`unknown frequency "${frequency}"`);
  }
  if (words[1] !== "from" || words[2] === undefined) {
    throw new DateError("expected: from <date>");
  }
  const rule: RecurrenceRule = { start: parseDate(words[2]), frequency, interval: 1, weekdays: false };
  let i = 3;
  while (i < words.length) {
    const word = words[i];
    const value = words[i + 1];
    if (word === "weekdays") {
      rule.weekdays = true;
      i += 1;
    } else if (word === "every" && value !== undefined && /^\d+$/.test(value)) {
      rule.interval = Number(value);
      i += 2;
    } else if (word === "count" && value !== undefined && /^\d+$/.test(value)) {
      rule.count = Number(value);
      i += 2;
    } else if (word === "until" && value !== undefined) {
      rule.until = parseDate(value);
      i += 2;
    } else {
      throw new DateError(`cannot read "${word}"`);
    }
  }
  checkRule(rule);
  return rule;
}

import {
  parseRule, parseDate, formatDate, occurrencesBetween, nextOccurrence, isLeapYear, daysInMonth,
  toDayNumber, fromDayNumber, weekday, addMonths, addDays,
} from "./recurrence.ts";

const DAY_NAMES = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

console.log("== calendar");
console.log([1970, 1972, 1999, 2000, 2023, 2024, 2100, 2104, 2200, 2300, 2396, 2399]
  .map((year) => `${year}:${isLeapYear(year) ? "leap" : "common"}`).join(" "));
console.log([[2024, 2], [2023, 2], [2100, 2], [2000, 2], [2024, 4], [2024, 12]]
  .map(([year, month]) => `${year}-${month}:${daysInMonth(year, month)}`).join(" "));
for (const text of ["1970-01-01", "1970-12-31", "1972-02-29", "2000-02-29", "2000-03-01", "2024-02-29", "2024-11-21",
  "2099-12-31", "2100-02-28", "2100-03-01", "2100-12-31", "2101-01-01", "2200-03-01", "2399-12-31"]) {
  const date = parseDate(text);
  const number = toDayNumber(date);
  console.log(`${text} day ${number} ${DAY_NAMES[weekday(date)]} back ${formatDate(fromDayNumber(number))}`);
}
console.log(formatDate(addDays(parseDate("2100-02-28"), 1)), formatDate(addDays(parseDate("2000-02-28"), 1)),
  formatDate(addDays(parseDate("2024-12-31"), 1)), formatDate(addDays(parseDate("2024-03-01"), -1)));
console.log(formatDate(addMonths(parseDate("2024-01-31"), 1)), formatDate(addMonths(parseDate("2024-01-31"), 13)),
  formatDate(addMonths(parseDate("2024-11-30"), 3)), formatDate(addMonths(parseDate("2024-12-15"), 1)),
  formatDate(addMonths(parseDate("2096-02-29"), 48)), formatDate(addMonths(parseDate("2024-05-31"), 0)));

console.log("== occurrences");
const ranges: Array<[string, string, string]> = [
  ["monthly from 2024-01-31", "2024-01-01", "2024-12-31"],
  ["monthly from 2024-01-31", "2024-03-01", "2024-03-31"],
  ["monthly from 2024-01-31", "2024-03-31", "2024-03-31"],
  ["monthly from 2024-01-31", "2024-04-01", "2024-04-29"],
  ["monthly from 2023-01-31", "2023-01-01", "2023-07-01"],
  ["monthly from 2023-08-30 every 3", "2023-01-01", "2025-03-01"],
  ["monthly from 2024-01-29 every 1", "2024-12-01", "2025-04-30"],
  ["monthly from 2024-01-15", "2024-01-15", "2024-04-15"],
  ["monthly from 2024-01-15", "2024-01-16", "2024-04-14"],
  ["monthly from 2024-03-31 count 4", "2024-01-01", "2025-12-31"],
  ["monthly from 2024-03-31 until 2024-06-30", "2024-01-01", "2025-12-31"],
  ["monthly from 2024-03-31 until 2024-06-29", "2024-01-01", "2025-12-31"],
  ["monthly from 2024-10-31 every 2", "2024-10-01", "2025-10-31"],
  ["yearly from 2024-02-29", "2024-01-01", "2032-12-31"],
  ["yearly from 2096-02-29 every 4", "2096-01-01", "2112-12-31"],
  ["yearly from 2020-12-31 count 3", "2021-12-31", "2030-01-01"],
  ["daily from 2024-02-26 every 2", "2024-02-26", "2024-03-05"],
  ["daily from 2100-02-25", "2100-02-27", "2100-03-02"],
  ["daily from 2024-03-01 count 0", "2024-01-01", "2024-12-31"],
  ["daily from 2024-03-01 count 1", "2024-03-01", "2024-03-01"],
  ["weekly from 2024-01-01", "2024-01-29", "2024-02-26"],
  ["weekly from 2024-01-01 every 2 until 2024-02-12", "2024-01-01", "2024-12-31"],
  ["weekly from 2099-12-28", "2100-02-15", "2100-03-15"],
  ["daily from 2024-03-01 weekdays", "2024-03-01", "2024-03-12"],
  ["daily from 2024-03-01 weekdays count 2", "2024-03-01", "2024-03-12"],
  ["daily from 2024-03-02 weekdays count 2", "2024-03-01", "2024-03-12"],
  ["daily from 2024-03-01 weekdays until 2024-03-09", "2024-03-01", "2024-03-31"],
  ["daily from 2024-03-01 every 2 weekdays", "2024-03-04", "2024-03-12"],
  ["monthly from 2024-01-31 weekdays", "2024-01-01", "2024-12-31"],
  ["monthly from 2024-03-30 weekdays", "2024-03-01", "2024-04-01"],
  ["monthly from 2024-03-30 weekdays", "2024-03-01", "2024-03-31"],
  ["monthly from 2024-03-30 weekdays until 2024-03-30", "2024-03-01", "2024-04-30"],
  ["weekly from 2024-01-06 weekdays", "2024-01-01", "2024-01-31"],
  ["weekly from 2100-01-02 weekdays", "2100-02-20", "2100-03-20"],
  ["yearly from 2025-06-01 weekdays", "2025-01-01", "2031-12-31"],
  ["monthly from 2099-11-30", "2099-11-01", "2100-04-30"],
  ["monthly from 2024-06-30", "2024-01-01", "2024-06-29"],
  ["monthly from 2024-06-30", "2025-02-28", "2025-02-28"],
];
for (const [ruleText, from, to] of ranges) {
  const dates = occurrencesBetween(parseRule(ruleText), parseDate(from), parseDate(to));
  console.log(`${ruleText} [${from}..${to}]: ${dates.map(formatDate).join(" ") || "none"}`);
}

console.log("== next");
const nexts: Array<[string, string]> = [
  ["monthly from 2024-01-31", "2024-01-30"],
  ["monthly from 2024-01-31", "2024-01-31"],
  ["monthly from 2024-01-31", "2024-02-29"],
  ["monthly from 2024-01-31", "2025-02-27"],
  ["monthly from 2024-01-31 count 2", "2024-02-29"],
  ["monthly from 2024-01-31 until 2024-03-30", "2024-02-29"],
  ["weekly from 2024-01-06 weekdays", "2024-01-08"],
  ["weekly from 2024-01-06 weekdays", "2024-01-07"],
  ["daily from 2024-03-01 weekdays", "2024-03-01"],
  ["yearly from 2096-02-29", "2099-12-31"],
  ["yearly from 2096-02-29", "2100-02-28"],
  ["daily from 2099-12-31 every 60", "2099-12-31"],
  ["yearly from 2398-06-01", "2399-06-01"],
];
for (const [ruleText, after] of nexts) {
  const next = nextOccurrence(parseRule(ruleText), parseDate(after));
  console.log(`${ruleText} after ${after}: ${next === undefined ? "none" : formatDate(next)}`);
}

console.log("== invalid");
const invalid: Array<() => unknown> = [
  () => parseDate("2023-02-29"),
  () => parseDate("2100-02-29"),
  () => parseDate("2024-13-01"),
  () => parseDate("2024-04-31"),
  () => parseDate("1969-12-31"),
  () => parseDate("24-01-01"),
  () => parseRule("hourly from 2024-01-01"),
  () => parseRule("daily from 2024-01-01 every 0"),
  () => parseRule("daily from 2024-01-01 count 3 until 2024-02-01"),
  () => parseRule("daily 2024-01-01"),
  () => parseRule("daily from 2024-01-01 sometimes"),
];
invalid.forEach((run, index) => {
  try {
    run();
    console.log(`${index + 1}: accepted`);
  } catch {
    console.log(`${index + 1}: refused`);
  }
});
console.log(`2000-02-29 valid: ${formatDate(parseDate("2000-02-29"))}`);

import { formatDate, nextOccurrence, occurrencesBetween, parseDate, parseRule } from "./recurrence.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const rent = parseRule("monthly from 2024-01-31");
const dates = occurrencesBetween(rent, parseDate("2024-01-01"), parseDate("2024-06-30"));
console.log(`rent, first half of 2024: ${dates.map(formatDate).join(" ")}`);

const march = occurrencesBetween(rent, parseDate("2024-03-01"), parseDate("2024-03-31"));
console.log(`rent, March 2024: ${march.map(formatDate).join(" ") || "none"}`);

const next = nextOccurrence(parseRule("weekly from 2024-01-06 weekdays"), parseDate("2024-02-01"));
console.log(`next weekly check: ${next === undefined ? "none" : formatDate(next)}`);

import { computeInvoice, renderInvoice, divRound, formatCents } from "./invoice.ts";
import type { InvoiceInput, Line } from "./invoice.ts";

function line(description: string, quantity: number, unitPriceCents: number, taxRateBp: number,
              extra: Partial<Line> = {}): Line {
  return { description, quantity, unitPriceCents, taxRateBp, ...extra };
}

const cases: InvoiceInput[] = [
  { id: "A1", creditCents: 0, lines: [line("Widget", 2, 1250, 800)] },
  { id: "A2", creditCents: 0, lines: [line("Pen", 1, 99, 725), line("Pen", 1, 99, 725), line("Pen", 1, 99, 725)] },
  { id: "A3", creditCents: 0, lines: [
    line("Storage", 1, 499, 0, { proration: { daysUsed: 15, daysInPeriod: 30 } }),
    line("Storage refund", -1, 499, 0, { proration: { daysUsed: 15, daysInPeriod: 30 } }),
  ] },
  { id: "A4", creditCents: 1000, lines: [
    line("Plan", 1, 2000, 1000),
    line("Plan refund", -2, 2000, 1000),
  ] },
  { id: "A5", creditCents: 1000, lines: [line("Plan", 1, 600, 0)] },
  { id: "A6", creditCents: 1000, lines: [line("Plan", 1, 2600, 500)] },
  { id: "A7", creditCents: 250, lines: [] },
  { id: "A8", creditCents: 0, lines: [
    line("Book", 3, 1099, 0),
    line("Snack", 7, 33, 550),
    line("Drink", 5, 33, 550),
    line("Tool", 1, 12345, 1975),
    line("Tool part", 4, 15, 1975),
  ] },
  { id: "A9", creditCents: 0, lines: [
    line("Seat", -1, 1005, 0, { discountBp: 5000 }),
    line("Seat", 1, 1005, 0, { discountBp: 5000 }),
    line("Seat x3", -3, 335, 0, { discountBp: 5000 }),
  ] },
  { id: "A10", creditCents: 99, lines: [
    line("Refund small", -1, 10, 500),
    line("Refund small", -1, 10, 500),
    line("Refund small", -1, 10, 500),
    line("Refund small", -1, 10, 500),
    line("Refund small", -1, 10, 500),
  ] },
  { id: "A11", creditCents: 5, lines: [
    line("Tiny", 1, 1, 5000),
    line("Tiny", 1, 1, 5000),
    line("Tiny", 1, 1, 5000),
  ] },
  { id: "A12", creditCents: 0, lines: [
    line("Year plan", 1, 36500, 2000, { proration: { daysUsed: 1, daysInPeriod: 365 }, discountBp: 1500 }),
    line("Year plan", 1, 36500, 2000, { proration: { daysUsed: 364, daysInPeriod: 365 }, discountBp: 1500 }),
    line("Setup", 1, 0, 2000),
    line("Unused", 1, 5000, 700, { proration: { daysUsed: 0, daysInPeriod: 28 } }),
  ] },
  { id: "A13", creditCents: 300, lines: [
    line("Charge", 1, 1000, 1000),
    line("Refund", -1, 1100, 0),
  ] },
];

for (const input of cases) {
  console.log(renderInvoice(computeInvoice(input)));
}

console.log("divRound");
const divisions: Array<[number, number]> = [
  [5, 2], [-5, 2], [7, 2], [-7, 2], [1, 3], [-1, 3], [2, 3], [-2, 3], [0, 7], [15, 10], [-15, 10],
  [25, 10], [-25, 10], [149, 100], [-149, 100], [150, 100], [-150, 100], [99999999985, 10], [-99999999985, 10],
];
for (const [n, d] of divisions) {
  console.log(`${n}/${d} = ${divRound(n, d)}`);
}
console.log([0, 5, -5, 100, -100, 123456, -99].map(formatCents).join(" "));

const invalid: InvoiceInput[] = [
  { id: "E1", creditCents: -1, lines: [] },
  { id: "E2", creditCents: 0, lines: [line("x", 1.5, 100, 0)] },
  { id: "E3", creditCents: 0, lines: [line("x", 1, 100, 0, { proration: { daysUsed: 31, daysInPeriod: 30 } })] },
  { id: "E4", creditCents: 0, lines: [line("x", 1, 100, 0, { discountBp: 10001 })] },
  { id: "E5", creditCents: 0, lines: [line("x", 1, 100, 0, { proration: { daysUsed: 0, daysInPeriod: 0 } })] },
];
for (const input of invalid) {
  try {
    computeInvoice(input);
    console.log(`${input.id}: accepted`);
  } catch {
    console.log(`${input.id}: refused`);
  }
}

import { formatMoney, formatCents, parseCents, splitCents } from "./money.ts";
import type { Money } from "./money.ts";
import {
  total, totalByCategory, totalByEmployee, reimbursementDue, findViolations, splitExpense, findDuplicates, topExpenses,
} from "./expenses.ts";
import type { Expense } from "./expenses.ts";
import { parseExpenses, parseLimits } from "./importer.ts";
import { renderReport } from "./report.ts";

function list(totals: Money[]): string {
  return `[${totals.map(formatMoney).join("; ")}]`;
}

const TEXT = `
# first quarter
E1,ana,travel,120.50 EUR,2024-03-01,Y
E2,ana,meals,18.20 EUR,2024-03-01,Y
E3,ben,meals,64.00 EUR,2024-03-02,Y
E4,ben,software,49.99 USD,2024-03-02,N
E5,ana,meals,18.20 EUR,2024-03-01,Y
E6,ana,meals,18.20 USD,2024-03-01,Y
E7,cho,travel,900 SEK,2024-03-04,Y
E8,cho,meals,64.00 USD,2024-03-04,N
E9,cho,meals,51.00 EUR,2024-03-05,N
E10,ben,travel,120.50 GBP,2024-03-06,Y
E11,ana,meals,18.20 USD,2024-03-01,Y
E12,dee,meals,50.00 EUR,2024-03-07,N
E13,dee,travel,5000.00 SEK,2024-03-07,Y
E14,dee,travel,5000.01 SEK,2024-03-07,Y
E15,ana,meals,0.5 EUR,2024-03-08,N
`;

const imported = parseExpenses(TEXT);
const expenses = imported.expenses;
console.log(`imported ${expenses.length}, rejected ${imported.rejected.length}`);
for (const expense of expenses) {
  console.log(`${expense.id} ${expense.amount.cents} ${expense.amount.currency} ${formatMoney(expense.amount)}`);
}

console.log("== totals");
console.log(`total ${list(total(expenses))}`);
console.log(`total of nothing ${list(total([]))}`);
for (const [category, totals] of totalByCategory(expenses)) {
  console.log(`category ${category} ${list(totals)}`);
}
for (const [employee, totals] of totalByEmployee(expenses)) {
  console.log(`employee ${employee} ${list(totals)} due ${list(reimbursementDue(expenses, employee))}`);
}
console.log(`due nobody ${list(reimbursementDue(expenses, "nobody"))}`);

console.log("== limits");
const limits = parseLimits("meals,50.00 EUR\ntravel,5000 SEK\nsoftware,10 EUR");
for (const [category, limit] of limits) {
  console.log(`limit ${category} ${formatMoney(limit)}`);
}
for (const violation of findViolations(expenses, limits)) {
  console.log(`${violation.expenseId} ${violation.category} limit ${formatMoney(violation.limit)} over ${formatMoney(violation.overBy)}`);
}
const usdLimits = new Map<string, Money>([["meals", { cents: 1819, currency: "USD" }]]);
console.log(findViolations(expenses, usdLimits).map((v) => `${v.expenseId}:${v.overBy.cents}${v.overBy.currency}`).join(" "));
console.log(`no limits: ${findViolations(expenses, new Map()).length}`);

console.log("== duplicates");
console.log(findDuplicates(expenses).map((ids) => ids.join("+")).join(" "));

console.log("== top");
for (const currency of ["EUR", "USD", "SEK", "GBP", "JPY"]) {
  console.log(`${currency}: ${topExpenses(expenses, 3, currency).map((e) => `${e.id}=${formatMoney(e.amount)}`).join(" ")}`);
}
console.log(`EUR top 1: ${topExpenses(expenses, 1, "EUR").map((e) => e.id).join(" ")}`);
console.log(`input order kept: ${expenses.map((e) => e.id).join(",") === parseExpenses(TEXT).expenses.map((e) => e.id).join(",")}`);

console.log("== split");
const dinner: Expense = {
  id: "D1", employee: "ana", category: "meals", amount: { cents: 10000, currency: "SEK" }, date: "2024-03-09", reimbursable: true,
};
for (const share of splitExpense(dinner, ["ana", "ben", "cho"])) {
  console.log(`${share.id} ${share.employee} ${share.category} ${formatMoney(share.amount)} ${share.date} ${share.reimbursable}`);
}
console.log(`original unchanged: ${formatMoney(dinner.amount)}`);
console.log(list(total(splitExpense(dinner, ["a", "b", "c", "d", "e", "f", "g"]))));

console.log("== import rejections");
const bad = parseExpenses([
  "A1,ana,meals,10.00,2024-03-01,Y",
  "A2,ana,meals,10.00 eur,2024-03-01,Y",
  "A3,ana,meals,10.00  EUR,2024-03-01,Y",
  "A4,ana,meals,10.00 EURO,2024-03-01,Y",
  "A5,ana,meals,EUR 10.00,2024-03-01,Y",
  "A6,ana,meals,10.001 EUR,2024-03-01,Y",
  "A7,ana,meals,0.00 EUR,2024-03-01,Y",
  "A8,ana,meals,10.00 EUR,03/01/2024,Y",
  "A9,ana,meals,10.00 EUR,2024-03-01,yes",
  "A10,ana,meals,10.00 EUR,2024-03-01",
  "A11,ana,meals,10.00 EUR,2024-03-01,Y",
  "A11,ana,meals,12.00 EUR,2024-03-01,Y",
  "A12,ana,meals,-4.00 EUR,2024-03-01,Y",
  "A13 , ana , meals , 7 CHF , 2024-03-01 , N",
  "A14,ana,meals,10.00EUR,2024-03-01,Y",
  "A15,ana,meals,0 USD,2024-03-01,Y",
].join("\n"));
console.log(bad.rejected.map((r) => `${r.lineNumber}:${r.reason}`).join(" "));
console.log(bad.expenses.map((e) => `${e.id}=${formatMoney(e.amount)}`).join(" "));
for (const text of ["meals,50.00", "meals,50.00 eur", "meals", "meals,x EUR"]) {
  try {
    parseLimits(text);
    console.log(`limits "${text}": accepted`);
  } catch {
    console.log(`limits "${text}": refused`);
  }
}

console.log("== report");
console.log(renderReport(expenses, limits));
console.log("== report, one currency");
const single = parseExpenses("S1,ana,meals,12.00 EUR,2024-04-01,N\nS2,ana,meals,12.00 EUR,2024-04-01,N\nS3,ben,taxi,30.10 EUR,2024-04-02,Y");
console.log(renderReport(single.expenses, parseLimits("taxi,30.10 EUR")));
console.log("== report, empty");
console.log(renderReport([], new Map()));

console.log("== unchanged helpers");
console.log(formatCents(-5), formatCents(1234), parseCents("7"), parseCents("0.5"), splitCents(100, 3).join(","));
console.log(formatMoney({ cents: 5, currency: "JPY" }), formatMoney({ cents: -1050, currency: "EUR" }));

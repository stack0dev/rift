import { splitExpense } from "./expenses.ts";
import type { Expense } from "./expenses.ts";
import { parseExpenses, parseLimits } from "./importer.ts";
import { renderReport } from "./report.ts";
import { formatMoney } from "./money.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const imported = parseExpenses(`
# March
E1,ana,travel,120.50 EUR,2024-03-01,Y
E2,ana,meals,18.20 EUR,2024-03-01,Y
E3,ben,meals,64.00 EUR,2024-03-02,Y
E4,ben,software,49.99 USD,2024-03-02,N
E5,ana,meals,18.20 EUR,2024-03-01,Y
E6,cho,travel,abc EUR,2024-03-03,Y
`);
const limits = parseLimits("meals,50.00 EUR\ntravel,500 EUR");

console.log(renderReport(imported.expenses, limits));
for (const rejection of imported.rejected) {
  console.log(`line ${rejection.lineNumber} rejected: ${rejection.reason}`);
}

const dinner: Expense = {
  id: "E9", employee: "ana", category: "meals", amount: { cents: 10000, currency: "EUR" },
  date: "2024-03-05", reimbursable: true,
};
for (const share of splitExpense(dinner, ["ana", "ben", "cho"])) {
  console.log(`${share.id} ${share.employee} ${formatMoney(share.amount)}`);
}

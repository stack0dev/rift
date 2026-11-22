import { splitExpense } from "./expenses.ts";
import { parseExpenses, parseLimits } from "./importer.ts";
import { renderReport } from "./report.ts";
import { formatCents } from "./money.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const imported = parseExpenses(`
# March
E1,ana,travel,120.50,2024-03-01,Y
E2,ana,meals,18.20,2024-03-01,Y
E3,ben,meals,64.00,2024-03-02,Y
E4,ben,software,49.99,2024-03-02,N
E5,ana,meals,18.20,2024-03-01,Y
E6,cho,travel,abc,2024-03-03,Y
`);
const limits = parseLimits("meals,50.00\ntravel,500");

console.log(renderReport(imported.expenses, limits));
for (const rejection of imported.rejected) {
  console.log(`line ${rejection.lineNumber} rejected: ${rejection.reason}`);
}

const dinner = { id: "E9", employee: "ana", category: "meals", amountCents: 10000, date: "2024-03-05", reimbursable: true };
for (const share of splitExpense(dinner, ["ana", "ben", "cho"])) {
  console.log(`${share.id} ${share.employee} ${formatCents(share.amountCents)}`);
}

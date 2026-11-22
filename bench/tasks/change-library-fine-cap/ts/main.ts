import { applyPayment, itemFines, libraryTotal, renderStatement, topDebtors } from "./fines.ts";
import type { Loan } from "./fines.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const loans: Loan[] = [
  { id: "L1", member: "ana", item: "atlas", dueDay: 10, returnedDay: 14, dailyFineCents: 50 },
  { id: "L2", member: "ana", item: "novel", dueDay: 12, returnedDay: -1, dailyFineCents: 25 },
  { id: "L3", member: "ben", item: "atlas", dueDay: 20, returnedDay: -1, dailyFineCents: 50 },
  { id: "L4", member: "ana", item: "film", dueDay: 15, returnedDay: -1, dailyFineCents: 100 },
];
const today = 60;
for (const line of renderStatement(loans, "ana", today)) {
  console.log(line);
}
const payment = applyPayment(loans, "ana", today, 1500);
console.log(`payment: ${payment.paid.map((p) => `${p.loanId}=${p.cents}`).join(" ")} left over ${payment.leftOverCents}`);
console.log(`atlas ${itemFines(loans, "atlas", today)}, library ${libraryTotal(loans, today)}`);
console.log(topDebtors(loans, today, 2).map((d) => `${d.member} ${d.cents}`).join(", "));

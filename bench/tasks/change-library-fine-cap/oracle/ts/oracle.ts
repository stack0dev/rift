import {
  BLOCK_AT_CENTS, MEMBER_CAP_CENTS, applyPayment, daysLate, isBlocked, itemFines, libraryTotal, memberTotal, members,
  renderStatement, statement, topDebtors, uncappedFine,
} from "./fines.ts";
import type { Loan, StatementLine } from "./fines.ts";

function loan(id: string, member: string, item: string, dueDay: number, returnedDay: number, dailyFineCents: number): Loan {
  return { id, member, item, dueDay, returnedDay, dailyFineCents };
}

const loans: Loan[] = [
  loan("L01", "ana", "atlas", 10, 14, 50),      // 200
  loan("L02", "ana", "novel", 12, -1, 25),      // 48 days: 1200
  loan("L03", "ben", "atlas", 20, -1, 50),      // 40 days: 2000
  loan("L04", "ana", "film", 15, -1, 100),      // 45 days: 4500 -> 1100 left of the cap
  loan("L05", "ana", "atlas", 30, -1, 50),      // after the cap: 0
  loan("L06", "cho", "film", 59, -1, 100),      // 1 day
  loan("L07", "cho", "novel", 60, -1, 100),     // due today
  loan("L08", "cho", "atlas", 61, -1, 100),     // not due
  loan("L09", "dee", "atlas", 5, 5, 50),        // back on time
  loan("L10", "dee", "film", 5, 3, 50),         // back early
  loan("L11", "eve", "film", 40, -1, 125),      // 20 days: 2500, exactly the cap
  loan("L12", "eve", "novel", 41, 50, 10),      // after the cap: 0
  loan("L13", "fay", "atlas", 50, 54, 500),     // 2000, exactly the block
  loan("L14", "gus", "novel", 50, 54, 499),     // 1996
  loan("L15", "hal", "atlas", 7, -1, 30),       // 53 days: 1590
  loan("L16", "hal", "film", 7, -1, 30),        // same due day, by id: 910 left
  loan("L17", "hal", "novel", 6, 8, 1),         // earliest: 2
  loan("L18", "ivy", "atlas", 1, 59, 1000),     // 58000 -> 2500
  loan("L19", "ivy", "atlas", 1, 2, 1),         // same due day, later id: 0
  loan("L20", "ben", "novel", 58, 59, 400),     // 400
  loan("L21", "ben", "film", 19, 20, 300),      // 300, first on ben's statement
];
const TODAY = 60;

console.log(`cap ${MEMBER_CAP_CENTS} block at ${BLOCK_AT_CENTS}`);
console.log(loans.map((l) => `${l.id}:${daysLate(l, TODAY)}:${uncappedFine(l, TODAY)}`).join(" "));
console.log(`members: ${members(loans).join(" ")}`);

const lineText = (line: StatementLine): string =>
  `${line.loanId}/${line.item}/${line.daysLate}/${line.uncappedCents}/${line.chargedCents}`;
for (const member of [...members(loans), "nobody"]) {
  console.log(`-- ${member}`);
  console.log(statement(loans, member, TODAY).map(lineText).join(" ") || "(no lines)");
  for (const line of renderStatement(loans, member, TODAY)) {
    console.log(line);
  }
  console.log(`total ${memberTotal(loans, member, TODAY)} blocked ${isBlocked(loans, member, TODAY)}`);
  for (const amount of [0, 150, 1400, 2500, 9999]) {
    const p = applyPayment(loans, member, TODAY, amount);
    console.log(`pay ${amount}: ${p.paid.map((x) => `${x.loanId}=${x.cents}`).join(" ") || "-"} left ${p.leftOverCents}`);
  }
}

console.log("-- items and library");
for (const item of ["atlas", "novel", "film", "map"]) {
  console.log(`${item} ${itemFines(loans, item, TODAY)}`);
}
console.log(`library ${libraryTotal(loans, TODAY)}`);
const itemSum = itemFines(loans, "atlas", TODAY) + itemFines(loans, "novel", TODAY) + itemFines(loans, "film", TODAY);
console.log(`items add up to the library total: ${itemSum === libraryTotal(loans, TODAY)}`);
for (const count of [0, 1, 3, 20]) {
  console.log(`top ${count}: ${topDebtors(loans, TODAY, count).map((d) => `${d.member} ${d.cents}`).join(", ") || "-"}`);
}

console.log("-- other days");
for (const day of [0, 11, 16, 21, 35, 45, 100, 1000]) {
  console.log(`day ${day}: library ${libraryTotal(loans, day)} ana ${memberTotal(loans, "ana", day)} ` +
    `[${statement(loans, "ana", day).map((l) => `${l.loanId}=${l.chargedCents}`).join(" ")}] ` +
    `atlas ${itemFines(loans, "atlas", day)} blocked ${members(loans).filter((m) => isBlocked(loans, m, day)).join(",") || "-"}`);
}
console.log(`empty: ${libraryTotal([], 5)} ${memberTotal([], "x", 5)} ${itemFines([], "x", 5)} ${topDebtors([], 5, 3).length}`);

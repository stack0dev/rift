// Late fines of a lending library. Days are whole day numbers; money is in
// whole cents.
//
// Rules
//
// 1. A loan is late by the number of days after its due day: up to the day it
//    was returned, or up to today while it is still out. A loan returned or
//    checked on its due day is not late.
// 2. The uncapped fine of a loan is its days late times its daily fine. A
//    member is charged at most MEMBER_CAP_CENTS in total: going down the
//    member's statement, each loan is charged its uncapped fine while the cap
//    lasts, the loan at which the cap runs out is charged what is left of it,
//    and the loans after that are charged 0.
// 3. A member's total is the sum of what the member's loans are charged.
// 4. A member whose total is BLOCK_AT_CENTS or more may not borrow.
// 5. A statement lists the member's loans that have a fine, earliest due day
//    first, and loans with the same due day in order of loan id.
// 6. A payment pays the fines of the statement from the top: each fine in full
//    while the money lasts, then a part of the next one. Money left when all
//    fines are paid is given back.

export interface Loan {
  id: string;
  member: string;
  item: string;
  dueDay: number;
  // The day the item came back, or -1 while it is still out.
  returnedDay: number;
  dailyFineCents: number;
}

export interface StatementLine {
  loanId: string;
  item: string;
  daysLate: number;
  uncappedCents: number;
  chargedCents: number;
}

export interface PaymentResult {
  paid: Array<{ loanId: string; cents: number }>;
  leftOverCents: number;
}

export const MEMBER_CAP_CENTS = 2500;
export const BLOCK_AT_CENTS = 2000;

export function daysLate(loan: Loan, today: number): number {
  const until = loan.returnedDay >= 0 ? loan.returnedDay : today;
  return until > loan.dueDay ? until - loan.dueDay : 0;
}

export function uncappedFine(loan: Loan, today: number): number {
  return daysLate(loan, today) * loan.dailyFineCents;
}

function before(a: Loan, b: Loan): boolean {
  return a.dueDay < b.dueDay || (a.dueDay === b.dueDay && a.id < b.id);
}

// The member's loans, earliest due day first, then by loan id.
function loansOf(loans: Loan[], member: string): Loan[] {
  const mine = loans.filter((loan) => loan.member === member);
  for (let i = 1; i < mine.length; i++) {
    let j = i;
    while (j > 0 && before(mine[j], mine[j - 1])) {
      const swap = mine[j - 1];
      mine[j - 1] = mine[j];
      mine[j] = swap;
      j -= 1;
    }
  }
  return mine;
}

export function statement(loans: Loan[], member: string, today: number): StatementLine[] {
  const lines: StatementLine[] = [];
  let capLeft = MEMBER_CAP_CENTS;
  for (const loan of loansOf(loans, member)) {
    const uncappedCents = uncappedFine(loan, today);
    if (uncappedCents > 0) {
      const chargedCents = uncappedCents < capLeft ? uncappedCents : capLeft;
      capLeft -= chargedCents;
      lines.push({ loanId: loan.id, item: loan.item, daysLate: daysLate(loan, today), uncappedCents, chargedCents });
    }
  }
  return lines;
}

export function memberTotal(loans: Loan[], member: string, today: number): number {
  let total = 0;
  for (const line of statement(loans, member, today)) {
    total += line.chargedCents;
  }
  return total;
}

export function isBlocked(loans: Loan[], member: string, today: number): boolean {
  return memberTotal(loans, member, today) >= BLOCK_AT_CENTS;
}

export function applyPayment(loans: Loan[], member: string, today: number, amountCents: number): PaymentResult {
  const paid: Array<{ loanId: string; cents: number }> = [];
  let left = amountCents;
  for (const line of statement(loans, member, today)) {
    if (left === 0) {
      break;
    }
    if (line.chargedCents === 0) {
      continue;
    }
    const cents = line.chargedCents < left ? line.chargedCents : left;
    paid.push({ loanId: line.loanId, cents });
    left -= cents;
  }
  return { paid, leftOverCents: left };
}

// The fines charged for one item, over all the loans of it.
export function itemFines(loans: Loan[], item: string, today: number): number {
  // What a loan is charged depends on the member's other loans, so the
  // statements of all members are needed.
  let total = 0;
  for (const member of members(loans)) {
    for (const line of statement(loans, member, today)) {
      if (line.item === item) {
        total += line.chargedCents;
      }
    }
  }
  return total;
}

export function libraryTotal(loans: Loan[], today: number): number {
  let total = 0;
  for (const member of members(loans)) {
    total += memberTotal(loans, member, today);
  }
  return total;
}

// The members, in alphabetical order, without repeats.
export function members(loans: Loan[]): string[] {
  const names: string[] = [];
  for (const loan of loans) {
    let position = 0;
    while (position < names.length && names[position] < loan.member) {
      position += 1;
    }
    if (position === names.length || names[position] !== loan.member) {
      names.splice(position, 0, loan.member);
    }
  }
  return names;
}

// The `count` members with the highest totals above 0, highest first; members
// with the same total in alphabetical order.
export function topDebtors(loans: Loan[], today: number, count: number): Array<{ member: string; cents: number }> {
  let rest = members(loans)
    .map((member) => ({ member, cents: memberTotal(loans, member, today) }))
    .filter((entry) => entry.cents > 0);
  const top: Array<{ member: string; cents: number }> = [];
  while (top.length < count && rest.length > 0) {
    let best = rest[0];
    for (const entry of rest) {
      if (entry.cents > best.cents) {
        best = entry;
      }
    }
    top.push(best);
    const chosen = best.member;
    rest = rest.filter((entry) => entry.member !== chosen);
  }
  return top;
}

export function renderStatement(loans: Loan[], member: string, today: number): string[] {
  const out: string[] = [];
  out.push(`${member} on day ${today}`);
  for (const line of statement(loans, member, today)) {
    const waived = line.uncappedCents - line.chargedCents;
    out.push(`  ${line.loanId} ${line.item}: ${line.daysLate} days late, fine ${line.chargedCents}${waived > 0 ? ` (waived ${waived})` : ""}`);
  }
  out.push(`  total ${memberTotal(loans, member, today)}${isBlocked(loans, member, today) ? " BLOCKED" : ""}`);
  return out;
}

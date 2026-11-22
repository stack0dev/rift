// Late fines of a lending library. Days are whole day numbers; money is in
// whole cents.
//
// Rules
//
// 1. A loan is late by the number of days after its due day: up to the day it
//    was returned, or up to today while it is still out. A loan returned or
//    checked on its due day is not late.
// 2. The fine of a loan is its days late times its daily fine, but never more
//    than LOAN_CAP_CENTS.
// 3. A member's total is the sum of the fines of the member's loans.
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
  fineCents: number;
}

export interface PaymentResult {
  paid: Array<{ loanId: string; cents: number }>;
  leftOverCents: number;
}

export const LOAN_CAP_CENTS = 1000;
export const BLOCK_AT_CENTS = 2000;

export function daysLate(loan: Loan, today: number): number {
  const until = loan.returnedDay >= 0 ? loan.returnedDay : today;
  return until > loan.dueDay ? until - loan.dueDay : 0;
}

export function fineFor(loan: Loan, today: number): number {
  const fine = daysLate(loan, today) * loan.dailyFineCents;
  return fine > LOAN_CAP_CENTS ? LOAN_CAP_CENTS : fine;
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
  for (const loan of loansOf(loans, member)) {
    const fineCents = fineFor(loan, today);
    if (fineCents > 0) {
      lines.push({ loanId: loan.id, item: loan.item, daysLate: daysLate(loan, today), fineCents });
    }
  }
  return lines;
}

export function memberTotal(loans: Loan[], member: string, today: number): number {
  let total = 0;
  for (const loan of loans) {
    if (loan.member === member) {
      total += fineFor(loan, today);
    }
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
    const cents = line.fineCents < left ? line.fineCents : left;
    paid.push({ loanId: line.loanId, cents });
    left -= cents;
  }
  return { paid, leftOverCents: left };
}

// The fines charged for one item, over all the loans of it.
export function itemFines(loans: Loan[], item: string, today: number): number {
  let total = 0;
  for (const loan of loans) {
    if (loan.item === item) {
      total += fineFor(loan, today);
    }
  }
  return total;
}

export function libraryTotal(loans: Loan[], today: number): number {
  let total = 0;
  for (const loan of loans) {
    total += fineFor(loan, today);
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
    out.push(`  ${line.loanId} ${line.item}: ${line.daysLate} days late, fine ${line.fineCents}`);
  }
  out.push(`  total ${memberTotal(loans, member, today)}${isBlocked(loans, member, today) ? " BLOCKED" : ""}`);
  return out;
}

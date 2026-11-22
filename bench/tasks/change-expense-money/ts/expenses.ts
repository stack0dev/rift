// Expense records and the calculations made on them.

import { splitCents } from "./money.ts";

export interface Expense {
  id: string;
  employee: string;
  category: string;
  amountCents: number;
  date: string; // YYYY-MM-DD
  reimbursable: boolean;
}

export interface Violation {
  expenseId: string;
  category: string;
  limitCents: number;
  overByCents: number;
}

export function total(expenses: Expense[]): number {
  let sum = 0;
  for (const expense of expenses) {
    sum += expense.amountCents;
  }
  return sum;
}

function totalBy(expenses: Expense[], keyOf: (expense: Expense) => string): Map<string, number> {
  const groups = new Map<string, Expense[]>();
  for (const expense of expenses) {
    const key = keyOf(expense);
    const group = groups.get(key);
    if (group === undefined) {
      groups.set(key, [expense]);
    } else {
      group.push(expense);
    }
  }
  const totals = new Map<string, number>();
  for (const key of [...groups.keys()].sort()) {
    totals.set(key, total(groups.get(key) ?? []));
  }
  return totals;
}

// Total per category, with the categories in alphabetical order.
export function totalByCategory(expenses: Expense[]): Map<string, number> {
  return totalBy(expenses, (expense) => expense.category);
}

// Total per employee, with the employees in alphabetical order.
export function totalByEmployee(expenses: Expense[]): Map<string, number> {
  return totalBy(expenses, (expense) => expense.employee);
}

// What the company owes the employee: the total of their reimbursable expenses.
export function reimbursementDue(expenses: Expense[], employee: string): number {
  return total(expenses.filter((expense) => expense.employee === employee && expense.reimbursable));
}

// Expenses above the limit of their category, in the order of the input. A
// category without a limit is never in violation. An expense equal to the limit
// is allowed.
export function findViolations(expenses: Expense[], limits: Map<string, number>): Violation[] {
  const violations: Violation[] = [];
  for (const expense of expenses) {
    const limitCents = limits.get(expense.category);
    if (limitCents === undefined) {
      continue;
    }
    if (expense.amountCents > limitCents) {
      violations.push({
        expenseId: expense.id,
        category: expense.category,
        limitCents,
        overByCents: expense.amountCents - limitCents,
      });
    }
  }
  return violations;
}

// Shares one expense among several employees. The shares add up to the original
// amount. The new ids are the original id followed by "-1", "-2", and so on.
export function splitExpense(expense: Expense, employees: string[]): Expense[] {
  const shares = splitCents(expense.amountCents, employees.length);
  return employees.map((employee, index) => ({
    ...expense,
    id: `${expense.id}-${index + 1}`,
    employee,
    amountCents: shares[index],
  }));
}

// Groups of expenses that look like the same expense entered more than once:
// same employee, same date, same category and same amount. Each group lists the
// ids in input order; groups are in the order of their first expense.
export function findDuplicates(expenses: Expense[]): string[][] {
  const groups = new Map<string, string[]>();
  for (const expense of expenses) {
    const key = `${expense.employee}|${expense.date}|${expense.category}|${expense.amountCents}`;
    const ids = groups.get(key);
    if (ids === undefined) {
      groups.set(key, [expense.id]);
    } else {
      ids.push(expense.id);
    }
  }
  return [...groups.values()].filter((ids) => ids.length > 1);
}

// The expenses with the highest amounts, highest first. Expenses with the same
// amount keep their input order.
export function topExpenses(expenses: Expense[], count: number): Expense[] {
  return [...expenses].sort((a, b) => b.amountCents - a.amountCents).slice(0, count);
}

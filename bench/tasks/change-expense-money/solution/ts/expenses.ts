// Expense records and the calculations made on them.

import { splitCents, sumByCurrency } from "./money.ts";
import type { Money } from "./money.ts";

export interface Expense {
  id: string;
  employee: string;
  category: string;
  amount: Money;
  date: string; // YYYY-MM-DD
  reimbursable: boolean;
}

export interface Violation {
  expenseId: string;
  category: string;
  limit: Money;
  overBy: Money;
}

// One total per currency that occurs, ordered by currency code.
export function total(expenses: Expense[]): Money[] {
  return sumByCurrency(expenses.map((expense) => expense.amount));
}

function totalBy(expenses: Expense[], keyOf: (expense: Expense) => string): Map<string, Money[]> {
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
  const totals = new Map<string, Money[]>();
  for (const key of [...groups.keys()].sort()) {
    totals.set(key, total(groups.get(key) ?? []));
  }
  return totals;
}

// Total per category, with the categories in alphabetical order.
export function totalByCategory(expenses: Expense[]): Map<string, Money[]> {
  return totalBy(expenses, (expense) => expense.category);
}

// Total per employee, with the employees in alphabetical order.
export function totalByEmployee(expenses: Expense[]): Map<string, Money[]> {
  return totalBy(expenses, (expense) => expense.employee);
}

// What the company owes the employee: the total of their reimbursable expenses.
export function reimbursementDue(expenses: Expense[], employee: string): Money[] {
  return total(expenses.filter((expense) => expense.employee === employee && expense.reimbursable));
}

// Expenses above the limit of their category, in the order of the input. A
// category without a limit is never in violation. An expense equal to the limit
// is allowed. A limit applies only to expenses in the limit's own currency.
export function findViolations(expenses: Expense[], limits: Map<string, Money>): Violation[] {
  const violations: Violation[] = [];
  for (const expense of expenses) {
    const limit = limits.get(expense.category);
    if (limit === undefined || limit.currency !== expense.amount.currency) {
      continue;
    }
    if (expense.amount.cents > limit.cents) {
      violations.push({
        expenseId: expense.id,
        category: expense.category,
        limit: { ...limit },
        overBy: { cents: expense.amount.cents - limit.cents, currency: limit.currency },
      });
    }
  }
  return violations;
}

// Shares one expense among several employees. The shares add up to the original
// amount. The new ids are the original id followed by "-1", "-2", and so on.
export function splitExpense(expense: Expense, employees: string[]): Expense[] {
  const shares = splitCents(expense.amount.cents, employees.length);
  return employees.map((employee, index) => ({
    ...expense,
    id: `${expense.id}-${index + 1}`,
    employee,
    amount: { cents: shares[index], currency: expense.amount.currency },
  }));
}

// Groups of expenses that look like the same expense entered more than once:
// same employee, same date, same category and same amount (cents and currency). Each group lists the
// ids in input order; groups are in the order of their first expense.
export function findDuplicates(expenses: Expense[]): string[][] {
  const groups = new Map<string, string[]>();
  for (const expense of expenses) {
    const key = `${expense.employee}|${expense.date}|${expense.category}|${expense.amount.cents}|${expense.amount.currency}`;
    const ids = groups.get(key);
    if (ids === undefined) {
      groups.set(key, [expense.id]);
    } else {
      ids.push(expense.id);
    }
  }
  return [...groups.values()].filter((ids) => ids.length > 1);
}

// The expenses in the given currency with the highest amounts, highest first.
// Expenses with the same amount keep their input order.
export function topExpenses(expenses: Expense[], count: number, currency: string): Expense[] {
  return expenses
    .filter((expense) => expense.amount.currency === currency)
    .sort((a, b) => b.amount.cents - a.amount.cents)
    .slice(0, count);
}

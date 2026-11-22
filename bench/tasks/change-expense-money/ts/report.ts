// The expense report as text.

import { formatCents } from "./money.ts";
import {
  findDuplicates, findViolations, reimbursementDue, topExpenses, total, totalByCategory, totalByEmployee,
} from "./expenses.ts";
import type { Expense } from "./expenses.ts";

function expenseLine(expense: Expense): string {
  const flag = expense.reimbursable ? " reimbursable" : "";
  return `  ${expense.id} ${expense.date} ${expense.employee} ${expense.category} ${formatCents(expense.amountCents)}${flag}`;
}

export function renderReport(expenses: Expense[], limits: Map<string, number>): string {
  const out: string[] = [];

  out.push("Expenses");
  for (const expense of expenses) {
    out.push(expenseLine(expense));
  }

  out.push("By category");
  for (const [category, cents] of totalByCategory(expenses)) {
    out.push(`  ${category}: ${formatCents(cents)}`);
  }

  out.push("By employee");
  for (const [employee, cents] of totalByEmployee(expenses)) {
    const due = reimbursementDue(expenses, employee);
    out.push(`  ${employee}: ${formatCents(cents)} (to reimburse ${formatCents(due)})`);
  }

  out.push(`Total: ${formatCents(total(expenses))}`);

  out.push("Highest");
  for (const expense of topExpenses(expenses, 3)) {
    out.push(`  ${expense.id} ${formatCents(expense.amountCents)}`);
  }

  out.push("Over the limit");
  const violations = findViolations(expenses, limits);
  if (violations.length === 0) {
    out.push("  none");
  }
  for (const violation of violations) {
    out.push(`  ${violation.expenseId} ${violation.category}: limit ${formatCents(violation.limitCents)}, ` +
      `over by ${formatCents(violation.overByCents)}`);
  }

  out.push("Possible duplicates");
  const duplicates = findDuplicates(expenses);
  if (duplicates.length === 0) {
    out.push("  none");
  }
  for (const ids of duplicates) {
    out.push(`  ${ids.join(" ")}`);
  }

  return out.join("\n");
}

// The expense report as text.

import { formatMoney, formatTotals } from "./money.ts";
import type { Money } from "./money.ts";
import {
  findDuplicates, findViolations, reimbursementDue, topExpenses, total, totalByCategory, totalByEmployee,
} from "./expenses.ts";
import type { Expense } from "./expenses.ts";

function expenseLine(expense: Expense): string {
  const flag = expense.reimbursable ? " reimbursable" : "";
  return `  ${expense.id} ${expense.date} ${expense.employee} ${expense.category} ${formatMoney(expense.amount)}${flag}`;
}

export function renderReport(expenses: Expense[], limits: Map<string, Money>): string {
  const out: string[] = [];

  out.push("Expenses");
  for (const expense of expenses) {
    out.push(expenseLine(expense));
  }

  out.push("By category");
  for (const [category, totals] of totalByCategory(expenses)) {
    out.push(`  ${category}: ${formatTotals(totals)}`);
  }

  out.push("By employee");
  for (const [employee, totals] of totalByEmployee(expenses)) {
    const due = reimbursementDue(expenses, employee);
    out.push(`  ${employee}: ${formatTotals(totals)} (to reimburse ${formatTotals(due)})`);
  }

  const grandTotal = total(expenses);
  out.push(`Total: ${formatTotals(grandTotal)}`);

  out.push("Highest");
  for (const { currency } of grandTotal) {
    out.push(`  ${currency}`);
    for (const expense of topExpenses(expenses, 3, currency)) {
      out.push(`    ${expense.id} ${formatMoney(expense.amount)}`);
    }
  }

  out.push("Over the limit");
  const violations = findViolations(expenses, limits);
  if (violations.length === 0) {
    out.push("  none");
  }
  for (const violation of violations) {
    out.push(`  ${violation.expenseId} ${violation.category}: limit ${formatMoney(violation.limit)}, ` +
      `over by ${formatMoney(violation.overBy)}`);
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

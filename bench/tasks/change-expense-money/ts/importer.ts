// Reads expenses from text, one expense per line:
//
//   id,employee,category,amount,date,reimbursable
//
// for example  E7,ana,travel,120.50,2024-03-01,Y
//
// Empty lines and lines that start with # are skipped. A line that cannot be read
// is rejected with a reason code and the other lines are still imported.

import { parseCents, MoneyError } from "./money.ts";
import type { Expense } from "./expenses.ts";

export type RejectReason = "fields" | "amount" | "zero" | "date" | "flag" | "duplicate_id";

export interface Rejection {
  lineNumber: number;
  reason: RejectReason;
}

export interface ImportResult {
  expenses: Expense[];
  rejected: Rejection[];
}

function readAmount(text: string): number | undefined {
  try {
    return parseCents(text);
  } catch (error) {
    if (error instanceof MoneyError) {
      return undefined;
    }
    throw error;
  }
}

export function parseExpenses(text: string): ImportResult {
  const expenses: Expense[] = [];
  const rejected: Rejection[] = [];
  const ids = new Set<string>();
  const lines = text.split("\n");

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    const lineNumber = i + 1;
    if (line === "" || line.startsWith("#")) {
      continue;
    }
    const fields = line.split(",").map((field) => field.trim());
    if (fields.length !== 6 || fields.some((field) => field === "")) {
      rejected.push({ lineNumber, reason: "fields" });
      continue;
    }
    const [id, employee, category, amountText, date, flag] = fields;
    const amountCents = readAmount(amountText);
    if (amountCents === undefined) {
      rejected.push({ lineNumber, reason: "amount" });
      continue;
    }
    if (amountCents === 0) {
      rejected.push({ lineNumber, reason: "zero" });
      continue;
    }
    if (!/^\d{4}-\d{2}-\d{2}$/.test(date)) {
      rejected.push({ lineNumber, reason: "date" });
      continue;
    }
    if (flag !== "Y" && flag !== "N") {
      rejected.push({ lineNumber, reason: "flag" });
      continue;
    }
    if (ids.has(id)) {
      rejected.push({ lineNumber, reason: "duplicate_id" });
      continue;
    }
    ids.add(id);
    expenses.push({ id, employee, category, amountCents, date, reimbursable: flag === "Y" });
  }
  return { expenses, rejected };
}

// Reads category limits, one per line:  category,amount
export function parseLimits(text: string): Map<string, number> {
  const limits = new Map<string, number>();
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (line === "") {
      continue;
    }
    const fields = line.split(",").map((field) => field.trim());
    if (fields.length !== 2) {
      throw new MoneyError(`cannot read limit "${line}"`);
    }
    limits.set(fields[0], parseCents(fields[1]));
  }
  return limits;
}

import { type Invoice, invoiceBalanceDue } from "./invoice.ts";
import { moneyMin, moneySub } from "./money.ts";

export interface CreditMemo {
  memoId: string;
  invoiceId: string;
  amount: number;
  reason: string;
}

export function issueCredit(memoId: string, inv: Invoice, amount: number, reason: string): CreditMemo {
  return { memoId, invoiceId: inv.invoiceId, amount: moneyMin(inv.total, amount), reason };
}

export function applyCreditToDue(inv: Invoice, memo: CreditMemo): number {
  const due = invoiceBalanceDue(inv);
  const applied = moneyMin(due, memo.amount);
  return moneySub(due, applied);
}

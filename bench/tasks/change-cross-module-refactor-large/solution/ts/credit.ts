import { type Invoice, invoiceBalanceDue } from "./invoice.ts";
import { type Money, type Res, moneyMin, moneySub, ok } from "./money.ts";

export interface CreditMemo {
  memoId: string;
  invoiceId: string;
  amount: Money;
  reason: string;
}

export function issueCredit(memoId: string, inv: Invoice, amount: Money, reason: string): Res<CreditMemo> {
  const capped = moneyMin(inv.total, amount);
  if (!capped.ok) return capped;
  return ok({ memoId, invoiceId: inv.invoiceId, amount: capped.value, reason });
}

export function applyCreditToDue(inv: Invoice, memo: CreditMemo): Res<Money> {
  const due = invoiceBalanceDue(inv);
  if (!due.ok) return due;
  const applied = moneyMin(due.value, memo.amount);
  if (!applied.ok) return applied;
  return moneySub(due.value, applied.value);
}

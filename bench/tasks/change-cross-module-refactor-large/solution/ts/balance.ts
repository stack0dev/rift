import { type Currency } from "./currency.ts";
import { type Ledger, accountBalanceIn } from "./ledger.ts";
import { type Money, type Res, moneyFormat, ok } from "./money.ts";

export interface BalanceSnapshot {
  account: string;
  amount: Money;
}

export function snapshotAccount(l: Ledger, account: string, c: Currency): Res<BalanceSnapshot> {
  const amt = accountBalanceIn(l, account, c);
  if (!amt.ok) return amt;
  return ok({ account, amount: amt.value });
}

export function formatSnapshot(s: BalanceSnapshot): string {
  return `${s.account}=${moneyFormat(s.amount)}`;
}

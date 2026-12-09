import { type Ledger, accountBalance } from "./ledger.ts";
import { moneyFormat } from "./money.ts";

export interface BalanceSnapshot {
  account: string;
  amount: number;
}

export function snapshotAccount(l: Ledger, account: string): BalanceSnapshot {
  return { account, amount: accountBalance(l, account) };
}

export function formatSnapshot(s: BalanceSnapshot): string {
  return `${s.account}=${moneyFormat(s.amount)}`;
}

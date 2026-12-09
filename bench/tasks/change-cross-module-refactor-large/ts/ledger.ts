import { moneyAdd, moneyZero } from "./money.ts";

export interface LedgerEntry {
  account: string;
  refId: string;
  delta: number;
}

export interface Ledger {
  entries: LedgerEntry[];
}

export function emptyLedger(): Ledger {
  return { entries: [] };
}

export function postEntry(l: Ledger, account: string, refId: string, delta: number): Ledger {
  return { entries: [...l.entries, { account, refId, delta }] };
}

export function accountBalance(l: Ledger, account: string): number {
  let sum = moneyZero();
  for (const e of l.entries) {
    if (e.account === account) sum = moneyAdd(sum, e.delta);
  }
  return sum;
}

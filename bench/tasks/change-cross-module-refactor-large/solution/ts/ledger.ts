import { type Currency, currencyEq } from "./currency.ts";
import { type Money, type Res, moneyAdd, moneyZero, ok } from "./money.ts";

export interface LedgerEntry {
  account: string;
  refId: string;
  delta: Money;
}

export interface Ledger {
  entries: LedgerEntry[];
}

export function emptyLedger(): Ledger {
  return { entries: [] };
}

export function postEntry(l: Ledger, account: string, refId: string, delta: Money): Ledger {
  return { entries: [...l.entries, { account, refId, delta }] };
}

export function accountBalanceIn(l: Ledger, account: string, c: Currency): Res<Money> {
  let sum = moneyZero(c);
  for (const e of l.entries) {
    if (e.account === account && currencyEq(e.delta.currency, c)) {
      const next = moneyAdd(sum, e.delta);
      if (!next.ok) return next;
      sum = next.value;
    }
  }
  return ok(sum);
}

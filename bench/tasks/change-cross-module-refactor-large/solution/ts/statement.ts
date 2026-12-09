import { type Currency, currencyEq } from "./currency.ts";
import { type Ledger } from "./ledger.ts";
import { type Money, type Res, ensureSameCurrency, moneyAdd, moneyZero, ok } from "./money.ts";

export interface StatementLine {
  refId: string;
  delta: Money;
  running: Money;
}

export function buildStatement(l: Ledger, account: string, c: Currency): Res<StatementLine[]> {
  const out: StatementLine[] = [];
  let bal = moneyZero(c);
  for (const e of l.entries) {
    if (e.account === account && currencyEq(e.delta.currency, c)) {
      const next = moneyAdd(bal, e.delta);
      if (!next.ok) return next;
      bal = next.value;
      out.push({ refId: e.refId, delta: e.delta, running: bal });
    }
  }
  return ok(out);
}

export function closingBalance(lines: StatementLine[], c: Currency): Res<Money> {
  if (lines.length === 0) return ok(moneyZero(c));
  const last = lines[lines.length - 1]!.running;
  const same = ensureSameCurrency(last, moneyZero(c));
  if (!same.ok) return same;
  return ok(last);
}

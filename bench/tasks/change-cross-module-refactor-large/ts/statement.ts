import { type Ledger } from "./ledger.ts";
import { moneyAdd, moneyZero } from "./money.ts";

export interface StatementLine {
  refId: string;
  delta: number;
  running: number;
}

export function buildStatement(l: Ledger, account: string): StatementLine[] {
  const out: StatementLine[] = [];
  let bal = moneyZero();
  for (const e of l.entries) {
    if (e.account === account) {
      bal = moneyAdd(bal, e.delta);
      out.push({ refId: e.refId, delta: e.delta, running: bal });
    }
  }
  return out;
}

export function closingBalance(lines: StatementLine[]): number {
  return lines.length === 0 ? moneyZero() : lines[lines.length - 1]!.running;
}

import { allCurrencies, currencyCode, currencyEq } from "./currency.ts";
import { type Invoice } from "./invoice.ts";
import { type Res, moneyAdd, moneyFormat, moneySub, moneyZero, ok } from "./money.ts";
import { type RefundOutcome } from "./refund.ts";

export function formatMonthlyReport(month: string, invoices: Invoice[], refunds: RefundOutcome[]): Res<string> {
  const parts: string[] = [];
  for (const c of allCurrencies()) {
    let gross = moneyZero(c);
    let seen = false;
    for (const inv of invoices) {
      if (currencyEq(inv.total.currency, c)) {
        seen = true;
        const g = moneyAdd(gross, inv.total);
        if (!g.ok) return g;
        gross = g.value;
      }
    }
    let refs = moneyZero(c);
    for (const r of refunds) {
      if (currencyEq(r.refundAmount.currency, c)) {
        seen = true;
        const rf = moneyAdd(refs, r.refundAmount);
        if (!rf.ok) return rf;
        refs = rf.value;
      }
    }
    if (seen) {
      const net = moneySub(gross, refs);
      if (!net.ok) return net;
      parts.push(`${currencyCode(c)}(gross=${moneyFormat(gross)},ref=${moneyFormat(refs)},net=${moneyFormat(net.value)})`);
    }
  }
  return ok(`MONTHLY ${month} ${parts.join(";")}`);
}

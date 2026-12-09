import { type Invoice } from "./invoice.ts";
import { moneyAdd, moneyFormat, moneySub, moneyZero } from "./money.ts";
import { type RefundOutcome } from "./refund.ts";

export function formatMonthlyReport(month: string, invoices: Invoice[], refunds: RefundOutcome[]): string {
  let gross = moneyZero();
  for (const inv of invoices) gross = moneyAdd(gross, inv.total);
  let refs = moneyZero();
  for (const r of refunds) refs = moneyAdd(refs, r.refundAmount);
  const net = moneySub(gross, refs);
  return `MONTHLY ${month} gross=${moneyFormat(gross)} refunds=${moneyFormat(refs)} net=${moneyFormat(net)}`;
}

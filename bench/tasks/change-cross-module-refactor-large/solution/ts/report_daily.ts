import { allCurrencies, currencyCode } from "./currency.ts";
import { type Invoice } from "./invoice.ts";
import { computeAovIn, computeNetRevenueIn } from "./metrics.ts";
import { type Res, moneyFormat, ok } from "./money.ts";

export function formatDailyReport(day: string, invoices: Invoice[]): Res<string> {
  const parts: string[] = [];
  for (const c of allCurrencies()) {
    const aov = computeAovIn(invoices, c);
    if (!aov.ok) return aov;
    const net = computeNetRevenueIn(invoices, c);
    if (!net.ok) return net;
    if (net.value.amount !== 0 || aov.value.amount !== 0) {
      parts.push(`${currencyCode(c)}(aov=${moneyFormat(aov.value)},net=${moneyFormat(net.value)})`);
    }
  }
  return ok(`DAILY ${day} ${parts.join(";")}`);
}

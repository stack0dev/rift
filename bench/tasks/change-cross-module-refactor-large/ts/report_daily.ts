import { type Invoice } from "./invoice.ts";
import { computeAov, computeNetRevenue } from "./metrics.ts";
import { moneyFormat } from "./money.ts";

export function formatDailyReport(day: string, invoices: Invoice[]): string {
  return `DAILY ${day} aov=${moneyFormat(computeAov(invoices))} net=${moneyFormat(computeNetRevenue(invoices))}`;
}

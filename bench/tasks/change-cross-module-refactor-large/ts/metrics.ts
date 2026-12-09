import { type Invoice, invoiceNetMerchant } from "./invoice.ts";
import { moneyAdd, moneyZero } from "./money.ts";

export function computeAov(invoices: Invoice[]): number {
  if (invoices.length === 0) return moneyZero();
  let sum = moneyZero();
  for (const inv of invoices) sum = moneyAdd(sum, inv.total);
  return Math.trunc(sum / invoices.length);
}

export function computeNetRevenue(invoices: Invoice[]): number {
  let sum = moneyZero();
  for (const inv of invoices) sum = moneyAdd(sum, invoiceNetMerchant(inv));
  return sum;
}

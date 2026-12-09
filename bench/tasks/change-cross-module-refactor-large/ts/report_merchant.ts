import { type Invoice } from "./invoice.ts";
import { moneyAdd, moneySub, moneyZero } from "./money.ts";

export interface MerchantRollup {
  merchantId: string;
  orderCount: number;
  grossRevenue: number;
  totalFees: number;
  netRevenue: number;
}

export function buildMerchantRollup(merchantId: string, invoices: Invoice[]): MerchantRollup {
  let count = 0;
  let gross = moneyZero();
  let fees = moneyZero();
  for (const inv of invoices) {
    if (inv.merchantId === merchantId) {
      count += 1;
      gross = moneyAdd(gross, inv.total);
      fees = moneyAdd(fees, inv.fees);
    }
  }
  return { merchantId, orderCount: count, grossRevenue: gross, totalFees: fees, netRevenue: moneySub(gross, fees) };
}

import { type Invoice } from "./invoice.ts";
import { moneyAdd, moneySub, moneyZero } from "./money.ts";
import { type RefundOutcome } from "./refund.ts";

export interface PayoutBatch {
  merchantId: string;
  grossTotal: number;
  feeTotal: number;
  refundTotal: number;
  netPayout: number;
}

export function buildPayoutBatch(merchantId: string, invoices: Invoice[], refunds: RefundOutcome[]): PayoutBatch {
  let gross = moneyZero();
  let fees = moneyZero();
  for (const inv of invoices) {
    if (inv.merchantId === merchantId) {
      gross = moneyAdd(gross, inv.total);
      fees = moneyAdd(fees, inv.fees);
    }
  }
  let refImpact = moneyZero();
  for (const r of refunds) {
    refImpact = moneyAdd(refImpact, r.netMerchantImpact);
  }
  const net = moneySub(moneySub(gross, fees), refImpact);
  return { merchantId, grossTotal: gross, feeTotal: fees, refundTotal: refImpact, netPayout: net };
}

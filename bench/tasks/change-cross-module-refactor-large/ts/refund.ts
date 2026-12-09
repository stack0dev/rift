import { platformFee } from "./fee.ts";
import { type Invoice } from "./invoice.ts";
import { moneyMin, moneySub } from "./money.ts";

export interface RefundOutcome {
  refundId: string;
  invoiceId: string;
  refundAmount: number;
  feeClawback: number;
  netMerchantImpact: number;
}

export function computeRefund(refundId: string, inv: Invoice, requested: number): RefundOutcome {
  const amt = moneyMin(inv.paid, requested);
  const clawback = platformFee(amt);
  const impact = moneySub(amt, clawback);
  return { refundId, invoiceId: inv.invoiceId, refundAmount: amt, feeClawback: clawback, netMerchantImpact: impact };
}

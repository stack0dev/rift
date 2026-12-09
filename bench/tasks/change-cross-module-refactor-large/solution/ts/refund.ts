import { platformFee } from "./fee.ts";
import { type Invoice } from "./invoice.ts";
import { type Money, type Res, moneyMin, moneySub, ok } from "./money.ts";

export interface RefundOutcome {
  refundId: string;
  invoiceId: string;
  refundAmount: Money;
  feeClawback: Money;
  netMerchantImpact: Money;
}

export function computeRefund(refundId: string, inv: Invoice, requested: Money): Res<RefundOutcome> {
  const amt = moneyMin(inv.paid, requested);
  if (!amt.ok) return amt;
  const clawback = platformFee(amt.value);
  const impact = moneySub(amt.value, clawback);
  if (!impact.ok) return impact;
  return ok({
    refundId,
    invoiceId: inv.invoiceId,
    refundAmount: amt.value,
    feeClawback: clawback,
    netMerchantImpact: impact.value,
  });
}

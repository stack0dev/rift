import { currencyCode } from "./currency.ts";
import { type Invoice } from "./invoice.ts";
import { moneyFormat } from "./money.ts";
import { type PayoutBatch } from "./payout.ts";
import { type RefundOutcome } from "./refund.ts";

export function auditInvoice(inv: Invoice): string {
  return `AUDIT inv=${inv.invoiceId} total=${moneyFormat(inv.total)} fees=${moneyFormat(inv.fees)}`;
}

export function auditRefund(r: RefundOutcome): string {
  return `AUDIT ref=${r.refundId} amt=${moneyFormat(r.refundAmount)} impact=${moneyFormat(r.netMerchantImpact)}`;
}

export function auditPayout(p: PayoutBatch): string {
  const parts = p.byCurrency.map((row) => `${currencyCode(row.currency)}:${moneyFormat(row.netPayout)}`);
  return `AUDIT payout=${p.merchantId} [${parts.join(",")}]`;
}

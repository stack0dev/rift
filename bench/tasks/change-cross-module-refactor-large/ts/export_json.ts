import { type Invoice } from "./invoice.ts";
import { moneyFormat } from "./money.ts";
import { type PayoutBatch } from "./payout.ts";
import { type MerchantRollup } from "./report_merchant.ts";

export function formatInvoiceJson(inv: Invoice): string {
  return `{"invoice_id":"${inv.invoiceId}","total":"${moneyFormat(inv.total)}","fees":"${moneyFormat(inv.fees)}"}`;
}

export function formatPayoutJson(p: PayoutBatch): string {
  return `{"merchant_id":"${p.merchantId}","net_payout":"${moneyFormat(p.netPayout)}"}`;
}

export function formatRollupJson(r: MerchantRollup): string {
  return `{"merchant_id":"${r.merchantId}","net_revenue":"${moneyFormat(r.netRevenue)}"}`;
}

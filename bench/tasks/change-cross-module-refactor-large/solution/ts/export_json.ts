import { currencyCode } from "./currency.ts";
import { type Invoice } from "./invoice.ts";
import { moneyFormat } from "./money.ts";
import { type PayoutBatch } from "./payout.ts";
import { type MerchantRollup } from "./report_merchant.ts";

export function formatInvoiceJson(inv: Invoice): string {
  return `{"invoice_id":"${inv.invoiceId}","total":"${moneyFormat(inv.total)}","fees":"${moneyFormat(inv.fees)}"}`;
}

export function formatPayoutJson(p: PayoutBatch): string {
  const items = p.byCurrency.map(
    (row) => `{"currency":"${currencyCode(row.currency)}","net_payout":"${moneyFormat(row.netPayout)}"}`
  );
  return `{"merchant_id":"${p.merchantId}","payouts":[${items.join(",")}]}`;
}

export function formatRollupJson(r: MerchantRollup): string {
  const items = r.byCurrency.map(
    (row) =>
      `{"currency":"${currencyCode(row.currency)}","orders":${row.orderCount},"net_revenue":"${moneyFormat(row.netRevenue)}"}`
  );
  return `{"merchant_id":"${r.merchantId}","currencies":[${items.join(",")}]}`;
}

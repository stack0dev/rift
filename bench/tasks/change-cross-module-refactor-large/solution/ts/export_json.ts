import { currencyCode } from "./currency.ts";
import { type Invoice } from "./invoice.ts";
import { moneyFormat } from "./money.ts";
import { type PayoutBatch } from "./payout.ts";
import { type MerchantRollup } from "./report_merchant.ts";

export function formatInvoiceJson(inv: Invoice): string {
  return `{"invoice_id":${JSON.stringify(inv.invoiceId)},"total":${JSON.stringify(moneyFormat(inv.total))},"fees":${JSON.stringify(moneyFormat(inv.fees))}}`;
}

export function formatPayoutJson(p: PayoutBatch): string {
  const items = p.byCurrency.map(
    (row) => `{"currency":${JSON.stringify(currencyCode(row.currency))},"net_payout":${JSON.stringify(moneyFormat(row.netPayout))}}`
  );
  return `{"merchant_id":${JSON.stringify(p.merchantId)},"payouts":[${items.join(",")}]}`;
}

export function formatRollupJson(r: MerchantRollup): string {
  const items = r.byCurrency.map(
    (row) =>
      `{"currency":${JSON.stringify(currencyCode(row.currency))},"orders":${row.orderCount},"net_revenue":${JSON.stringify(moneyFormat(row.netRevenue))}}`
  );
  return `{"merchant_id":${JSON.stringify(r.merchantId)},"currencies":[${items.join(",")}]}`;
}

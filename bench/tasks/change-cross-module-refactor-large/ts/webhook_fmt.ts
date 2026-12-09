import { formatInvoiceJson, formatPayoutJson } from "./export_json.ts";
import { type Invoice } from "./invoice.ts";
import { moneyFormat } from "./money.ts";
import { type PayoutBatch } from "./payout.ts";
import { type RefundOutcome } from "./refund.ts";

export function formatInvoiceWebhook(inv: Invoice): string {
  return `EVENT invoice.created ${formatInvoiceJson(inv)}`;
}

export function formatRefundWebhook(r: RefundOutcome): string {
  return `EVENT refund.issued {"refund_id":"${r.refundId}","amount":"${moneyFormat(r.refundAmount)}"}`;
}

export function formatPayoutWebhook(p: PayoutBatch): string {
  return `EVENT payout.ready ${formatPayoutJson(p)}`;
}

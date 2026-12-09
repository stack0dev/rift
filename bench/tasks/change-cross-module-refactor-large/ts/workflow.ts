import { type Cart } from "./cart.ts";
import { type Coupon } from "./coupon.ts";
import { type Customer, customerWithinCredit } from "./customer.ts";
import { type Invoice, buildInvoice, invoiceMarkPaid, invoiceNetMerchant } from "./invoice.ts";
import { type Ledger, postEntry } from "./ledger.ts";
import { moneyAdd } from "./money.ts";
import { priceOrder } from "./pricing.ts";
import { prorateChange } from "./proration.ts";
import { type RefundOutcome, computeRefund } from "./refund.ts";
import { type Subscription } from "./subscription.ts";
import { type UsageRecord, overageCharge } from "./usage.ts";

export interface CheckoutResult {
  inv: Invoice;
  led: Ledger;
}

export function runCheckout(
  invoiceId: string,
  c: Cart,
  cust: Customer,
  cp: Coupon,
  led: Ledger
): { ok: true; value: CheckoutResult } | { ok: false; error: string } {
  const pb = priceOrder(c, cust, cp);
  if (!customerWithinCredit(cust, pb.total)) {
    return { ok: false, error: "credit limit exceeded" };
  }
  const inv0 = buildInvoice(invoiceId, c.orderId, c.merchantId, cust.id, pb);
  const inv1 = invoiceMarkPaid(inv0, pb.total);
  const led1 = postEntry(led, c.merchantId, invoiceId, invoiceNetMerchant(inv1));
  return { ok: true, value: { inv: inv1, led: led1 } };
}

export function runSubscriptionCycle(
  oldSub: Subscription,
  newSub: Subscription,
  daysLeft: number,
  totalDays: number,
  rec: UsageRecord
): number {
  return moneyAdd(prorateChange(oldSub, newSub, daysLeft, totalDays), overageCharge(newSub, rec));
}

export function runRefundFlow(
  refundId: string,
  inv: Invoice,
  requested: number,
  led: Ledger
): RefundOutcome {
  const r = computeRefund(refundId, inv, requested);
  postEntry(led, inv.merchantId, refundId, -r.netMerchantImpact);
  return r;
}

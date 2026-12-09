import { type Cart } from "./cart.ts";
import { type Coupon } from "./coupon.ts";
import { type Customer, customerWithinCredit } from "./customer.ts";
import { type Invoice, buildInvoice, invoiceMarkPaid, invoiceNetMerchant } from "./invoice.ts";
import { type Ledger, postEntry } from "./ledger.ts";
import { type Money, type Res, err, moneyAdd, moneyNew, ok } from "./money.ts";
import { priceOrder } from "./pricing.ts";
import { prorateChange } from "./proration.ts";
import { type RefundOutcome, computeRefund } from "./refund.ts";
import { type Subscription } from "./subscription.ts";
import { type UsageRecord, overageCharge } from "./usage.ts";

export interface CheckoutResult {
  inv: Invoice;
  led: Ledger;
}

export interface RefundFlowResult {
  outcome: RefundOutcome;
  led: Ledger;
}

export function runCheckout(
  invoiceId: string,
  c: Cart,
  cust: Customer,
  cp: Coupon,
  led: Ledger
): Res<CheckoutResult> {
  const pb = priceOrder(c, cust, cp);
  if (!pb.ok) return pb;
  const okCredit = customerWithinCredit(cust, pb.value.total);
  if (!okCredit.ok) return okCredit;
  if (!okCredit.value) return err("credit limit exceeded");
  const inv0 = buildInvoice(invoiceId, c.orderId, c.merchantId, cust.id, pb.value);
  const inv1 = invoiceMarkPaid(inv0, pb.value.total);
  if (!inv1.ok) return inv1;
  const net = invoiceNetMerchant(inv1.value);
  if (!net.ok) return net;
  const led1 = postEntry(led, c.merchantId, invoiceId, net.value);
  return ok({ inv: inv1.value, led: led1 });
}

export function runSubscriptionCycle(
  oldSub: Subscription,
  newSub: Subscription,
  daysLeft: number,
  totalDays: number,
  rec: UsageRecord
): Res<Money> {
  const pro = prorateChange(oldSub, newSub, daysLeft, totalDays);
  if (!pro.ok) return pro;
  return moneyAdd(pro.value, overageCharge(newSub, rec));
}

export function runRefundFlow(
  refundId: string,
  inv: Invoice,
  requested: Money,
  led: Ledger
): Res<RefundFlowResult> {
  const r = computeRefund(refundId, inv, requested);
  if (!r.ok) return r;
  const neg = moneyNew(-r.value.netMerchantImpact.amount, r.value.netMerchantImpact.currency);
  const led1 = postEntry(led, inv.merchantId, refundId, neg);
  return ok({ outcome: r.value, led: led1 });
}

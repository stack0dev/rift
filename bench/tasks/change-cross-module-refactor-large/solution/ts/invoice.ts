import { type Money, type Res, moneyAdd, moneySub, moneyZero, ok } from "./money.ts";
import { type PriceBreakdown } from "./pricing.ts";

export interface Invoice {
  invoiceId: string;
  orderId: string;
  merchantId: string;
  customerId: string;
  subtotal: Money;
  discountTotal: Money;
  taxTotal: Money;
  shippingCost: Money;
  total: Money;
  fees: Money;
  paid: Money;
}

export function buildInvoice(
  invoiceId: string,
  orderId: string,
  merchantId: string,
  customerId: string,
  pb: PriceBreakdown
): Invoice {
  return {
    invoiceId,
    orderId,
    merchantId,
    customerId,
    subtotal: pb.subtotal,
    discountTotal: pb.discountTotal,
    taxTotal: pb.taxTotal,
    shippingCost: pb.shippingCost,
    total: pb.total,
    fees: pb.fees,
    paid: moneyZero(pb.total.currency),
  };
}

export function invoiceMarkPaid(inv: Invoice, amount: Money): Res<Invoice> {
  const newPaid = moneyAdd(inv.paid, amount);
  if (!newPaid.ok) return newPaid;
  return ok({ ...inv, paid: newPaid.value });
}

export function invoiceBalanceDue(inv: Invoice): Res<Money> {
  return moneySub(inv.total, inv.paid);
}

export function invoiceNetMerchant(inv: Invoice): Res<Money> {
  return moneySub(inv.total, inv.fees);
}

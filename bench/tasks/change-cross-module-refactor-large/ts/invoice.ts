import { moneyAdd, moneySub, moneyZero } from "./money.ts";
import { type PriceBreakdown } from "./pricing.ts";

export interface Invoice {
  invoiceId: string;
  orderId: string;
  merchantId: string;
  customerId: string;
  subtotal: number;
  discountTotal: number;
  taxTotal: number;
  shippingCost: number;
  total: number;
  fees: number;
  paid: number;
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
    paid: moneyZero(),
  };
}

export function invoiceMarkPaid(inv: Invoice, amount: number): Invoice {
  return { ...inv, paid: moneyAdd(inv.paid, amount) };
}

export function invoiceBalanceDue(inv: Invoice): number {
  return moneySub(inv.total, inv.paid);
}

export function invoiceNetMerchant(inv: Invoice): number {
  return moneySub(inv.total, inv.fees);
}

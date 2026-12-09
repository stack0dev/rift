import { type Product, catalogLineTotal } from "./catalog.ts";
import { type Currency } from "./currency.ts";
import { type Money, type Res, moneyAdd, moneyZero, ok } from "./money.ts";

export interface CartLine {
  product: Product;
  qty: number;
}

export interface Cart {
  orderId: string;
  merchantId: string;
  currency: Currency;
  lines: CartLine[];
}

export function cartSubtotal(c: Cart): Res<Money> {
  let sum = moneyZero(c.currency);
  for (const line of c.lines) {
    const next = moneyAdd(sum, catalogLineTotal(line.product, line.qty));
    if (!next.ok) return next;
    sum = next.value;
  }
  return ok(sum);
}

export function cartTotalWeight(c: Cart): number {
  let w = 0;
  for (const line of c.lines) {
    w += line.product.weightG * line.qty;
  }
  return w;
}

export function cartItemCount(c: Cart): number {
  let n = 0;
  for (const line of c.lines) {
    n += line.qty;
  }
  return n;
}

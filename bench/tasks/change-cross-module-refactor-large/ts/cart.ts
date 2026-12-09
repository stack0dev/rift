import { type Product, catalogLineTotal } from "./catalog.ts";
import { moneyAdd, moneyZero } from "./money.ts";

export interface CartLine {
  product: Product;
  qty: number;
}

export interface Cart {
  orderId: string;
  merchantId: string;
  lines: CartLine[];
}

export function cartSubtotal(c: Cart): number {
  let sum = moneyZero();
  for (const line of c.lines) {
    sum = moneyAdd(sum, catalogLineTotal(line.product, line.qty));
  }
  return sum;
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

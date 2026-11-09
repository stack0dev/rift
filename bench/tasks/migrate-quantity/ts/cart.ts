import { parseQuantity } from "./quantity.ts";

export type Line = { sku: string; qty: number };
export type Cart = { lines: Line[] };

/** The cart with a line for `sku`. A bad quantity leaves the cart as it is. */
export function addLine(cart: Cart, sku: string, qtyText: string): Cart {
  const qty = parseQuantity(qtyText);
  if (qty < 0) {
    return cart;
  }
  return { lines: [...cart.lines, { sku, qty }] };
}

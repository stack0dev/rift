import { parseQuantity } from "./quantity.ts";
import { err, ok, type Result } from "./result.ts";

export type Line = { sku: string; qty: number };
export type Cart = { lines: Line[] };

/** The cart with a line for `sku`, or the quantity's error. */
export function addLine(cart: Cart, sku: string, qtyText: string): Result<Cart> {
  const qty = parseQuantity(qtyText);
  if (!qty.ok) {
    return err(`${sku}: ${qty.error}`);
  }
  return ok({ lines: [...cart.lines, { sku, qty: qty.value }] });
}

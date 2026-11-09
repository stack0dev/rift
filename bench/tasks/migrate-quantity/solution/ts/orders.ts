import { addLine, type Cart } from "./cart.ts";
import { err, ok, type Result } from "./result.ts";

/** A cart from lines of `sku,quantity`, or the first bad line's error. */
export function parseOrderLines(text: string): Result<Cart> {
  let cart: Cart = { lines: [] };
  const lines = text.split("\n");
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (line.trim() === "") {
      continue;
    }
    const comma = line.indexOf(",");
    if (comma < 0) {
      return err(`line ${i + 1}: expected sku,quantity`);
    }
    const next = addLine(cart, line.slice(0, comma).trim(), line.slice(comma + 1));
    if (!next.ok) {
      return err(`line ${i + 1}: ${next.error}`);
    }
    cart = next.value;
  }
  return ok(cart);
}

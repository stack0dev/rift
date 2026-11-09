import { addLine, type Cart } from "./cart.ts";

/** A cart from lines of `sku,quantity`. Bad lines are skipped. */
export function parseOrderLines(text: string): Cart {
  let cart: Cart = { lines: [] };
  for (const line of text.split("\n")) {
    if (line.trim() === "") {
      continue;
    }
    const comma = line.indexOf(",");
    if (comma < 0) {
      continue;
    }
    cart = addLine(cart, line.slice(0, comma).trim(), line.slice(comma + 1));
  }
  return cart;
}

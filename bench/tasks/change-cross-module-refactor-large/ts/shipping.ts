import { type Cart, cartTotalWeight } from "./cart.ts";
import { moneyAdd, moneyZero } from "./money.ts";

export interface ShippingQuote {
  method: string;
  cost: number;
}

export function freeShippingThreshold(): number {
  return 10000;
}

export function estimateShipping(c: Cart, discountedSub: number): ShippingQuote {
  if (discountedSub >= freeShippingThreshold()) {
    return { method: "free", cost: moneyZero() };
  }
  const w = cartTotalWeight(c);
  const base = 500;
  const extra = Math.trunc(w / 500) * 150;
  return { method: "standard", cost: moneyAdd(base, extra) };
}

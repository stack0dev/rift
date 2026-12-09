import { type Cart, cartTotalWeight } from "./cart.ts";
import { type Currency } from "./currency.ts";
import { type Money, type Res, ensureSameCurrency, moneyAdd, moneyNew, moneyZero, ok } from "./money.ts";

export interface ShippingQuote {
  method: string;
  cost: Money;
}

export function freeShippingThreshold(c: Currency): Money {
  if (c === "USD") return moneyNew(10000, c);
  if (c === "EUR") return moneyNew(9000, c);
  return moneyNew(15000, c);
}

export function estimateShipping(c: Cart, discountedSub: Money): Res<ShippingQuote> {
  const thresh = freeShippingThreshold(c.currency);
  const same = ensureSameCurrency(discountedSub, thresh);
  if (!same.ok) return same;
  if (discountedSub.amount >= thresh.amount) {
    return ok({ method: "free", cost: moneyZero(c.currency) });
  }
  const w = cartTotalWeight(c);
  const baseAmt = c.currency === "USD" ? 500 : c.currency === "EUR" ? 450 : 700;
  const stepAmt = c.currency === "USD" ? 150 : c.currency === "EUR" ? 120 : 200;
  const cost = moneyAdd(moneyNew(baseAmt, c.currency), moneyNew(Math.trunc(w / 500) * stepAmt, c.currency));
  if (!cost.ok) return cost;
  return ok({ method: "standard", cost: cost.value });
}

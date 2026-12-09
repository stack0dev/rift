import { type Currency } from "./currency.ts";
import { type Money, type Res, ensureSameCurrency, moneyNew, ok } from "./money.ts";

export function tierDiscountBps(name: string): number {
  if (name === "enterprise") return 1500;
  if (name === "pro") return 800;
  if (name === "starter") return 300;
  return 0;
}

export function tierMinSpend(name: string, c: Currency): Money {
  const base = name === "enterprise" ? 5000 : name === "pro" ? 2000 : 0;
  return moneyNew(base, c);
}

export function tierQualifies(name: string, subtotal: Money): Res<boolean> {
  const req = tierMinSpend(name, subtotal.currency);
  const same = ensureSameCurrency(subtotal, req);
  if (!same.ok) return same;
  return ok(subtotal.amount >= req.amount);
}

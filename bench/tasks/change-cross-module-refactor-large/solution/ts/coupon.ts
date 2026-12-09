import { type Currency } from "./currency.ts";
import { type Money, type Res, ensureSameCurrency, moneyAdd, moneyMin, moneyScaleBps, moneyZero, ok } from "./money.ts";

export interface Coupon {
  code: string;
  pctBps: number;
  flatOff: Money;
  minSpend: Money;
}

export function emptyCoupon(c: Currency): Coupon {
  return { code: "", pctBps: 0, flatOff: moneyZero(c), minSpend: moneyZero(c) };
}

export function applyCoupon(cp: Coupon, amount: Money): Res<Money> {
  if (cp.code === "") return ok(moneyZero(amount.currency));
  const c1 = ensureSameCurrency(amount, cp.minSpend);
  if (!c1.ok) return c1;
  const c2 = ensureSameCurrency(amount, cp.flatOff);
  if (!c2.ok) return c2;
  if (amount.amount < cp.minSpend.amount) return ok(moneyZero(amount.currency));
  const pct = moneyScaleBps(amount, cp.pctBps);
  const combined = moneyAdd(pct, cp.flatOff);
  if (!combined.ok) return combined;
  return moneyMin(amount, combined.value);
}

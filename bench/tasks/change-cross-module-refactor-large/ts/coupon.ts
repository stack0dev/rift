import { moneyAdd, moneyMin, moneyScaleBps, moneyZero } from "./money.ts";

export interface Coupon {
  code: string;
  pctBps: number;
  flatOff: number;
  minSpend: number;
}

export function emptyCoupon(): Coupon {
  return { code: "", pctBps: 0, flatOff: 0, minSpend: 0 };
}

export function applyCoupon(cp: Coupon, amount: number): number {
  if (cp.code === "" || amount < cp.minSpend) return moneyZero();
  const pct = moneyScaleBps(amount, cp.pctBps);
  const combined = moneyAdd(pct, cp.flatOff);
  return moneyMin(amount, combined);
}

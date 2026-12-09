import { moneyAdd, moneyMin, moneyScaleBps, moneySub, moneyZero } from "./money.ts";
import { tierDiscountBps, tierQualifies } from "./tier.ts";

export function computeTierDiscount(tierName: string, subtotal: number): number {
  if (!tierQualifies(tierName, subtotal)) return moneyZero();
  return moneyScaleBps(subtotal, tierDiscountBps(tierName));
}

export function applyFlatDiscount(subtotal: number, flat: number): number {
  return moneyMin(subtotal, flat);
}

export function totalDiscount(tierName: string, subtotal: number, flat: number): number {
  const td = computeTierDiscount(tierName, subtotal);
  const rem = moneySub(subtotal, td);
  const fd = applyFlatDiscount(rem, flat);
  return moneyAdd(td, fd);
}

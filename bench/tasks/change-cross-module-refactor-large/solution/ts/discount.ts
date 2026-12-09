import { type Money, type Res, moneyAdd, moneyMin, moneyScaleBps, moneySub, moneyZero, ok } from "./money.ts";
import { tierDiscountBps, tierQualifies } from "./tier.ts";

export function computeTierDiscount(tierName: string, subtotal: Money): Res<Money> {
  const qual = tierQualifies(tierName, subtotal);
  if (!qual.ok) return qual;
  if (!qual.value) return ok(moneyZero(subtotal.currency));
  return ok(moneyScaleBps(subtotal, tierDiscountBps(tierName)));
}

export function applyFlatDiscount(subtotal: Money, flat: Money): Res<Money> {
  return moneyMin(subtotal, flat);
}

export function totalDiscount(tierName: string, subtotal: Money, flat: Money): Res<Money> {
  const td = computeTierDiscount(tierName, subtotal);
  if (!td.ok) return td;
  const rem = moneySub(subtotal, td.value);
  if (!rem.ok) return rem;
  const fd = applyFlatDiscount(rem.value, flat);
  if (!fd.ok) return fd;
  return moneyAdd(td.value, fd.value);
}

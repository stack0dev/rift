import { type Cart, cartSubtotal } from "./cart.ts";
import { type Coupon, applyCoupon } from "./coupon.ts";
import { type Customer } from "./customer.ts";
import { computeTierDiscount } from "./discount.ts";
import { totalFees } from "./fee.ts";
import { type Money, type Res, moneyAdd, moneySub, ok } from "./money.ts";
import { estimateShipping } from "./shipping.ts";
import { computeCartTax } from "./tax.ts";
import { tierDiscountBps, tierQualifies } from "./tier.ts";

export interface PriceBreakdown {
  subtotal: Money;
  discountTotal: Money;
  taxTotal: Money;
  shippingCost: Money;
  total: Money;
  fees: Money;
}

export function priceOrder(c: Cart, cust: Customer, cp: Coupon): Res<PriceBreakdown> {
  const sub = cartSubtotal(c);
  if (!sub.ok) return sub;
  const td = computeTierDiscount(cust.tier, sub.value);
  if (!td.ok) return td;
  const afterTier = moneySub(sub.value, td.value);
  if (!afterTier.ok) return afterTier;
  const cd = applyCoupon(cp, afterTier.value);
  if (!cd.ok) return cd;
  const discTotal = moneyAdd(td.value, cd.value);
  if (!discTotal.ok) return discTotal;
  const discounted = moneySub(sub.value, discTotal.value);
  if (!discounted.ok) return discounted;
  const qual = tierQualifies(cust.tier, sub.value);
  if (!qual.ok) return qual;
  const effBps = qual.value ? tierDiscountBps(cust.tier) : 0;
  const taxAmt = computeCartTax(c, effBps);
  if (!taxAmt.ok) return taxAmt;
  const ship = estimateShipping(c, discounted.value);
  if (!ship.ok) return ship;
  const noShip = moneyAdd(discounted.value, taxAmt.value);
  if (!noShip.ok) return noShip;
  const total = moneyAdd(noShip.value, ship.value.cost);
  if (!total.ok) return total;
  const fees = totalFees(total.value);
  if (!fees.ok) return fees;
  return ok({
    subtotal: sub.value,
    discountTotal: discTotal.value,
    taxTotal: taxAmt.value,
    shippingCost: ship.value.cost,
    total: total.value,
    fees: fees.value,
  });
}

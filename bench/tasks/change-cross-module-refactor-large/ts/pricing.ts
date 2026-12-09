import { type Cart, cartSubtotal } from "./cart.ts";
import { type Coupon, applyCoupon } from "./coupon.ts";
import { type Customer } from "./customer.ts";
import { computeTierDiscount } from "./discount.ts";
import { totalFees } from "./fee.ts";
import { moneyAdd, moneySub } from "./money.ts";
import { estimateShipping } from "./shipping.ts";
import { computeCartTax } from "./tax.ts";
import { tierDiscountBps, tierQualifies } from "./tier.ts";

export interface PriceBreakdown {
  subtotal: number;
  discountTotal: number;
  taxTotal: number;
  shippingCost: number;
  total: number;
  fees: number;
}

export function priceOrder(c: Cart, cust: Customer, cp: Coupon): PriceBreakdown {
  const sub = cartSubtotal(c);
  const td = computeTierDiscount(cust.tier, sub);
  const afterTier = moneySub(sub, td);
  const cd = applyCoupon(cp, afterTier);
  const discTotal = moneyAdd(td, cd);
  const discounted = moneySub(sub, discTotal);
  const effBps = tierQualifies(cust.tier, sub) ? tierDiscountBps(cust.tier) : 0;
  const taxAmt = computeCartTax(c, effBps);
  const ship = estimateShipping(c, discounted);
  const total = moneyAdd(moneyAdd(discounted, taxAmt), ship.cost);
  const fees = totalFees(total);
  return { subtotal: sub, discountTotal: discTotal, taxTotal: taxAmt, shippingCost: ship.cost, total, fees };
}

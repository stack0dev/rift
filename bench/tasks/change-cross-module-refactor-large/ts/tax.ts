import { type Cart, type CartLine } from "./cart.ts";
import { catalogLineTotal } from "./catalog.ts";
import { moneyAdd, moneyScaleBps, moneySub, moneyZero } from "./money.ts";

export function computeLineTax(line: CartLine, discountBps: number): number {
  const gross = catalogLineTotal(line.product, line.qty);
  const disc = moneyScaleBps(gross, discountBps);
  const taxable = moneySub(gross, disc);
  return moneyScaleBps(taxable, line.product.taxBps);
}

export function computeCartTax(c: Cart, discountBps: number): number {
  let total = moneyZero();
  for (const line of c.lines) {
    total = moneyAdd(total, computeLineTax(line, discountBps));
  }
  return total;
}

import { type Cart, type CartLine } from "./cart.ts";
import { catalogLineTotal } from "./catalog.ts";
import { type Money, type Res, moneyAdd, moneyScaleBps, moneySub, moneyZero, ok } from "./money.ts";

export function computeLineTax(line: CartLine, discountBps: number): Res<Money> {
  const gross = catalogLineTotal(line.product, line.qty);
  const disc = moneyScaleBps(gross, discountBps);
  const taxable = moneySub(gross, disc);
  if (!taxable.ok) return taxable;
  return ok(moneyScaleBps(taxable.value, line.product.taxBps));
}

export function computeCartTax(c: Cart, discountBps: number): Res<Money> {
  let total = moneyZero(c.currency);
  for (const line of c.lines) {
    const lt = computeLineTax(line, discountBps);
    if (!lt.ok) return lt;
    const next = moneyAdd(total, lt.value);
    if (!next.ok) return next;
    total = next.value;
  }
  return ok(total);
}

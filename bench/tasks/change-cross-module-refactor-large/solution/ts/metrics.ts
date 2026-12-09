import { type Currency, currencyEq } from "./currency.ts";
import { type Invoice, invoiceNetMerchant } from "./invoice.ts";
import { type Money, type Res, moneyAdd, moneyNew, moneyZero, ok } from "./money.ts";

export function computeAovIn(invoices: Invoice[], c: Currency): Res<Money> {
  let sum = moneyZero(c);
  let count = 0;
  for (const inv of invoices) {
    if (currencyEq(inv.total.currency, c)) {
      const next = moneyAdd(sum, inv.total);
      if (!next.ok) return next;
      sum = next.value;
      count += 1;
    }
  }
  if (count === 0) return ok(moneyZero(c));
  return ok(moneyNew(Math.trunc(sum.amount / count), c));
}

export function computeNetRevenueIn(invoices: Invoice[], c: Currency): Res<Money> {
  let sum = moneyZero(c);
  for (const inv of invoices) {
    if (currencyEq(inv.total.currency, c)) {
      const net = invoiceNetMerchant(inv);
      if (!net.ok) return net;
      const next = moneyAdd(sum, net.value);
      if (!next.ok) return next;
      sum = next.value;
    }
  }
  return ok(sum);
}

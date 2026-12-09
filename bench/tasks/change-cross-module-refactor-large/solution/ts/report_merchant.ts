import { type Currency, allCurrencies, currencyEq } from "./currency.ts";
import { type Invoice } from "./invoice.ts";
import { type Money, type Res, moneyAdd, moneySub, moneyZero, ok } from "./money.ts";

export interface CurrencyRollup {
  currency: Currency;
  orderCount: number;
  grossRevenue: Money;
  totalFees: Money;
  netRevenue: Money;
}

export interface MerchantRollup {
  merchantId: string;
  byCurrency: CurrencyRollup[];
}

export function buildMerchantRollup(merchantId: string, invoices: Invoice[]): Res<MerchantRollup> {
  const byCurrency: CurrencyRollup[] = [];
  for (const c of allCurrencies()) {
    let count = 0;
    let gross = moneyZero(c);
    let fees = moneyZero(c);
    for (const inv of invoices) {
      if (inv.merchantId === merchantId && currencyEq(inv.total.currency, c)) {
        count += 1;
        const g = moneyAdd(gross, inv.total);
        if (!g.ok) return g;
        gross = g.value;
        const f = moneyAdd(fees, inv.fees);
        if (!f.ok) return f;
        fees = f.value;
      }
    }
    if (count > 0) {
      const net = moneySub(gross, fees);
      if (!net.ok) return net;
      byCurrency.push({ currency: c, orderCount: count, grossRevenue: gross, totalFees: fees, netRevenue: net.value });
    }
  }
  return ok({ merchantId, byCurrency });
}

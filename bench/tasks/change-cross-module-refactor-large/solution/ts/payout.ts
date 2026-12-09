import { type Currency, allCurrencies, currencyEq } from "./currency.ts";
import { type Invoice, invoiceNetMerchant } from "./invoice.ts";
import { type Money, type Res, moneyAdd, moneySub, moneyZero, ok } from "./money.ts";
import { type RefundOutcome } from "./refund.ts";

export interface CurrencyPayout {
  currency: Currency;
  grossTotal: Money;
  feeTotal: Money;
  refundTotal: Money;
  netPayout: Money;
}

export interface PayoutBatch {
  merchantId: string;
  byCurrency: CurrencyPayout[];
}

export function buildPayoutBatch(merchantId: string, invoices: Invoice[], refunds: RefundOutcome[]): Res<PayoutBatch> {
  const byCurrency: CurrencyPayout[] = [];
  for (const c of allCurrencies()) {
    let found = false;
    let gross = moneyZero(c);
    let fees = moneyZero(c);
    for (const inv of invoices) {
      if (inv.merchantId === merchantId && currencyEq(inv.total.currency, c)) {
        found = true;
        const g = moneyAdd(gross, inv.total);
        if (!g.ok) return g;
        gross = g.value;
        const f = moneyAdd(fees, inv.fees);
        if (!f.ok) return f;
        fees = f.value;
      }
    }
    let refImpact = moneyZero(c);
    for (const r of refunds) {
      if (currencyEq(r.netMerchantImpact.currency, c)) {
        const belongs = invoices.some((inv) => inv.invoiceId === r.invoiceId && inv.merchantId === merchantId);
        if (belongs) {
          found = true;
          const ri = moneyAdd(refImpact, r.netMerchantImpact);
          if (!ri.ok) return ri;
          refImpact = ri.value;
        }
      }
    }
    if (found) {
      const af = moneySub(gross, fees);
      if (!af.ok) return af;
      const net = moneySub(af.value, refImpact);
      if (!net.ok) return net;
      byCurrency.push({ currency: c, grossTotal: gross, feeTotal: fees, refundTotal: refImpact, netPayout: net.value });
    }
  }
  return ok({ merchantId, byCurrency });
}

export function settleSingleCurrency(merchantId: string, target: Currency, invoices: Invoice[]): Res<Money> {
  let sum = moneyZero(target);
  for (const inv of invoices) {
    if (inv.merchantId === merchantId) {
      const net = invoiceNetMerchant(inv);
      if (!net.ok) return net;
      const next = moneyAdd(sum, net.value);
      if (!next.ok) return next;
      sum = next.value;
    }
  }
  return ok(sum);
}

import { type Currency } from "./currency.ts";
import { type Money, type Res, moneyAdd, moneyNew, moneyScaleBps } from "./money.ts";

export function platformFee(gross: Money): Money {
  return moneyScaleBps(gross, 250);
}

export function fixedProcessingFee(c: Currency): Money {
  if (c === "USD") return moneyNew(30, c);
  if (c === "EUR") return moneyNew(25, c);
  return moneyNew(40, c);
}

export function processingFee(gross: Money): Res<Money> {
  return moneyAdd(moneyScaleBps(gross, 290), fixedProcessingFee(gross.currency));
}

export function totalFees(gross: Money): Res<Money> {
  const pf = platformFee(gross);
  const proc = processingFee(gross);
  if (!proc.ok) return proc;
  return moneyAdd(pf, proc.value);
}

import { moneyAdd, moneyScaleBps } from "./money.ts";

export function platformFee(gross: number): number {
  return moneyScaleBps(gross, 250);
}

export function processingFee(gross: number): number {
  return moneyAdd(moneyScaleBps(gross, 290), 30);
}

export function totalFees(gross: number): number {
  return moneyAdd(platformFee(gross), processingFee(gross));
}

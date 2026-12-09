import { moneyMul, moneyScaleBps, moneySub } from "./money.ts";

export interface Plan {
  planId: string;
  monthlyPrice: number;
  includedUnits: number;
  overageUnitPrice: number;
}

export interface Subscription {
  subId: string;
  customerId: string;
  plan: Plan;
  seats: number;
}

export function recurringCharge(sub: Subscription): number {
  return moneyMul(sub.plan.monthlyPrice, sub.seats);
}

export function annualChargeDiscounted(sub: Subscription): number {
  const gross = moneyMul(recurringCharge(sub), 12);
  const disc = moneyScaleBps(gross, 1500);
  return moneySub(gross, disc);
}

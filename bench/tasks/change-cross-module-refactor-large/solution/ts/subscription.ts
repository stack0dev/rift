import { type Money, type Res, moneyMul, moneyScaleBps, moneySub } from "./money.ts";

export interface Plan {
  planId: string;
  monthlyPrice: Money;
  includedUnits: number;
  overageUnitPrice: Money;
}

export interface Subscription {
  subId: string;
  customerId: string;
  plan: Plan;
  seats: number;
}

export function recurringCharge(sub: Subscription): Money {
  return moneyMul(sub.plan.monthlyPrice, sub.seats);
}

export function annualChargeDiscounted(sub: Subscription): Res<Money> {
  const gross = moneyMul(recurringCharge(sub), 12);
  const disc = moneyScaleBps(gross, 1500);
  return moneySub(gross, disc);
}

import { type Money, moneyMul } from "./money.ts";
import { type Subscription } from "./subscription.ts";

export interface UsageRecord {
  subId: string;
  unitsUsed: number;
}

export function overageUnits(sub: Subscription, rec: UsageRecord): number {
  const allowed = sub.plan.includedUnits * sub.seats;
  return rec.unitsUsed <= allowed ? 0 : rec.unitsUsed - allowed;
}

export function overageCharge(sub: Subscription, rec: UsageRecord): Money {
  return moneyMul(sub.plan.overageUnitPrice, overageUnits(sub, rec));
}

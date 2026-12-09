import { moneySub } from "./money.ts";
import { type Subscription, recurringCharge } from "./subscription.ts";

export function prorateChange(oldSub: Subscription, newSub: Subscription, daysLeft: number, totalDays: number): number {
  const diff = moneySub(recurringCharge(newSub), recurringCharge(oldSub));
  return Math.trunc((diff * daysLeft) / totalDays);
}

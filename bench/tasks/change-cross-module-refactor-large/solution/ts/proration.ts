import { type Money, type Res, moneyNew, moneySub, ok } from "./money.ts";
import { type Subscription, recurringCharge } from "./subscription.ts";

export function prorateChange(
  oldSub: Subscription,
  newSub: Subscription,
  daysLeft: number,
  totalDays: number
): Res<Money> {
  const diff = moneySub(recurringCharge(newSub), recurringCharge(oldSub));
  if (!diff.ok) return diff;
  return ok(moneyNew(Math.trunc((diff.value.amount * daysLeft) / totalDays), diff.value.currency));
}

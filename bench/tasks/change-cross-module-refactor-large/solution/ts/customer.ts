import { type Currency, currencyEq } from "./currency.ts";
import { type Money, type Res, ensureSameCurrency, err, moneyFormat, ok } from "./money.ts";

export interface Customer {
  id: string;
  tier: string;
  currency: Currency;
  creditLimit: Money;
  minOrder: Money;
}

export function makeCustomer(
  id: string,
  tier: string,
  currency: Currency,
  creditLimit: Money,
  minOrder: Money
): Res<Customer> {
  if (!currencyEq(currency, creditLimit.currency) || !currencyEq(currency, minOrder.currency)) {
    return err("customer currency mismatch");
  }
  return ok({ id, tier, currency, creditLimit, minOrder });
}

export function customerWithinCredit(c: Customer, amount: Money): Res<boolean> {
  const same = ensureSameCurrency(c.creditLimit, amount);
  if (!same.ok) return same;
  return ok(amount.amount <= c.creditLimit.amount);
}

export function customerMeetsMin(c: Customer, subtotal: Money): Res<boolean> {
  const same = ensureSameCurrency(c.minOrder, subtotal);
  if (!same.ok) return same;
  return ok(subtotal.amount >= c.minOrder.amount);
}

export function customerSummary(c: Customer): string {
  return `${c.id}(${c.tier},limit=${moneyFormat(c.creditLimit)})`;
}

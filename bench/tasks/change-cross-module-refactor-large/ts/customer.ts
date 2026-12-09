import { moneyFormat } from "./money.ts";

export interface Customer {
  id: string;
  tier: string;
  creditLimit: number;
  minOrder: number;
}

export function makeCustomer(id: string, tier: string, creditLimit: number, minOrder: number): Customer {
  return { id, tier, creditLimit, minOrder };
}

export function customerWithinCredit(c: Customer, amount: number): boolean {
  return amount <= c.creditLimit;
}

export function customerMeetsMin(c: Customer, subtotal: number): boolean {
  return subtotal >= c.minOrder;
}

export function customerSummary(c: Customer): string {
  return `${c.id}(${c.tier},limit=${moneyFormat(c.creditLimit)})`;
}

import { type Money, moneyFormat, moneyMul } from "./money.ts";

export interface Product {
  sku: string;
  unitPrice: Money;
  taxBps: number;
  weightG: number;
}

export function makeProduct(sku: string, unitPrice: Money, taxBps: number, weightG: number): Product {
  return { sku, unitPrice, taxBps, weightG };
}

export function catalogLineTotal(p: Product, qty: number): Money {
  return moneyMul(p.unitPrice, qty);
}

export function catalogLabel(p: Product): string {
  return `${p.sku}@${moneyFormat(p.unitPrice)}`;
}

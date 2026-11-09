import { totalCents, type Line } from "./pricing.ts";

const carts: Line[][] = [
  [],
  [{ sku: "a", unitCents: 1000, qty: 1 }],
  [{ sku: "a", unitCents: 4999, qty: 1 }],
  [{ sku: "a", unitCents: 2500, qty: 2 }],
  [{ sku: "a", unitCents: 5277, qty: 1 }],
  [{ sku: "a", unitCents: 9475, qty: 1 }],
  [{ sku: "a", unitCents: 9476, qty: 1 }, { sku: "b", unitCents: 0, qty: 3 }],
  [{ sku: "a", unitCents: 3333, qty: 3 }, { sku: "b", unitCents: 1, qty: 0 }],
  [{ sku: "a", unitCents: 10000, qty: 1 }],
];
for (const c of carts) {
  console.log(totalCents(c));
}

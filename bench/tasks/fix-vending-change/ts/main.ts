import { describeCoins, describeMachine, sell } from "./vending.ts";
import type { Machine } from "./vending.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
let machine: Machine = {
  coins: [{ value: 200, count: 0 }, { value: 100, count: 1 }, { value: 50, count: 1 }, { value: 20, count: 3 }, { value: 10, count: 0 }],
  products: [{ id: "water", priceCents: 140, stock: 2 }, { id: "nuts", priceCents: 90, stock: 1 }],
};
const sales: Array<[string, number[]]> = [["nuts", [100]], ["water", [200]], ["water", [100, 50]]];
for (const [product, inserted] of sales) {
  const result = sell(machine, product, inserted);
  if (result.ok) {
    machine = result.machine;
    console.log(`${product}: sold, change ${describeCoins(result.change)}`);
  } else {
    console.log(`${product}: refused ${result.reason}`);
  }
  console.log(`  ${describeMachine(machine)}`);
}

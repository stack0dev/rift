import { coinTotal, describeCoins, describeMachine, makeChange, sell } from "./vending.ts";
import type { CoinCount, Machine } from "./vending.ts";

// "50x1 20x3" -> coins, in the order written (highest value first)
function coins(text: string): CoinCount[] {
  return text.split(" ").filter((w) => w.length > 0).map((w) => {
    const parts = w.split("x");
    return { value: Number(parts[0]), count: Number(parts[1]) };
  });
}

console.log("== change");
const changeCases: Array<[string, number]> = [
  ["200x1 100x1 50x1 20x3 10x0", 60],
  ["200x1 100x1 50x1 20x3 10x0", 0],
  ["200x1 100x1 50x1 20x3 10x0", 10],
  ["200x1 100x1 50x1 20x3 10x0", 110],
  ["200x1 100x1 50x1 20x3 10x0", 160],
  ["200x1 100x1 50x1 20x3 10x0", 410],
  ["200x1 100x1 50x1 20x3 10x0", 420],
  ["200x0 100x0 50x3 20x4 10x1", 80],
  ["200x0 100x0 50x3 20x4 10x1", 90],
  ["200x0 100x0 50x3 20x4 10x1", 130],
  ["200x0 100x0 50x3 20x4 10x1", 240],
  ["200x0 100x0 50x3 20x4 10x1", 230],
  ["25x1 10x3 1x10", 30],
  ["25x1 10x3 1x10", 31],
  ["25x1 10x2 1x10", 30],
  ["25x4 10x10 1x4", 80],
  ["25x4 10x10 1x4", 99],
  ["25x4 10x10 1x3", 99],
  ["25x3 10x0 5x0 1x100", 40],
  ["40x2 25x2 10x2 5x2", 50],
  ["40x2 25x2 10x2 5x2", 65],
  ["40x2 25x2 10x2 5x2", 90],
  ["40x2 25x2 10x2 5x2", 100],
  ["40x2 25x2 10x2 5x2", 160],
  ["40x2 25x2 10x2 5x2", 165],
  ["40x2 25x2 10x2 5x2", 3],
  ["40x1 25x4 10x0 5x1", 75],
  ["40x1 25x4 10x0 5x1", 80],
  ["12x2 9x3 4x3 1x2", 18],
  ["12x2 9x3 4x3 1x2", 16],
  ["12x2 9x3 4x3 1x2", 21],
  ["12x2 9x3 4x3 1x2", 22],
  ["12x2 9x3 4x3 1x2", 65],
  ["12x2 9x3 4x3 1x2", 66],
  ["12x2 9x3 4x3 1x0", 7],
  ["7x5", 21],
  ["7x2", 21],
  ["7x5", 20],
  ["30x3 20x3 15x3", 60],
  ["30x1 20x3 15x4", 60],
  ["30x0 20x1 15x4", 60],
  ["30x1 20x1 15x4", 65],
  ["200x9 100x9 50x9 20x9 10x9 5x9", 485],
  ["200x0 100x2 50x1 20x9 10x0 5x9", 485],
  ["200x2 100x0 50x0 20x4 10x9 5x1", 485],
];
for (const [held, amount] of changeCases) {
  const result = makeChange(coins(held), amount);
  let text = "cannot";
  if (result.ok) {
    const number = result.coins.reduce((sum, coin) => sum + coin.count, 0);
    const exact = coinTotal(result.coins) === amount ? "" : " WRONG TOTAL";
    text = `${describeCoins(result.coins)} (${number} coins)${exact}`;
  }
  console.log(`[${held}] ${amount}: ${text}`);
}

console.log("== sales");
let machine: Machine = {
  coins: coins("200x0 100x1 50x1 20x3 10x0"),
  products: [{ id: "water", priceCents: 140, stock: 3 }, { id: "nuts", priceCents: 90, stock: 1 }, { id: "gum", priceCents: 60, stock: 5 }],
};
const sales: Array<[string, number[]]> = [
  ["water", [200]], ["nuts", [100]], ["nuts", [100]], ["tea", [100]], ["gum", [50]], ["gum", [50, 5]], ["tea", [3]],
  ["gum", [20, 20, 20]], ["gum", [100]], ["water", [200]], ["water", [100, 20, 20]], ["gum", [200]], ["gum", [50, 10]],
  ["gum", [50, 20]], ["water", [200, 200]], ["gum", [10, 10, 10, 10, 10, 10, 10]], ["gum", [100]], ["gum", []], ["nuts", [1]],
];
for (const [product, inserted] of sales) {
  const before = describeMachine(machine);
  const result = sell(machine, product, inserted);
  if (result.ok) {
    machine = result.machine;
    console.log(`${product} [${inserted.join(",")}]: sold, change ${describeCoins(result.change)}`);
  } else {
    console.log(`${product} [${inserted.join(",")}]: refused ${result.reason}${describeMachine(machine) === before ? "" : " (machine changed)"}`);
  }
  console.log(`  ${describeMachine(machine)}`);
}

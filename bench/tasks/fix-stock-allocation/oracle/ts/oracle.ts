import { allocate, renderResult, combineItems, usableLots, handlingOrder } from "./allocation.ts";
import { parseOrders, parseStock, availableBySku } from "./stock.ts";

const TODAY = "2024-06-01";

function scenario(name: string, stockText: string, ordersText: string, today: string = TODAY): void {
  console.log(`== ${name}`);
  const stock = parseStock(stockText);
  const orders = parseOrders(ordersText);
  const before = JSON.stringify([stock, orders]);
  const result = allocate(stock, orders, today);
  console.log(renderResult(result));
  if (JSON.stringify([stock, orders]) !== before) {
    console.log("(input changed)");
  }
  const left = [...availableBySku(result.remaining).entries()].map(([sku, n]) => `${sku}=${n}`).join(" ");
  console.log(`left: ${left}`);
}

const DAIRY = `
lot L1 milk north 10 2024-06-10
lot L2 milk north 10 2024-06-05
lot L3 milk south 20 2024-06-20
lot L4 salt north 50 -
lot L5 salt south 5 2024-09-01
lot L6 salt south 8 -
lot L7 salt north 4 2024-07-01
`;

scenario("duplicate lines", DAIRY, `
order B priority 1 partial
item milk 12
item milk 3
`);

scenario("duplicate lines, not partial, exactly all", DAIRY, `
order B priority 1
item milk 30
item salt 1
item milk 10
`);

scenario("duplicate lines, not partial, one too many", DAIRY, `
order B priority 1
item milk 30
item salt 1
item milk 11
order C priority 2
item milk 1
`);

scenario("dated lots before undated", DAIRY, `
order A priority 1
item salt 6
order B priority 1
item salt 4
order C priority 1
item salt 55
`);

scenario("preferred warehouse", DAIRY, `
order A priority 1 prefer south
item milk 25
item salt 14
order B priority 1 prefer north
item salt 5
order C priority 1 prefer west
item milk 3
`);

scenario("rejected order leaves the stock alone", `
lot A1 apple east 10 2024-06-30
lot A2 apple east 10 2024-07-30
lot B1 bread east 3 2024-06-03
lot C1 corn east 7 -
`, `
order BIG priority 1
item apple 15
item bread 5
item corn 7
order S1 priority 2
item apple 20
order S2 priority 2
item corn 7
item bread 3
`);

scenario("rejected on the first sku and on the last sku", `
lot A1 apple east 4 -
lot B1 bread east 4 -
lot C1 corn east 4 -
`, `
order FIRST priority 1
item apple 5
item bread 1
item corn 1
order LAST priority 2
item apple 1
item bread 1
item corn 5
order MID priority 3
item apple 4
item bread 5
item corn 4
order OK priority 4
item corn 4
item bread 4
item apple 4
order LATE priority 5 partial
item apple 1
`);

scenario("partial orders", `
lot A1 apple east 4 -
lot B1 bread east 2 -
`, `
order P1 priority 3 partial
item apple 3
item bread 5
item corn 2
order P2 priority 3 partial
item bread 1
item corn 1
order P3 priority 3 partial
item apple 1
order P4 priority 3 partial
item apple 1
item bread 1
`);

scenario("priority and placing order", `
lot A1 apple east 5 -
`, `
order LOW priority 9
item apple 3
order MID-1 priority 5
item apple 2
order HIGH priority 1
item apple 2
order MID-2 priority 5
item apple 2
`);

scenario("expiry on and around today", `
lot E1 eggs east 5 2024-05-31
lot E2 eggs east 5 2024-06-01
lot E3 eggs east 5 2024-06-02
lot E4 eggs east 5 -
lot E5 eggs west 5 2024-06-02
`, `
order A priority 1 partial
item eggs 12
order B priority 2 partial
item eggs 12
`);

scenario("expiry order with ties and gaps", `
lot T1 tea east 2 2025-01-01
lot T2 tea east 2 -
lot T3 tea west 2 2024-12-31
lot T4 tea west 2 2025-01-01
lot T5 tea east 0 2024-06-15
lot T6 tea east 2 -
lot T7 tea west 2 2024-10-10
lot T8 tea east 2 2024-10-09
`, `
order A priority 1
item tea 3
order B priority 1 prefer west
item tea 5
order C priority 1 partial
item tea 9
`);

scenario("no orders", DAIRY, "");
scenario("no stock", "", `
order A priority 1
item milk 1
order B priority 1 partial
item milk 1
`);

console.log("== parts");
const orders = parseOrders(`
order X priority 2
item pear 2
item apple 1
item pear 5
item fig 1
item apple 1
order Y priority 1
item kiwi 1
`);
console.log(JSON.stringify(combineItems(orders[0])));
console.log(handlingOrder(orders).map((order) => order.orderId).join(" "));
console.log(usableLots(parseStock(DAIRY), "salt", TODAY, undefined).map((lot) => lot.lotId).join(" "));
console.log(usableLots(parseStock(DAIRY), "salt", "2024-07-01", "south").map((lot) => lot.lotId).join(" "));
console.log(usableLots(parseStock(DAIRY), "milk", "2024-06-09", "south").map((lot) => lot.lotId).join(" "));

console.log("== invalid");
const invalid: Array<() => unknown> = [
  () => parseStock("lot L1 milk north ten -"),
  () => parseStock("lot L1 milk north 1 -\nlot L1 milk north 1 -"),
  () => parseStock("lot L1 milk north 1 tomorrow"),
  () => parseOrders("item milk 1"),
  () => parseOrders("order A priority 1\nitem milk 0"),
  () => parseOrders("order A priority 1 rush"),
  () => parseOrders("order A priority 1\norder A priority 2"),
];
invalid.forEach((run, index) => {
  try {
    run();
    console.log(`${index + 1}: accepted`);
  } catch {
    console.log(`${index + 1}: refused`);
  }
});

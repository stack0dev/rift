import { allocate, renderResult } from "./allocation.ts";
import { parseOrders, parseStock } from "./stock.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const stock = parseStock(`
lot L1 milk north 10 2024-06-10
lot L2 milk north 10 2024-06-05
lot L3 milk south 20 2024-06-20
lot L4 salt north 50 -
lot L5 salt south 5 2024-09-01
`);

const orders = parseOrders(`
order A priority 2 prefer south
item milk 15
item salt 10
order B priority 1 partial
item milk 12
item milk 3
`);

console.log(renderResult(allocate(stock, orders, "2024-06-01")));

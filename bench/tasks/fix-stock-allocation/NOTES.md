# fix-stock-allocation

Kind: fix a bug from a report. Domain: inventory (allocating stock lots to orders). Difficulty: hard. Two source files plus `main.ts`.

Faults, all in `allocation.ts`:

1. `combineItems` stores the quantity of the last item line for a sku instead of adding the lines (rule 2).
2. `compareLots` treats a missing expiry date as the empty string, which sorts before every date, so lots that never expire are used first. Rule 4 puts them last.
3. `allocateOrder` takes stock sku by sku. When an order that does not allow partial delivery fails on a later sku, it returns "rejected" with no picks but leaves the lots already reduced (rule 6). Later orders then see less stock.

Why it is hard: fault 3 does not show in the rejected order's own result, only in later orders and in the remaining stock, and a fix that checks totals before taking must respect expiry (rule 3) to agree with the taking code. The solution snapshots the lot quantities and restores them.

`renderResult` ends with a "to order" section (the quantity short per sku over all orders, from `shortageBySku`); it has no fault of its own but shows fault 1 and fault 3 a second time. `stock.ts` (the parsers) has no fault. The check runs 13 scenarios through `parseStock`, `parseOrders`, `allocate`, `renderResult` and prints remaining stock per sku and whether the inputs were changed (rule 9). It also prints `combineItems`, `handlingOrder` and `usableLots` results and checks that 7 bad inputs are refused. Dates are compared as text in YYYY-MM-DD form, which orders them correctly.

One line of `expected.txt` ("left: " in the "no stock" scenario) ends with a space.

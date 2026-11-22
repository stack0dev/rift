The warehouse team has reported three problems with the nightly stock allocation.

- A customer ordered the same product on two lines of one order, 12 units and 3 units. The order was allocated 3 units and marked as filled.
- Salt that never expires is being picked before salt lots that have an expiry date, and the dated lots are then written off.
- On a night when one large order was rejected because one of its products was short, several later orders for its other products were reported short too, although the stock was on the shelf. The rejected order had no picks, so nothing should have been taken for it.

The allocation rules are in the comment at the top of `allocation.ts`, and the input formats are described in `stock.ts`. Make the allocation follow the rules in every case. Keep the exported names, their parameters and results, and the rendered text format as they are. You can run a sample with `node --experimental-strip-types --no-warnings main.ts`.

In Rift: the files are `allocation.rift`, `stock.rift` and `main.rift`, names are in lower_snake_case (`combineItems` is `combine_items`), a function that raises an error in TypeScript returns `Err`, and the sample runs with `rift run . --entry main.main`.

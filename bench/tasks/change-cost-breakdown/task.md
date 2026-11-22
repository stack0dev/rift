Sales needs to see what a cost is made of. A cost stops being one number and becomes a breakdown into materials, labour and overhead that always adds up to the same total as today. Change `costing.ts` as follows; nothing else about the rules changes.

New type `CostBreakdown` with the fields `materialsCents`, `labourCents`, `overheadCents`, `totalCents` (all `number`); `totalCents` is always the sum of the other three. For a purchased part, materials is its price and labour and overhead are 0. For an assembly, materials is the sum of its components' materials times their quantities; labour is the sum of its components' labour times their quantities, plus its own labour; overhead is the sum of its components' overhead times their quantities, plus its own overhead, which is worked out exactly as today (on the components' totals plus its own labour).

Changed results:

- `CostResult` is `{ ok: true; cost: CostBreakdown }` or `{ ok: false; reason: Reason }`. `unitCost(catalog, partId)` returns it.
- `QuoteResult`, when ok, has `unitCost: CostBreakdown`, `marginCents: number`, `unitPrice: CostBreakdown`, `quantity: number`, `totalCents: number`. `marginCents` is worked out as today on the total. `unitPrice` is the unit cost with the margin shared out over the three categories in proportion to their cost: each category first gets margin times its cost divided by the total cost, rounded down; the cents still missing are then given one each to the categories with the largest remainders of that division, and among equal remainders to materials before labour before overhead. `unitPrice.totalCents` is the unit cost total plus the margin; when the unit cost total is 0, the price equals the cost. `totalCents` is `unitPrice.totalCents` times the quantity. `quote` keeps its parameters.
- `priceImpact` keeps its parameters and returns a `CostResult` whose breakdown holds, field by field, the new cost minus the old one (values may be negative).
- `costliestComponent` and `overBudget` keep their parameters and results and go by `totalCents`.
- `costReport` prints `<id> <kind> <total> = <materials> + <labour> + <overhead>` for a part with a cost; the line for a part without one stays as it is.

`main.ts` must still run and show the same figures as today.

In Rift: the file is `costing.rift`, names are in lower_snake_case (`unitCost` is `unit_cost`), and `main.rift` runs with `rift run . --entry main.main`. `CostBreakdown` is a record with the fields `materials_cents`, `labour_cents`, `overhead_cents` and `total_cents`, all `I64`. `CostResult` is `Cost(CostBreakdown)` or `NoCost(Reason)`. The record `Quote` in `Quoted(Quote)` has the fields `unit_cost: CostBreakdown`, `margin_cents: I64`, `unit_price: CostBreakdown`, `quantity: I64` and `total_cents: I64`.

from __future__ import annotations

from costing import (
    Assembly,
    Catalog,
    Component,
    Purchased,
    cost_report,
    costliest_component,
    price_impact,
    quote,
)


# Run: python3 main.py
def main() -> None:
    catalog = Catalog(
        labour_cents_per_hour=4200,
        overhead_percent=15,
        parts=[
            Purchased(id="bolt", price_cents=12),
            Purchased(id="plate", price_cents=345),
            Purchased(id="motor", price_cents=2199),
            Assembly(
                id="bracket",
                components=[Component(part_id="plate", quantity=2), Component(part_id="bolt", quantity=8)],
                labour_minutes=7,
            ),
            Assembly(
                id="drive",
                components=[Component(part_id="motor", quantity=1), Component(part_id="bracket", quantity=2)],
                labour_minutes=25,
            ),
        ],
    )
    for line in cost_report(catalog):
        print(line)
    q = quote(catalog, "drive", 12, 30)
    if q.ok:
        print(
            f"drive x{q.quantity}: cost {q.unit_cost.total_cents} margin {q.margin_cents} "
            f"price {q.unit_price.total_cents} total {q.total_cents}"
        )
    top = costliest_component(catalog, "drive")
    if top.ok:
        print(f"costliest in drive: {top.part_id} x{top.quantity} {top.extended_cents}")
    else:
        print(top.reason)
    impact = price_impact(catalog, "drive", "plate", 400)
    if impact.ok:
        print(f"plate at 400 changes drive by {impact.cost.total_cents}")
    else:
        print(impact.reason)


if __name__ == "__main__":
    main()

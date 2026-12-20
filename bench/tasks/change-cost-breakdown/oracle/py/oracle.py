from __future__ import annotations

from costing import (
    Assembly,
    Catalog,
    Component,
    CostBreakdown,
    Part,
    Purchased,
    cost_report,
    costliest_component,
    over_budget,
    price_impact,
    quote,
    unit_cost,
)


def buy(part_id: str, price_cents: int) -> Part:
    return Purchased(id=part_id, price_cents=price_cents)


# "plate*2 bolt*8"
def asm(part_id: str, components: str, labour_minutes: int) -> Part:
    items: list[Component] = []
    for word in components.split(" "):
        if len(word) == 0:
            continue
        parts = word.split("*")
        items.append(Component(part_id=parts[0], quantity=int(parts[1])))
    return Assembly(id=part_id, components=items, labour_minutes=labour_minutes)


def b(cost: CostBreakdown) -> str:
    total = cost.materials_cents + cost.labour_cents + cost.overhead_cents
    suffix = "" if total == cost.total_cents else " DOES NOT ADD UP"
    return f"{cost.total_cents} = {cost.materials_cents} + {cost.labour_cents} + {cost.overhead_cents}{suffix}"


def main() -> None:
    catalog = Catalog(
        labour_cents_per_hour=4200,
        overhead_percent=15,
        parts=[
            buy("bolt", 12), buy("plate", 345), buy("motor", 2199), buy("free", 0), buy("chip", 1),
            asm("bracket", "plate*2 bolt*8", 7),
            asm("drive", "motor*1 bracket*2", 25),
            asm("machine", "drive*3 bracket*5 bolt*40 chip*7", 240),
            asm("kit", "bolt*100", 0),
            asm("empty", "", 0),
            asm("service", "", 90),
            asm("gift", "free*3", 0),
            asm("twin", "bracket*1 bracket*1", 1),
            asm("broken", "bolt*1 ghost*2", 5),
            asm("uses-broken", "broken*1", 5),
            asm("loop-a", "loop-b*1 bolt*1", 5),
            asm("loop-b", "loop-a*1", 5),
            asm("self", "self*1", 5),
            asm("loop-and-ghost", "loop-a*1 ghost*1", 5),
            asm("diamond", "bracket*1 twin*1 drive*1", 3),
            asm("tiny", "chip*1", 1),
        ],
    )

    print("== costs")
    for line in cost_report(catalog):
        print(line)
    for part_id in ["drive", "nothing"]:
        cost = unit_cost(catalog, part_id)
        print(f"{part_id}: {b(cost.cost) if cost.ok else cost.reason}")

    print("== quotes")
    quotes: list[tuple[str, int, int]] = [
        ("drive", 12, 30), ("drive", 1, 0), ("drive", 1, 1), ("drive", 1, 100), ("machine", 3, 17), ("bracket", 10, 33), ("bolt", 1000, 50),
        ("bolt", 1, 4), ("chip", 5, 50), ("chip", 5, 49), ("tiny", 1, 10), ("tiny", 1, 25), ("tiny", 2, 60), ("service", 1, 20), ("kit", 4, 7),
        ("free", 9, 80), ("gift", 2, 80), ("empty", 2, 80), ("twin", 1, 9), ("diamond", 7, 13), ("broken", 1, 10), ("loop-a", 1, 10), ("ghost", 1, 10),
        ("bracket", 1, 1), ("bracket", 1, 2), ("bracket", 1, 3), ("bracket", 0, 40), ("machine", 1, 1),
    ]
    for part_id, quantity, margin in quotes:
        q = quote(catalog, part_id, quantity, margin)
        if not q.ok:
            print(f"{part_id} x{quantity} at {margin}%: {q.reason}")
            continue
        consistent = (
            q.unit_price.total_cents == q.unit_cost.total_cents + q.margin_cents
            and q.total_cents == q.unit_price.total_cents * q.quantity
        )
        suffix = "" if consistent else " INCONSISTENT"
        print(
            f"{part_id} x{q.quantity} at {margin}%: cost {b(q.unit_cost)} | margin {q.margin_cents} "
            f"| price {b(q.unit_price)} | total {q.total_cents}{suffix}"
        )

    print("== components")
    for part_id in ["drive", "machine", "bracket", "twin", "kit", "empty", "bolt", "ghost", "broken", "uses-broken", "loop-a", "gift", "diamond"]:
        top = costliest_component(catalog, part_id)
        if top.ok:
            print(f"{part_id}: {top.part_id} x{top.quantity} {top.extended_cents}")
        else:
            print(f"{part_id}: {top.reason}")

    print("== price changes")
    changes: list[tuple[str, str, int]] = [
        ("drive", "plate", 400), ("drive", "plate", 345), ("drive", "plate", 0), ("machine", "bolt", 13), ("machine", "bolt", 11),
        ("machine", "motor", 3000), ("bracket", "motor", 1), ("plate", "plate", 500), ("bolt", "plate", 500), ("kit", "bolt", 0),
        ("drive", "ghost", 5), ("broken", "bolt", 5), ("loop-b", "bolt", 5), ("drive", "bracket", 5), ("tiny", "chip", 3), ("diamond", "plate", 346),
    ]
    for part_id, purchased, price in changes:
        impact = price_impact(catalog, part_id, purchased, price)
        print(f"{part_id} when {purchased} costs {price}: {b(impact.cost) if impact.ok else impact.reason}")

    print("== budget")
    all_ids = [part.id for part in catalog.parts]
    for budget in [0, 12, 1161, 1162, 5000, 100000]:
        over = " ".join(over_budget(catalog, [*all_ids, "ghost"], budget)) or "-"
        print(f"over {budget}: {over}")

    print("== other rates")
    other = Catalog(labour_cents_per_hour=3333, overhead_percent=0, parts=catalog.parts)
    steep = Catalog(labour_cents_per_hour=1, overhead_percent=150, parts=catalog.parts)
    for name, c in [("no overhead", other), ("steep", steep)]:
        for part_id in ["bracket", "drive", "machine", "service", "tiny"]:
            cost = unit_cost(c, part_id)
            q = quote(c, part_id, 2, 37)
            cost_str = b(cost.cost) if cost.ok else cost.reason
            quote_str = f"{q.margin_cents} -> {b(q.unit_price)} x2 = {q.total_cents}" if q.ok else q.reason
            print(f"{name} {part_id}: {cost_str} | {quote_str}")


if __name__ == "__main__":
    main()

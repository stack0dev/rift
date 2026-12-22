# Cost of manufactured parts, rolled up through their assemblies. All money is
# in whole cents.
#
# Rules
#
# 1. A purchased part costs its price.
# 2. An assembly is built from components (a part and a quantity each) with
#    some minutes of labour. Its cost is the sum of three amounts:
#      - the cost of its components: for each, the unit cost of the part times
#        the quantity;
#      - its own labour: minutes times the labour rate per hour, divided by 60
#        and rounded up to a whole cent;
#      - its own overhead: the overhead percentage of the first two amounts
#        together, rounded to the nearest cent, a half rounding up.
# 3. A cost cannot be worked out when the part, or any part below it, is not
#    in the catalog (unknown_part), or when an assembly contains itself at any
#    depth (cycle). unknown_part is reported when both apply.
# 4. A quoted unit price is the unit cost plus the margin: the margin
#    percentage of the unit cost, rounded to the nearest cent, a half rounding
#    up. The quoted total is the unit price times the quantity.

from __future__ import annotations

from dataclasses import dataclass
from typing import Literal


@dataclass(frozen=True)
class Component:
    part_id: str
    quantity: int


@dataclass(frozen=True)
class Purchased:
    id: str
    price_cents: int
    kind: Literal["purchased"] = "purchased"


@dataclass(frozen=True)
class Assembly:
    id: str
    components: list[Component]
    labour_minutes: int
    kind: Literal["assembly"] = "assembly"


Part = Purchased | Assembly


@dataclass(frozen=True)
class Catalog:
    parts: list[Part]
    labour_cents_per_hour: int
    overhead_percent: int


Reason = Literal["unknown_part", "cycle"]


@dataclass(frozen=True)
class CostOk:
    cents: int
    ok: Literal[True] = True


@dataclass(frozen=True)
class CostErr:
    reason: Reason
    ok: Literal[False] = False


CostResult = CostOk | CostErr


@dataclass(frozen=True)
class QuoteOk:
    unit_cost_cents: int
    margin_cents: int
    unit_price_cents: int
    quantity: int
    total_cents: int
    ok: Literal[True] = True


@dataclass(frozen=True)
class QuoteErr:
    reason: Reason
    ok: Literal[False] = False


QuoteResult = QuoteOk | QuoteErr


ComponentReason = Reason | Literal["not_an_assembly", "no_components"]


@dataclass(frozen=True)
class ComponentOk:
    part_id: str
    quantity: int
    extended_cents: int
    ok: Literal[True] = True


@dataclass(frozen=True)
class ComponentErr:
    reason: ComponentReason
    ok: Literal[False] = False


ComponentResult = ComponentOk | ComponentErr


# numerator / denominator rounded to the nearest whole number, a half up.
# Both are 0 or more.
def divide_rounded(numerator: int, denominator: int) -> int:
    twice = numerator * 2 + denominator
    return twice // (denominator * 2)


def divide_up(numerator: int, denominator: int) -> int:
    rest = numerator % denominator
    return numerator // denominator + (1 if rest > 0 else 0)


def find_part(catalog: Catalog, part_id: str) -> list[Part]:
    return [part for part in catalog.parts if part.id == part_id]


def cost_within(catalog: Catalog, part_id: str, above: list[str]) -> CostResult:
    found = find_part(catalog, part_id)
    if len(found) == 0:
        return CostErr(reason="unknown_part")
    part = found[0]
    if part.kind == "purchased":
        return CostOk(cents=part.price_cents)
    cycle = False
    for other in above:
        if other == part_id:
            cycle = True
    if cycle:
        return CostErr(reason="cycle")
    components_cents = 0
    saw_cycle = False
    for component in part.components:
        cost = cost_within(catalog, component.part_id, [*above, part_id])
        if not cost.ok:
            if cost.reason == "unknown_part":
                return cost
            saw_cycle = True
            continue
        components_cents += cost.cents * component.quantity
    if saw_cycle:
        return CostErr(reason="cycle")
    labour_cents = divide_up(part.labour_minutes * catalog.labour_cents_per_hour, 60)
    overhead_cents = divide_rounded((components_cents + labour_cents) * catalog.overhead_percent, 100)
    return CostOk(cents=components_cents + labour_cents + overhead_cents)


def unit_cost(catalog: Catalog, part_id: str) -> CostResult:
    return cost_within(catalog, part_id, [])


def quote(catalog: Catalog, part_id: str, quantity: int, margin_percent: int) -> QuoteResult:
    cost = unit_cost(catalog, part_id)
    if not cost.ok:
        return QuoteErr(reason=cost.reason)
    margin_cents = divide_rounded(cost.cents * margin_percent, 100)
    unit_price_cents = cost.cents + margin_cents
    return QuoteOk(
        unit_cost_cents=cost.cents,
        margin_cents=margin_cents,
        unit_price_cents=unit_price_cents,
        quantity=quantity,
        total_cents=unit_price_cents * quantity,
    )


# The component of an assembly that costs the most (unit cost times quantity);
# among equals, the one listed first.
def costliest_component(catalog: Catalog, assembly_id: str) -> ComponentResult:
    found = find_part(catalog, assembly_id)
    if len(found) == 0:
        return ComponentErr(reason="unknown_part")
    part = found[0]
    if part.kind != "assembly":
        return ComponentErr(reason="not_an_assembly")
    whole = unit_cost(catalog, assembly_id)
    if not whole.ok:
        return ComponentErr(reason=whole.reason)
    best: ComponentResult = ComponentErr(reason="no_components")
    for component in part.components:
        cost = unit_cost(catalog, component.part_id)
        if not cost.ok:
            return ComponentErr(reason=cost.reason)
        extended_cents = cost.cents * component.quantity
        if not best.ok or extended_cents > best.extended_cents:
            best = ComponentOk(
                part_id=component.part_id,
                quantity=component.quantity,
                extended_cents=extended_cents,
            )
    return best


# How much the unit cost of a part changes when the price of one purchased
# part changes to a new price. 0 when the part does not use it.
def price_impact(catalog: Catalog, part_id: str, purchased_id: str, new_price_cents: int) -> CostResult:
    before = unit_cost(catalog, part_id)
    if not before.ok:
        return before
    changed = Catalog(
        labour_cents_per_hour=catalog.labour_cents_per_hour,
        overhead_percent=catalog.overhead_percent,
        parts=[
            Purchased(id=part.id, price_cents=new_price_cents)
            if part.kind == "purchased" and part.id == purchased_id
            else part
            for part in catalog.parts
        ],
    )
    after = unit_cost(changed, part_id)
    if not after.ok:
        return after
    return CostOk(cents=after.cents - before.cents)


# The parts among `part_ids` whose unit cost is above the budget, in the order
# given. Parts whose cost cannot be worked out are left out.
def over_budget(catalog: Catalog, part_ids: list[str], budget_cents: int) -> list[str]:
    result: list[str] = []
    for part_id in part_ids:
        cost = unit_cost(catalog, part_id)
        if cost.ok and cost.cents > budget_cents:
            result.append(part_id)
    return result


# One line per part of the catalog, in catalog order.
def cost_report(catalog: Catalog) -> list[str]:
    lines: list[str] = []
    for part in catalog.parts:
        cost = unit_cost(catalog, part.id)
        if cost.ok:
            lines.append(f"{part.id} {part.kind} {cost.cents}")
        else:
            lines.append(f"{part.id} {part.kind} {cost.reason}")
    return lines

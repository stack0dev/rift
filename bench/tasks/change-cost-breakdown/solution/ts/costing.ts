// Cost of manufactured parts, rolled up through their assemblies. All money is
// in whole cents.
//
// Rules
//
// 1. A purchased part costs its price.
// 2. An assembly is built from components (a part and a quantity each) with
//    some minutes of labour. Its cost is the sum of three amounts:
//      - the cost of its components: for each, the unit cost of the part times
//        the quantity;
//      - its own labour: minutes times the labour rate per hour, divided by 60
//        and rounded up to a whole cent;
//      - its own overhead: the overhead percentage of the first two amounts
//        together, rounded to the nearest cent, a half rounding up.
// 3. A cost cannot be worked out when the part, or any part below it, is not
//    in the catalog (unknown_part), or when an assembly contains itself at any
//    depth (cycle). unknown_part is reported when both apply.
// 4. A quoted unit price is the unit cost plus the margin: the margin
//    percentage of the unit cost, rounded to the nearest cent, a half rounding
//    up. The quoted total is the unit price times the quantity.

export type Part =
  | { kind: "purchased"; id: string; priceCents: number }
  | { kind: "assembly"; id: string; components: Component[]; labourMinutes: number };

export interface Component {
  partId: string;
  quantity: number;
}

export interface Catalog {
  parts: Part[];
  labourCentsPerHour: number;
  overheadPercent: number;
}

export type Reason = "unknown_part" | "cycle";

export interface CostBreakdown {
  materialsCents: number;
  labourCents: number;
  overheadCents: number;
  totalCents: number;
}

export type CostResult = { ok: true; cost: CostBreakdown } | { ok: false; reason: Reason };

export type QuoteResult =
  | { ok: true; unitCost: CostBreakdown; marginCents: number; unitPrice: CostBreakdown; quantity: number; totalCents: number }
  | { ok: false; reason: Reason };

function breakdown(materialsCents: number, labourCents: number, overheadCents: number): CostBreakdown {
  return { materialsCents, labourCents, overheadCents, totalCents: materialsCents + labourCents + overheadCents };
}

export type ComponentResult =
  | { ok: true; partId: string; quantity: number; extendedCents: number }
  | { ok: false; reason: Reason | "not_an_assembly" | "no_components" };

// numerator / denominator rounded to the nearest whole number, a half up.
// Both are 0 or more.
function divideRounded(numerator: number, denominator: number): number {
  const twice = numerator * 2 + denominator;
  return (twice - (twice % (denominator * 2))) / (denominator * 2);
}

function divideUp(numerator: number, denominator: number): number {
  const rest = numerator % denominator;
  return (numerator - rest) / denominator + (rest > 0 ? 1 : 0);
}

function findPart(catalog: Catalog, partId: string): Part[] {
  return catalog.parts.filter((part) => part.id === partId);
}

function costWithin(catalog: Catalog, partId: string, above: string[]): CostResult {
  const found = findPart(catalog, partId);
  if (found.length === 0) {
    return { ok: false, reason: "unknown_part" };
  }
  const part = found[0];
  if (part.kind === "purchased") {
    return { ok: true, cost: breakdown(part.priceCents, 0, 0) };
  }
  let cycle = false;
  for (const id of above) {
    if (id === partId) {
      cycle = true;
    }
  }
  if (cycle) {
    return { ok: false, reason: "cycle" };
  }
  let componentsCents = 0;
  let materials = 0;
  let labour = 0;
  let overhead = 0;
  let sawCycle = false;
  for (const component of part.components) {
    const cost = costWithin(catalog, component.partId, [...above, partId]);
    if (!cost.ok) {
      if (cost.reason === "unknown_part") {
        return cost;
      }
      sawCycle = true;
      continue;
    }
    componentsCents += cost.cost.totalCents * component.quantity;
    materials += cost.cost.materialsCents * component.quantity;
    labour += cost.cost.labourCents * component.quantity;
    overhead += cost.cost.overheadCents * component.quantity;
  }
  if (sawCycle) {
    return { ok: false, reason: "cycle" };
  }
  const labourCents = divideUp(part.labourMinutes * catalog.labourCentsPerHour, 60);
  const overheadCents = divideRounded((componentsCents + labourCents) * catalog.overheadPercent, 100);
  return { ok: true, cost: breakdown(materials, labour + labourCents, overhead + overheadCents) };
}

// Shares `amount` over the three categories in proportion to their cost, so
// that the shares add up to the amount exactly.
function shareOut(amount: number, cost: CostBreakdown): number[] {
  const weights = [cost.materialsCents, cost.labourCents, cost.overheadCents];
  if (cost.totalCents === 0) {
    return [0, 0, 0];
  }
  const shares = weights.map((weight) => (amount * weight - ((amount * weight) % cost.totalCents)) / cost.totalCents);
  const remainders = weights.map((weight) => (amount * weight) % cost.totalCents);
  let missing = amount - shares[0] - shares[1] - shares[2];
  while (missing > 0) {
    let pick = 0;
    for (let i = 1; i < 3; i++) {
      if (remainders[i] > remainders[pick]) {
        pick = i;
      }
    }
    shares[pick] += 1;
    remainders[pick] = -1;
    missing -= 1;
  }
  return shares;
}

export function unitCost(catalog: Catalog, partId: string): CostResult {
  return costWithin(catalog, partId, []);
}

export function quote(catalog: Catalog, partId: string, quantity: number, marginPercent: number): QuoteResult {
  const cost = unitCost(catalog, partId);
  if (!cost.ok) {
    return cost;
  }
  const marginCents = divideRounded(cost.cost.totalCents * marginPercent, 100);
  const shares = shareOut(marginCents, cost.cost);
  const unitPrice = breakdown(cost.cost.materialsCents + shares[0], cost.cost.labourCents + shares[1], cost.cost.overheadCents + shares[2]);
  return { ok: true, unitCost: cost.cost, marginCents, unitPrice, quantity, totalCents: unitPrice.totalCents * quantity };
}

// The component of an assembly that costs the most (unit cost times quantity);
// among equals, the one listed first.
export function costliestComponent(catalog: Catalog, assemblyId: string): ComponentResult {
  const found = findPart(catalog, assemblyId);
  if (found.length === 0) {
    return { ok: false, reason: "unknown_part" };
  }
  const part = found[0];
  if (part.kind !== "assembly") {
    return { ok: false, reason: "not_an_assembly" };
  }
  const whole = unitCost(catalog, assemblyId);
  if (!whole.ok) {
    return whole;
  }
  let best: ComponentResult = { ok: false, reason: "no_components" };
  for (const component of part.components) {
    const cost = unitCost(catalog, component.partId);
    if (!cost.ok) {
      return cost;
    }
    const extendedCents = cost.cost.totalCents * component.quantity;
    if (!best.ok || extendedCents > best.extendedCents) {
      best = { ok: true, partId: component.partId, quantity: component.quantity, extendedCents };
    }
  }
  return best;
}

// How much the unit cost of a part changes when the price of one purchased
// part changes to a new price. 0 when the part does not use it.
export function priceImpact(catalog: Catalog, partId: string, purchasedId: string, newPriceCents: number): CostResult {
  const before = unitCost(catalog, partId);
  if (!before.ok) {
    return before;
  }
  const changed: Catalog = {
    labourCentsPerHour: catalog.labourCentsPerHour,
    overheadPercent: catalog.overheadPercent,
    parts: catalog.parts.map((part) =>
      part.kind === "purchased" && part.id === purchasedId ? { kind: "purchased", id: part.id, priceCents: newPriceCents } : part),
  };
  const after = unitCost(changed, partId);
  if (!after.ok) {
    return after;
  }
  return {
    ok: true,
    cost: breakdown(
      after.cost.materialsCents - before.cost.materialsCents,
      after.cost.labourCents - before.cost.labourCents,
      after.cost.overheadCents - before.cost.overheadCents),
  };
}

// The parts among `partIds` whose unit cost is above the budget, in the order
// given. Parts whose cost cannot be worked out are left out.
export function overBudget(catalog: Catalog, partIds: string[], budgetCents: number): string[] {
  return partIds.filter((partId) => {
    const cost = unitCost(catalog, partId);
    return cost.ok && cost.cost.totalCents > budgetCents;
  });
}

// One line per part of the catalog, in catalog order.
export function costReport(catalog: Catalog): string[] {
  return catalog.parts.map((part) => {
    const cost = unitCost(catalog, part.id);
    return cost.ok
      ? `${part.id} ${part.kind} ${cost.cost.totalCents} = ${cost.cost.materialsCents} + ${cost.cost.labourCents} + ${cost.cost.overheadCents}`
      : `${part.id} ${part.kind} ${cost.reason}`;
  });
}

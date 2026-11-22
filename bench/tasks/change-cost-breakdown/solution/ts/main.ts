import { costReport, costliestComponent, priceImpact, quote } from "./costing.ts";
import type { Catalog } from "./costing.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const catalog: Catalog = {
  labourCentsPerHour: 4200,
  overheadPercent: 15,
  parts: [
    { kind: "purchased", id: "bolt", priceCents: 12 },
    { kind: "purchased", id: "plate", priceCents: 345 },
    { kind: "purchased", id: "motor", priceCents: 2199 },
    { kind: "assembly", id: "bracket", components: [{ partId: "plate", quantity: 2 }, { partId: "bolt", quantity: 8 }], labourMinutes: 7 },
    { kind: "assembly", id: "drive", components: [{ partId: "motor", quantity: 1 }, { partId: "bracket", quantity: 2 }], labourMinutes: 25 },
  ],
};
for (const line of costReport(catalog)) {
  console.log(line);
}
const q = quote(catalog, "drive", 12, 30);
if (q.ok) {
  console.log(`drive x${q.quantity}: cost ${q.unitCost.totalCents} margin ${q.marginCents} price ${q.unitPrice.totalCents} total ${q.totalCents}`);
}
const top = costliestComponent(catalog, "drive");
console.log(top.ok ? `costliest in drive: ${top.partId} x${top.quantity} ${top.extendedCents}` : top.reason);
const impact = priceImpact(catalog, "drive", "plate", 400);
console.log(impact.ok ? `plate at 400 changes drive by ${impact.cost.totalCents}` : impact.reason);

import { costReport, costliestComponent, overBudget, priceImpact, quote, unitCost } from "./costing.ts";
import type { Catalog, Component, CostBreakdown, Part } from "./costing.ts";

const buy = (id: string, priceCents: number): Part => ({ kind: "purchased", id, priceCents });
// "plate*2 bolt*8"
function asm(id: string, components: string, labourMinutes: number): Part {
  const list: Component[] = components.split(" ").filter((w) => w.length > 0).map((w) => {
    const parts = w.split("*");
    return { partId: parts[0], quantity: Number(parts[1]) };
  });
  return { kind: "assembly", id, components: list, labourMinutes };
}
function b(cost: CostBreakdown): string {
  const sum = cost.materialsCents + cost.labourCents + cost.overheadCents;
  return `${cost.totalCents} = ${cost.materialsCents} + ${cost.labourCents} + ${cost.overheadCents}${sum === cost.totalCents ? "" : " DOES NOT ADD UP"}`;
}

const catalog: Catalog = {
  labourCentsPerHour: 4200,
  overheadPercent: 15,
  parts: [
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
};

console.log("== costs");
for (const line of costReport(catalog)) {
  console.log(line);
}
for (const id of ["drive", "nothing"]) {
  const cost = unitCost(catalog, id);
  console.log(`${id}: ${cost.ok ? b(cost.cost) : cost.reason}`);
}

console.log("== quotes");
const quotes: Array<[string, number, number]> = [
  ["drive", 12, 30], ["drive", 1, 0], ["drive", 1, 1], ["drive", 1, 100], ["machine", 3, 17], ["bracket", 10, 33], ["bolt", 1000, 50],
  ["bolt", 1, 4], ["chip", 5, 50], ["chip", 5, 49], ["tiny", 1, 10], ["tiny", 1, 25], ["tiny", 2, 60], ["service", 1, 20], ["kit", 4, 7],
  ["free", 9, 80], ["gift", 2, 80], ["empty", 2, 80], ["twin", 1, 9], ["diamond", 7, 13], ["broken", 1, 10], ["loop-a", 1, 10], ["ghost", 1, 10],
  ["bracket", 1, 1], ["bracket", 1, 2], ["bracket", 1, 3], ["bracket", 0, 40], ["machine", 1, 1],
];
for (const [id, quantity, margin] of quotes) {
  const q = quote(catalog, id, quantity, margin);
  if (!q.ok) {
    console.log(`${id} x${quantity} at ${margin}%: ${q.reason}`);
    continue;
  }
  const consistent = q.unitPrice.totalCents === q.unitCost.totalCents + q.marginCents && q.totalCents === q.unitPrice.totalCents * q.quantity;
  console.log(`${id} x${q.quantity} at ${margin}%: cost ${b(q.unitCost)} | margin ${q.marginCents} | price ${b(q.unitPrice)} | total ${q.totalCents}${consistent ? "" : " INCONSISTENT"}`);
}

console.log("== components");
for (const id of ["drive", "machine", "bracket", "twin", "kit", "empty", "bolt", "ghost", "broken", "uses-broken", "loop-a", "gift", "diamond"]) {
  const top = costliestComponent(catalog, id);
  console.log(`${id}: ${top.ok ? `${top.partId} x${top.quantity} ${top.extendedCents}` : top.reason}`);
}

console.log("== price changes");
const changes: Array<[string, string, number]> = [
  ["drive", "plate", 400], ["drive", "plate", 345], ["drive", "plate", 0], ["machine", "bolt", 13], ["machine", "bolt", 11],
  ["machine", "motor", 3000], ["bracket", "motor", 1], ["plate", "plate", 500], ["bolt", "plate", 500], ["kit", "bolt", 0],
  ["drive", "ghost", 5], ["broken", "bolt", 5], ["loop-b", "bolt", 5], ["drive", "bracket", 5], ["tiny", "chip", 3], ["diamond", "plate", 346],
];
for (const [id, purchased, price] of changes) {
  const impact = priceImpact(catalog, id, purchased, price);
  console.log(`${id} when ${purchased} costs ${price}: ${impact.ok ? b(impact.cost) : impact.reason}`);
}

console.log("== budget");
const all = catalog.parts.map((part) => part.id);
for (const budget of [0, 12, 1161, 1162, 5000, 100000]) {
  console.log(`over ${budget}: ${overBudget(catalog, [...all, "ghost"], budget).join(" ") || "-"}`);
}

console.log("== other rates");
const other: Catalog = { labourCentsPerHour: 3333, overheadPercent: 0, parts: catalog.parts };
const steep: Catalog = { labourCentsPerHour: 1, overheadPercent: 150, parts: catalog.parts };
for (const [name, c] of [["no overhead", other], ["steep", steep]] as Array<[string, Catalog]>) {
  for (const id of ["bracket", "drive", "machine", "service", "tiny"]) {
    const cost = unitCost(c, id);
    const q = quote(c, id, 2, 37);
    console.log(`${name} ${id}: ${cost.ok ? b(cost.cost) : cost.reason} | ${q.ok ? `${q.marginCents} -> ${b(q.unitPrice)} x2 = ${q.totalCents}` : q.reason}`);
  }
}

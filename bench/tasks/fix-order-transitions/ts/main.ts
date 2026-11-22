import { apply, describe, newOrder } from "./orders.ts";
import type { OrderEvent } from "./orders.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const order = newOrder("ORD-1");
const events: OrderEvent[] = [
  { type: "add_item", sku: "mug", quantity: 2, unitPriceCents: 900 },
  { type: "add_item", sku: "tea", quantity: 1, unitPriceCents: 650 },
  { type: "place" },
  { type: "pay", amountCents: 2450 },
  { type: "pack" },
  { type: "ship", tracking: "TRK123" },
  { type: "deliver" },
  { type: "refund", amountCents: 650 },
];
for (const event of events) {
  const result = apply(order, event);
  console.log(`${event.type}: ${result.ok ? "accepted" : `refused (${result.reason})`}`);
  console.log(`  ${describe(order)}`);
}

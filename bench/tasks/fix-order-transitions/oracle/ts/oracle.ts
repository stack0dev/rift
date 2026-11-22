import { apply, describe, newOrder } from "./orders.ts";
import type { Order, OrderEvent, OrderState } from "./orders.ts";

const add = (sku: string, quantity: number, unitPriceCents: number): OrderEvent =>
  ({ type: "add_item", sku, quantity, unitPriceCents });
const pay = (amountCents: number): OrderEvent => ({ type: "pay", amountCents });
const refund = (amountCents: number): OrderEvent => ({ type: "refund", amountCents });
const ship = (tracking: string): OrderEvent => ({ type: "ship", tracking });
const PLACE: OrderEvent = { type: "place" };
const PACK: OrderEvent = { type: "pack" };
const DELIVER: OrderEvent = { type: "deliver" };
const CANCEL: OrderEvent = { type: "cancel" };

function label(event: OrderEvent): string {
  switch (event.type) {
    case "add_item": return `add_item ${event.sku} ${event.quantity}`;
    case "remove_item": return `remove_item ${event.sku}`;
    case "pay": return `pay ${event.amountCents}`;
    case "refund": return `refund ${event.amountCents}`;
    case "ship": return `ship "${event.tracking}"`;
    default: return event.type;
  }
}

function run(name: string, events: OrderEvent[]): void {
  console.log(`== ${name}`);
  const order = newOrder(name);
  for (const event of events) {
    const before = JSON.stringify(order);
    const result = apply(order, event);
    const outcome = result.ok ? "ok" : `refused ${result.reason}`;
    const changed = !result.ok && JSON.stringify(order) !== before ? " (order changed by refused event)" : "";
    console.log(`${label(event)} -> ${outcome}${changed}`);
  }
  console.log(describe(order));
  console.log(order.history.join(" | "));
}

run("happy", [add("mug", 2, 900), add("tea", 1, 650), PLACE, pay(2450), PACK, ship("T1"), DELIVER]);
run("partial-pay", [add("mug", 2, 900), PLACE, pay(800), pay(1001), pay(1000), pay(1), PACK]);
run("overpay-first", [add("mug", 1, 900), PLACE, pay(901), pay(900), PACK]);
run("cancel-draft", [add("mug", 1, 900), CANCEL, add("tea", 1, 100), PLACE]);
run("cancel-empty-draft", [CANCEL, CANCEL]);
run("cancel-placed-partly-paid", [add("mug", 2, 900), PLACE, pay(500), CANCEL, pay(100), refund(100)]);
run("cancel-paid", [add("mug", 2, 900), PLACE, pay(1800), CANCEL, PACK]);
run("cancel-packed", [add("mug", 2, 900), PLACE, pay(1800), PACK, CANCEL, ship("T2"), CANCEL, DELIVER, CANCEL]);
run("refund-twice", [add("mug", 2, 900), add("tea", 1, 650), PLACE, pay(2450), PACK, ship("T3"), DELIVER,
  refund(2000), refund(2000), refund(451), refund(450), refund(1)]);
run("refund-all", [add("mug", 1, 900), PLACE, pay(900), PACK, ship("T4"), DELIVER, refund(901), refund(900), DELIVER]);
run("refund-early", [add("mug", 1, 900), PLACE, pay(900), refund(900), PACK, refund(900), ship("T5"), refund(900)]);
run("refund-bad-amount", [add("mug", 1, 900), PLACE, pay(900), PACK, ship("T6"), DELIVER, refund(0), refund(-5), refund(1.5), refund(300), refund(300), refund(301), refund(300)]);
run("items", [add("mug", 0, 900), add("mug", 1.5, 900), add("mug", 1, 900), add("mug", 3, 900),
  { type: "remove_item", sku: "tea" }, add("tea", 2, 100), { type: "remove_item", sku: "mug" }, PLACE,
  add("mug", 1, 900), { type: "remove_item", sku: "tea" }, pay(200)]);
run("place-empty", [PLACE, add("a", 1, 1), { type: "remove_item", sku: "a" }, PLACE, add("a", 1, 1), PLACE, PLACE]);
run("skip-steps", [add("a", 1, 500), pay(500), PACK, ship("X"), DELIVER, PLACE, PACK, ship("X"), DELIVER,
  pay(500), ship("X"), DELIVER, PACK, DELIVER, ship(""), ship("X"), ship("Y"), PACK, DELIVER, pay(1)]);
run("pay-bad-amount", [add("a", 1, 500), PLACE, pay(0), pay(-1), pay(2.5), pay(499), pay(2), pay(1), pay(1)]);

console.log("== cancel from every state");
const paths: Array<[OrderState, OrderEvent[]]> = [
  ["draft", []],
  ["placed", [add("a", 1, 500), PLACE]],
  ["paid", [add("a", 1, 500), PLACE, pay(500)]],
  ["packed", [add("a", 1, 500), PLACE, pay(500), PACK]],
  ["shipped", [add("a", 1, 500), PLACE, pay(500), PACK, ship("Z")]],
  ["delivered", [add("a", 1, 500), PLACE, pay(500), PACK, ship("Z"), DELIVER]],
  ["refunded", [add("a", 1, 500), PLACE, pay(500), PACK, ship("Z"), DELIVER, refund(500)]],
  ["cancelled", [add("a", 1, 500), PLACE, CANCEL]],
];
for (const [state, events] of paths) {
  const order: Order = newOrder(state);
  for (const event of events) {
    apply(order, event);
  }
  const reached = order.state === state ? "" : ` (reached ${order.state})`;
  const result = apply(order, CANCEL);
  console.log(`${state}${reached}: ${result.ok ? "ok" : `refused ${result.reason}`} -> ${describe(order)}`);
}

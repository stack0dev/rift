// Order life cycle.
//
// An order moves through these states:
//
//   draft -> placed -> paid -> packed -> shipped -> delivered
//
// and can end in one of two final states, cancelled or refunded.
//
// Rules
//
//  1. add_item and remove_item are accepted only in draft. A quantity must be a
//     whole number, 1 or more. Adding a sku that is already on the order adds to
//     its quantity. remove_item removes the whole line and is refused when the sku
//     is not on the order.
//  2. place is accepted only in draft and only when the order has at least one item.
//  3. pay is accepted only in placed. The amount must be a whole number of cents,
//     1 or more, and must not take the paid amount above the order total. When the
//     paid amount reaches the total the order becomes paid; until then it stays placed.
//  4. pack is accepted only in paid. ship is accepted only in packed and needs a
//     tracking code that is not empty. deliver is accepted only in shipped.
//  5. cancel is accepted in draft, placed and paid. It is refused once the order is
//     packed. Cancelling returns all money paid so far: the refunded amount becomes
//     equal to the paid amount.
//  6. refund is accepted only in delivered. The amount must be 1 or more and must
//     not be more than what is left to refund (paid minus already refunded). When
//     everything paid has been refunded the order becomes refunded; until then it
//     stays delivered.
//  7. cancelled and refunded are final. Every event is refused in a final state.
//  8. A refused event changes nothing on the order: not the state, not the items,
//     not the amounts, not the history.
//  9. Every accepted event adds one entry to the history. Refused events add none.

export type OrderState =
  | "draft" | "placed" | "paid" | "packed" | "shipped" | "delivered" | "cancelled" | "refunded";

export type OrderEvent =
  | { type: "add_item"; sku: string; quantity: number; unitPriceCents: number }
  | { type: "remove_item"; sku: string }
  | { type: "place" }
  | { type: "pay"; amountCents: number }
  | { type: "pack" }
  | { type: "ship"; tracking: string }
  | { type: "deliver" }
  | { type: "cancel" }
  | { type: "refund"; amountCents: number };

export interface OrderItem {
  sku: string;
  quantity: number;
  unitPriceCents: number;
}

export interface Order {
  id: string;
  state: OrderState;
  items: OrderItem[];
  paidCents: number;
  refundedCents: number;
  tracking: string | undefined;
  history: string[];
}

export type RefusalReason =
  | "wrong_state" | "bad_quantity" | "unknown_item" | "empty_order" | "bad_amount"
  | "over_total" | "over_paid" | "missing_tracking";

export type ApplyResult = { ok: true } | { ok: false; reason: RefusalReason };

const REFUSED = (reason: RefusalReason): ApplyResult => ({ ok: false, reason });
const ACCEPTED: ApplyResult = { ok: true };

export function newOrder(id: string): Order {
  return { id, state: "draft", items: [], paidCents: 0, refundedCents: 0, tracking: undefined, history: [] };
}

export function orderTotal(order: Order): number {
  return order.items.reduce((sum, item) => sum + item.quantity * item.unitPriceCents, 0);
}

function isFinal(state: OrderState): boolean {
  return state === "cancelled" || state === "refunded";
}

function isPositiveWhole(n: number): boolean {
  return Number.isInteger(n) && n >= 1;
}

function record(order: Order, entry: string): ApplyResult {
  order.history.push(entry);
  return ACCEPTED;
}

function addItem(order: Order, sku: string, quantity: number, unitPriceCents: number): ApplyResult {
  if (order.state !== "draft") {
    return REFUSED("wrong_state");
  }
  if (!isPositiveWhole(quantity)) {
    return REFUSED("bad_quantity");
  }
  const existing = order.items.find((item) => item.sku === sku);
  if (existing !== undefined) {
    existing.quantity += quantity;
  } else {
    order.items.push({ sku, quantity, unitPriceCents });
  }
  return record(order, `add_item ${sku} x${quantity}`);
}

function removeItem(order: Order, sku: string): ApplyResult {
  if (order.state !== "draft") {
    return REFUSED("wrong_state");
  }
  const index = order.items.findIndex((item) => item.sku === sku);
  if (index < 0) {
    return REFUSED("unknown_item");
  }
  order.items.splice(index, 1);
  return record(order, `remove_item ${sku}`);
}

function pay(order: Order, amountCents: number): ApplyResult {
  if (order.state !== "placed") {
    return REFUSED("wrong_state");
  }
  if (!isPositiveWhole(amountCents)) {
    return REFUSED("bad_amount");
  }
  const total = orderTotal(order);
  if (order.paidCents + amountCents > total) {
    return REFUSED("over_total");
  }
  order.paidCents += amountCents;
  if (order.paidCents === total) {
    order.state = "paid";
  }
  return record(order, `pay ${amountCents}`);
}

function cancel(order: Order): ApplyResult {
  if (order.state !== "draft" && order.state !== "placed" && order.state !== "paid") {
    return REFUSED("wrong_state");
  }
  order.state = "cancelled";
  order.refundedCents = order.paidCents;
  return record(order, "cancel");
}

function refund(order: Order, amountCents: number): ApplyResult {
  if (order.state !== "delivered") {
    return REFUSED("wrong_state");
  }
  if (!isPositiveWhole(amountCents)) {
    return REFUSED("bad_amount");
  }
  if (amountCents > order.paidCents - order.refundedCents) {
    return REFUSED("over_paid");
  }
  order.refundedCents += amountCents;
  if (order.refundedCents === order.paidCents) {
    order.state = "refunded";
  }
  return record(order, `refund ${amountCents}`);
}

function step(order: Order, from: OrderState, to: OrderState, entry: string): ApplyResult {
  if (order.state !== from) {
    return REFUSED("wrong_state");
  }
  order.state = to;
  return record(order, entry);
}

export function apply(order: Order, event: OrderEvent): ApplyResult {
  if (isFinal(order.state)) {
    return REFUSED("wrong_state");
  }
  switch (event.type) {
    case "add_item":
      return addItem(order, event.sku, event.quantity, event.unitPriceCents);
    case "remove_item":
      return removeItem(order, event.sku);
    case "place":
      if (order.state === "draft" && order.items.length === 0) {
        return REFUSED("empty_order");
      }
      return step(order, "draft", "placed", "place");
    case "pay":
      return pay(order, event.amountCents);
    case "pack":
      return step(order, "paid", "packed", "pack");
    case "ship":
      if (order.state !== "packed") {
        return REFUSED("wrong_state");
      }
      if (event.tracking === "") {
        return REFUSED("missing_tracking");
      }
      order.tracking = event.tracking;
      return step(order, "packed", "shipped", `ship ${event.tracking}`);
    case "deliver":
      return step(order, "shipped", "delivered", "deliver");
    case "cancel":
      return cancel(order);
    case "refund":
      return refund(order, event.amountCents);
  }
}

export function describe(order: Order): string {
  const items = order.items.map((item) => `${item.sku}x${item.quantity}`).join(",");
  return `${order.id} ${order.state} items=[${items}] total=${orderTotal(order)} ` +
    `paid=${order.paidCents} refunded=${order.refundedCents} tracking=${order.tracking ?? "-"} ` +
    `history=${order.history.length}`;
}

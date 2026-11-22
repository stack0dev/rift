// Allocation of stock lots to customer orders.
//
// Rules
//
//  1. Orders are handled one at a time: lowest priority number first, and for the
//     same priority the order placed first. Stock given to one order is not
//     available to the orders after it.
//  2. An order may list the same sku on more than one item line. The lines are
//     added together and the sku is allocated once, for the total quantity. The
//     skus of an order are allocated in alphabetical order.
//  3. A lot can be used only if it has stock left and has not expired. A lot with
//     an expiry date on or before `today` has expired. A lot without an expiry
//     date never expires.
//  4. Lots are used in this order: the earliest expiry date first; lots without an
//     expiry date after all lots that have one; then the lot received first.
//  5. When the order names a preferred warehouse, all usable lots in that
//     warehouse are used (in rule 4 order) before any lot in another warehouse.
//  6. An order that does not allow partial delivery gets either everything it
//     asked for or nothing. When any of its skus cannot be filled in full, the
//     order is rejected, it gets no picks, and the stock is left exactly as it
//     was before the order was handled.
//  7. An order that allows partial delivery gets as much as the stock allows. It
//     is "filled" when nothing is short, "partial" when something is short and
//     something was allocated, and "rejected" when nothing at all was allocated.
//  8. The result of an order lists its picks in the order they were made, and its
//     shortages (sku and missing quantity) in alphabetical order of sku. A
//     rejected order lists the full quantity of every sku as short.
//  9. allocate does not change the lots or the orders it is given. It returns the
//     results in the order the orders were handled, and the stock that is left.

import type { Lot, Order } from "./stock.ts";

export type OrderStatus = "filled" | "partial" | "rejected";

export interface Pick {
  sku: string;
  lotId: string;
  warehouse: string;
  quantity: number;
}

export interface Shortage {
  sku: string;
  quantity: number;
}

export interface OrderResult {
  orderId: string;
  status: OrderStatus;
  picks: Pick[];
  shortages: Shortage[];
}

export interface AllocationResult {
  orders: OrderResult[];
  remaining: Lot[];
}

export function handlingOrder(orders: Order[]): Order[] {
  return [...orders].sort((a, b) => {
    if (a.priority !== b.priority) {
      return a.priority - b.priority;
    }
    return a.createdSeq - b.createdSeq;
  });
}

// Total quantity asked for per sku, in alphabetical order of sku (rule 2).
export function combineItems(order: Order): Array<{ sku: string; quantity: number }> {
  const totals = new Map<string, number>();
  for (const item of order.items) {
    totals.set(item.sku, (totals.get(item.sku) ?? 0) + item.quantity);
  }
  return [...totals.entries()]
    .map(([sku, quantity]) => ({ sku, quantity }))
    .sort((a, b) => (a.sku < b.sku ? -1 : a.sku > b.sku ? 1 : 0));
}

function compareLots(a: Lot, b: Lot): number {
  if (a.expires !== b.expires) {
    if (a.expires === undefined) {
      return 1;
    }
    if (b.expires === undefined) {
      return -1;
    }
    return a.expires < b.expires ? -1 : 1;
  }
  return a.receivedSeq - b.receivedSeq;
}

// The lots that can serve the sku, in the order they are to be used (rules 3 to 5).
export function usableLots(lots: Lot[], sku: string, today: string, preferredWarehouse: string | undefined): Lot[] {
  const usable = lots.filter((lot) =>
    lot.sku === sku && lot.quantity > 0 && (lot.expires === undefined || lot.expires > today));
  usable.sort(compareLots);
  if (preferredWarehouse === undefined) {
    return usable;
  }
  const preferred = usable.filter((lot) => lot.warehouse === preferredWarehouse);
  const others = usable.filter((lot) => lot.warehouse !== preferredWarehouse);
  return [...preferred, ...others];
}

// Takes up to `quantity` of the sku from the lots, reducing them. Returns the
// picks made and the quantity that could not be taken.
function takeFromLots(lots: Lot[], sku: string, quantity: number, today: string,
                      preferredWarehouse: string | undefined): { picks: Pick[]; missing: number } {
  const picks: Pick[] = [];
  let missing = quantity;
  for (const lot of usableLots(lots, sku, today, preferredWarehouse)) {
    if (missing === 0) {
      break;
    }
    const taken = Math.min(lot.quantity, missing);
    lot.quantity -= taken;
    missing -= taken;
    picks.push({ sku, lotId: lot.lotId, warehouse: lot.warehouse, quantity: taken });
  }
  return { picks, missing };
}

function allocateOrder(lots: Lot[], order: Order, today: string): OrderResult {
  const wanted = combineItems(order);
  const picks: Pick[] = [];
  const shortages: Shortage[] = [];
  const quantitiesBefore = lots.map((lot) => lot.quantity);

  for (const { sku, quantity } of wanted) {
    const taken = takeFromLots(lots, sku, quantity, today, order.preferredWarehouse);
    if (taken.missing > 0 && !order.allowPartial) {
      lots.forEach((lot, index) => {
        lot.quantity = quantitiesBefore[index];
      });
      return {
        orderId: order.orderId,
        status: "rejected",
        picks: [],
        shortages: wanted.map((item) => ({ sku: item.sku, quantity: item.quantity })),
      };
    }
    picks.push(...taken.picks);
    if (taken.missing > 0) {
      shortages.push({ sku, quantity: taken.missing });
    }
  }

  let status: OrderStatus = "filled";
  if (shortages.length > 0) {
    status = picks.length > 0 ? "partial" : "rejected";
  }
  return { orderId: order.orderId, status, picks, shortages };
}

export function allocate(lots: Lot[], orders: Order[], today: string): AllocationResult {
  const working = lots.map((lot) => ({ ...lot }));
  const results: OrderResult[] = [];
  for (const order of handlingOrder(orders)) {
    results.push(allocateOrder(working, order, today));
  }
  return { orders: results, remaining: working };
}

// The quantity short per sku, added up over all orders, in alphabetical order
// of sku. This is what purchasing has to order.
export function shortageBySku(result: AllocationResult): Shortage[] {
  const totals = new Map<string, number>();
  for (const order of result.orders) {
    for (const shortage of order.shortages) {
      totals.set(shortage.sku, (totals.get(shortage.sku) ?? 0) + shortage.quantity);
    }
  }
  return [...totals.keys()].sort().map((sku) => ({ sku, quantity: totals.get(sku) ?? 0 }));
}

export function renderResult(result: AllocationResult): string {
  const out: string[] = [];
  for (const order of result.orders) {
    out.push(`${order.orderId}: ${order.status}`);
    for (const pick of order.picks) {
      out.push(`  pick ${pick.sku} ${pick.quantity} from ${pick.lotId} (${pick.warehouse})`);
    }
    for (const shortage of order.shortages) {
      out.push(`  short ${shortage.sku} ${shortage.quantity}`);
    }
  }
  out.push("remaining:");
  for (const lot of result.remaining) {
    out.push(`  ${lot.lotId} ${lot.sku} ${lot.warehouse} ${lot.quantity}`);
  }
  const toOrder = shortageBySku(result);
  if (toOrder.length > 0) {
    out.push("to order:");
    for (const shortage of toOrder) {
      out.push(`  ${shortage.sku} ${shortage.quantity}`);
    }
  }
  return out.join("\n");
}

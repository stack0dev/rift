// Stock lots and customer orders, and the text formats they are read from.
//
// Stock text, one lot per line:
//
//   lot <lotId> <sku> <warehouse> <quantity> <expiry date or ->
//
// Order text, an order line followed by its item lines:
//
//   order <orderId> priority <n> [prefer <warehouse>] [partial]
//   item <sku> <quantity>
//
// Empty lines and lines that start with # are skipped.

export interface Lot {
  lotId: string;
  sku: string;
  warehouse: string;
  quantity: number;
  // "YYYY-MM-DD", or undefined for stock that does not expire.
  expires: string | undefined;
  // Position in the stock list. A lower number was received earlier.
  receivedSeq: number;
}

export interface OrderItem {
  sku: string;
  quantity: number;
}

export interface Order {
  orderId: string;
  priority: number;
  preferredWarehouse: string | undefined;
  allowPartial: boolean;
  items: OrderItem[];
  // Position in the order list. A lower number was placed earlier.
  createdSeq: number;
}

export class StockError extends Error {}

const DATE_PATTERN = /^\d{4}-\d{2}-\d{2}$/;

function parseQuantity(text: string, lineNumber: number): number {
  if (!/^\d+$/.test(text)) {
    throw new StockError(`line ${lineNumber}: bad quantity "${text}"`);
  }
  return Number(text);
}

function contentLines(text: string): Array<{ words: string[]; lineNumber: number }> {
  const result: Array<{ words: string[]; lineNumber: number }> = [];
  const lines = text.split("\n");
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (line === "" || line.startsWith("#")) {
      continue;
    }
    result.push({ words: line.split(/\s+/), lineNumber: i + 1 });
  }
  return result;
}

export function parseStock(text: string): Lot[] {
  const lots: Lot[] = [];
  const seen = new Set<string>();
  for (const { words, lineNumber } of contentLines(text)) {
    if (words[0] !== "lot" || words.length !== 6) {
      throw new StockError(`line ${lineNumber}: expected "lot <lotId> <sku> <warehouse> <quantity> <expiry>"`);
    }
    const [, lotId, sku, warehouse, quantityText, expiryText] = words;
    if (seen.has(lotId)) {
      throw new StockError(`line ${lineNumber}: lot ${lotId} is listed twice`);
    }
    seen.add(lotId);
    if (expiryText !== "-" && !DATE_PATTERN.test(expiryText)) {
      throw new StockError(`line ${lineNumber}: bad expiry date "${expiryText}"`);
    }
    lots.push({
      lotId,
      sku,
      warehouse,
      quantity: parseQuantity(quantityText, lineNumber),
      expires: expiryText === "-" ? undefined : expiryText,
      receivedSeq: lots.length,
    });
  }
  return lots;
}

export function parseOrders(text: string): Order[] {
  const orders: Order[] = [];
  const seen = new Set<string>();
  let current: Order | undefined;
  for (const { words, lineNumber } of contentLines(text)) {
    if (words[0] === "order") {
      if (words.length < 4 || words[2] !== "priority" || !/^\d+$/.test(words[3])) {
        throw new StockError(`line ${lineNumber}: expected "order <orderId> priority <n>"`);
      }
      const orderId = words[1];
      if (seen.has(orderId)) {
        throw new StockError(`line ${lineNumber}: order ${orderId} is listed twice`);
      }
      seen.add(orderId);
      current = {
        orderId,
        priority: Number(words[3]),
        preferredWarehouse: undefined,
        allowPartial: false,
        items: [],
        createdSeq: orders.length,
      };
      let i = 4;
      while (i < words.length) {
        if (words[i] === "partial") {
          current.allowPartial = true;
          i += 1;
        } else if (words[i] === "prefer" && words[i + 1] !== undefined) {
          current.preferredWarehouse = words[i + 1];
          i += 2;
        } else {
          throw new StockError(`line ${lineNumber}: cannot read "${words[i]}"`);
        }
      }
      orders.push(current);
    } else if (words[0] === "item") {
      if (current === undefined) {
        throw new StockError(`line ${lineNumber}: item before any order`);
      }
      if (words.length !== 3) {
        throw new StockError(`line ${lineNumber}: expected "item <sku> <quantity>"`);
      }
      const quantity = parseQuantity(words[2], lineNumber);
      if (quantity < 1) {
        throw new StockError(`line ${lineNumber}: quantity must be 1 or more`);
      }
      current.items.push({ sku: words[1], quantity });
    } else {
      throw new StockError(`line ${lineNumber}: cannot read "${words[0]}"`);
    }
  }
  return orders;
}

export function availableBySku(lots: Lot[]): Map<string, number> {
  const totals = new Map<string, number>();
  for (const lot of lots) {
    totals.set(lot.sku, (totals.get(lot.sku) ?? 0) + lot.quantity);
  }
  return totals;
}

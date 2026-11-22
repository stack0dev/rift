// Share holdings kept as purchase lots.
//
// Rules
//
// 1. Every purchase is a lot: the day, the number of shares, and what was paid
//    for them in total (shares times price), in whole cents.
// 2. A sale takes shares from the oldest lots first, in the order the lots were
//    bought. A sale of more shares than are held is refused and changes
//    nothing.
// 3. When a sale takes only part of a lot, the cost that leaves with the sold
//    shares is the lot's cost times the shares taken, divided by the lot's
//    shares, rounded down. The lot keeps the rest of its shares and the rest
//    of its cost, so no cost is ever lost or made up.
// 4. The gain of a sale is what it brought in (shares times price) minus the
//    cost that left the lots.
// 5. A split of ratio n turns every share into n shares. It applies to every
//    lot of that symbol that exists when the split is read, on whatever day
//    the lot was bought, the day of the split included. A lot's cost does not
//    change in a split. Lots bought after the split line are not touched.
// 6. Days never go down from one line to the next.

export interface Lot {
  symbol: string;
  day: number;
  shares: number;
  costCents: number;
}

export interface Holdings {
  // Open lots, in the order they were bought.
  lots: Lot[];
  // Gains of all sales so far, per symbol.
  realized: Array<{ symbol: string; cents: number }>;
}

export interface SaleSummary {
  shares: number;
  proceedsCents: number;
  costCents: number;
  gainCents: number;
}

export type SellResult =
  | { ok: true; holdings: Holdings; sale: SaleSummary }
  | { ok: false; reason: "insufficient_shares" };

export function emptyHoldings(): Holdings {
  return { lots: [], realized: [] };
}

export function sharesHeld(holdings: Holdings, symbol: string): number {
  let total = 0;
  for (const lot of holdings.lots) {
    if (lot.symbol === symbol) {
      total += lot.shares;
    }
  }
  return total;
}

export function buy(holdings: Holdings, day: number, symbol: string, shares: number, priceCents: number): Holdings {
  const lot: Lot = { symbol, day, shares, costCents: shares * priceCents };
  return { lots: [...holdings.lots, lot], realized: holdings.realized };
}

function addRealized(realized: Array<{ symbol: string; cents: number }>, symbol: string, cents: number): Array<{ symbol: string; cents: number }> {
  let found = false;
  const result = realized.map((entry) => {
    if (entry.symbol !== symbol) {
      return entry;
    }
    found = true;
    return { symbol, cents: entry.cents + cents };
  });
  return found ? result : [...result, { symbol, cents }];
}

export function sell(holdings: Holdings, symbol: string, shares: number, priceCents: number): SellResult {
  if (sharesHeld(holdings, symbol) < shares) {
    return { ok: false, reason: "insufficient_shares" };
  }
  let toSell = shares;
  let costCents = 0;
  const lots: Lot[] = [];
  for (const lot of holdings.lots) {
    if (lot.symbol !== symbol || toSell === 0) {
      lots.push(lot);
      continue;
    }
    if (lot.shares <= toSell) {
      toSell -= lot.shares;
      costCents += lot.costCents;
      continue;
    }
    const product = lot.costCents * toSell;
    const leaving = (product - (product % lot.shares)) / lot.shares;
    costCents += leaving;
    lots.push({ symbol, day: lot.day, shares: lot.shares - toSell, costCents: lot.costCents - leaving });
    toSell = 0;
  }
  const proceedsCents = shares * priceCents;
  const sale: SaleSummary = { shares, proceedsCents, costCents, gainCents: proceedsCents - costCents };
  return { ok: true, holdings: { lots, realized: addRealized(holdings.realized, symbol, sale.gainCents) }, sale };
}

export function split(holdings: Holdings, day: number, symbol: string, ratio: number): Holdings {
  const lots = holdings.lots.map((lot) =>
    lot.symbol === symbol && lot.day < day
      ? { symbol: lot.symbol, day: lot.day, shares: lot.shares * ratio, costCents: lot.costCents }
      : lot);
  return { lots, realized: holdings.realized };
}

export interface Position {
  symbol: string;
  shares: number;
  costCents: number;
  lots: number;
  realizedCents: number;
}

// One position for every symbol that was ever bought, in alphabetical order.
export function positions(holdings: Holdings, symbols: string[]): Position[] {
  return symbols.map((symbol) => {
    let shares = 0;
    let costCents = 0;
    let lots = 0;
    for (const lot of holdings.lots) {
      if (lot.symbol === symbol) {
        shares += lot.shares;
        costCents += lot.costCents;
        lots += 1;
      }
    }
    let realizedCents = 0;
    for (const entry of holdings.realized) {
      if (entry.symbol === symbol) {
        realizedCents = entry.cents;
      }
    }
    return { symbol, shares, costCents, lots, realizedCents };
  });
}

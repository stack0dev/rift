// A vending machine that gives change from the coins it holds.
//
// Rules
//
// 1. A machine accepts a fixed list of coin values, in cents. `coins` has one
//    entry for each accepted value, highest value first, with the number of
//    coins of that value the machine holds (0 or more).
// 2. A sale names a product and the coins the customer inserted. It is refused,
//    with the first reason that applies:
//      unknown_product       the machine has no such product
//      sold_out              the product's stock is 0
//      bad_coin              an inserted coin has a value the machine does not accept
//      insufficient_payment  the inserted coins are worth less than the price
//      no_change             the exact change cannot be given
//    A refused sale changes nothing: the customer gets the inserted coins back.
// 3. The change is the value of the inserted coins minus the price. It is given
//    from the coins the machine holds, and the coins just inserted count as
//    held.
// 4. The change is given in as few coins as possible. When several ways use
//    the same number of coins, the way with more coins of the highest value is
//    taken; when that is equal too, the way with more coins of the next value,
//    and so on.
// 5. If any way of giving the exact change exists with the coins held, the
//    sale is not refused for no_change.
// 6. After a sale the product's stock is one lower, the inserted coins are in
//    the machine, and the coins of the change are out of it.

export interface CoinCount {
  value: number;
  count: number;
}

export interface Product {
  id: string;
  priceCents: number;
  stock: number;
}

export interface Machine {
  coins: CoinCount[];
  products: Product[];
}

export type RefusalReason = "unknown_product" | "sold_out" | "bad_coin" | "insufficient_payment" | "no_change";

export type ChangeResult = { ok: true; coins: CoinCount[] } | { ok: false };

export type SaleResult =
  | { ok: true; machine: Machine; change: CoinCount[] }
  | { ok: false; reason: RefusalReason };

// The coins to give for an amount, from the coins available (highest value
// first). The result lists only the values that are used, highest first.
export function makeChange(available: CoinCount[], amount: number): ChangeResult {
  const used: CoinCount[] = [];
  let remaining = amount;
  for (const coin of available) {
    let count = 0;
    while (count < coin.count && remaining >= coin.value) {
      remaining -= coin.value;
      count += 1;
    }
    if (count > 0) {
      used.push({ value: coin.value, count });
    }
  }
  if (remaining !== 0) {
    return { ok: false };
  }
  return { ok: true, coins: used };
}

function countOf(coins: CoinCount[], value: number): number {
  for (const coin of coins) {
    if (coin.value === value) {
      return coin.count;
    }
  }
  return 0;
}

function accepts(machine: Machine, value: number): boolean {
  for (const coin of machine.coins) {
    if (coin.value === value) {
      return true;
    }
  }
  return false;
}

export function coinTotal(coins: CoinCount[]): number {
  let total = 0;
  for (const coin of coins) {
    total += coin.value * coin.count;
  }
  return total;
}

export function sell(machine: Machine, productId: string, inserted: number[]): SaleResult {
  let product: Product = { id: "", priceCents: 0, stock: 0 };
  let found = false;
  for (const candidate of machine.products) {
    if (candidate.id === productId) {
      product = candidate;
      found = true;
    }
  }
  if (!found) {
    return { ok: false, reason: "unknown_product" };
  }
  if (product.stock === 0) {
    return { ok: false, reason: "sold_out" };
  }
  let paid = 0;
  for (const value of inserted) {
    if (!accepts(machine, value)) {
      return { ok: false, reason: "bad_coin" };
    }
    paid += value;
  }
  if (paid < product.priceCents) {
    return { ok: false, reason: "insufficient_payment" };
  }
  const withInserted = machine.coins.map((coin) => {
    let extra = 0;
    for (const value of inserted) {
      if (value === coin.value) {
        extra += 1;
      }
    }
    return { value: coin.value, count: coin.count + extra };
  });
  const change = makeChange(withInserted, paid - product.priceCents);
  if (!change.ok) {
    return { ok: false, reason: "no_change" };
  }
  const coins = withInserted.map((coin) => ({ value: coin.value, count: coin.count - countOf(change.coins, coin.value) }));
  const products = machine.products.map((p) => (p.id === productId ? { id: p.id, priceCents: p.priceCents, stock: p.stock - 1 } : p));
  return { ok: true, machine: { coins, products }, change: change.coins };
}

export function describeCoins(coins: CoinCount[]): string {
  const parts = coins.filter((coin) => coin.count > 0).map((coin) => `${coin.count}x${coin.value}`);
  return parts.length === 0 ? "nothing" : parts.join(" ");
}

export function describeMachine(machine: Machine): string {
  const stock = machine.products.map((p) => `${p.id}:${p.stock}`).join(" ");
  return `coins ${describeCoins(machine.coins)} (${coinTotal(machine.coins)}) stock ${stock}`;
}

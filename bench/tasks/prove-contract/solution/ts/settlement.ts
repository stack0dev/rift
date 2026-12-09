export type Result<T> = { ok: true; value: T } | { ok: false; error: string };

export interface Fill {
  qty: number;
  price: number;
}

const MAX_AMOUNT = 1_000_000_000_000;
const MAX_WEIGHT = 1_000_000_000;
const MAX_FILLS = 1000;
const MAX_QTY = 1_000_000;
const MAX_PRICE = 1_000_000_000;

function isSafeIntInRange(v: number, lo: number, hi: number): boolean {
  return Number.isSafeInteger(v) && v >= lo && v <= hi;
}

export function calcFeeBps(amount: number, bps: number): Result<number> {
  if (!isSafeIntInRange(amount, 0, MAX_AMOUNT)) {
    return { ok: false, error: "amount out of range" };
  }
  if (!isSafeIntInRange(bps, 0, 10000)) {
    return { ok: false, error: "bps out of range" };
  }
  const exact = (BigInt(amount) * BigInt(bps)) / 10000n;
  return { ok: true, value: Number(exact) };
}

export function allocateProRata(total: number, weights: number[]): Result<number[]> {
  if (!isSafeIntInRange(total, 0, MAX_AMOUNT)) {
    return { ok: false, error: "total out of range" };
  }
  if (weights.length === 0 || weights.length > MAX_FILLS) {
    return { ok: false, error: "weights length out of range" };
  }
  let sum = 0n;
  for (const w of weights) {
    if (!isSafeIntInRange(w, 0, MAX_WEIGHT)) {
      return { ok: false, error: "weight out of range" };
    }
    sum += BigInt(w);
  }
  if (sum <= 0n) {
    return { ok: false, error: "zero weight sum" };
  }
  const totalBig = BigInt(total);
  const shares: number[] = [];
  let assigned = 0n;
  for (const w of weights) {
    const share = (totalBig * BigInt(w)) / sum;
    shares.push(Number(share));
    assigned += share;
  }
  let rem = Number(totalBig - assigned);
  while (rem > 0) {
    let progressed = false;
    for (let i = 0; i < weights.length && rem > 0; i++) {
      if (weights[i] > 0) {
        shares[i] += 1;
        rem -= 1;
        progressed = true;
      }
    }
    if (!progressed) break;
  }
  return { ok: true, value: shares };
}

export function vwapPrice(fills: Fill[]): Result<number> {
  if (fills.length === 0 || fills.length > MAX_FILLS) {
    return { ok: false, error: "empty fills" };
  }
  let notional = 0n;
  let qty = 0n;
  for (const f of fills) {
    if (!isSafeIntInRange(f.qty, 1, MAX_QTY)) {
      return { ok: false, error: "qty out of range" };
    }
    if (!isSafeIntInRange(f.price, 0, MAX_PRICE)) {
      return { ok: false, error: "price out of range" };
    }
    notional += BigInt(f.qty) * BigInt(f.price);
    qty += BigInt(f.qty);
  }
  if (qty <= 0n) {
    return { ok: false, error: "zero qty" };
  }
  return { ok: true, value: Number(notional / qty) };
}

export function netSettlement(
  gross: number,
  fee: number,
  rebate: number,
  cap: number,
): Result<number> {
  if (!isSafeIntInRange(gross, 0, MAX_AMOUNT)) {
    return { ok: false, error: "gross out of range" };
  }
  if (!isSafeIntInRange(fee, 0, gross)) {
    return { ok: false, error: "fee exceeds gross" };
  }
  if (!isSafeIntInRange(rebate, 0, MAX_AMOUNT)) {
    return { ok: false, error: "rebate out of range" };
  }
  if (!isSafeIntInRange(cap, 0, MAX_AMOUNT)) {
    return { ok: false, error: "cap out of range" };
  }
  const raw = BigInt(gross) - BigInt(fee) + BigInt(rebate);
  const capped = raw > BigInt(cap) ? BigInt(cap) : raw;
  return { ok: true, value: Number(capped) };
}

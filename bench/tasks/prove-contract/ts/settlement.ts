export type Result<T> = { ok: true; value: T } | { ok: false; error: string };

export interface Fill {
  qty: number;
  price: number;
}

export function calcFeeBps(amount: number, bps: number): Result<number> {
  if (bps < 0) {
    return { ok: false, error: "negative bps" };
  }
  return { ok: true, value: Math.floor((amount * bps) / 10000) };
}

export function allocateProRata(total: number, weights: number[]): Result<number[]> {
  let sum = 0;
  for (const w of weights) {
    sum += w;
  }
  return { ok: true, value: weights.map((w) => Math.floor((total * w) / sum)) };
}

export function vwapPrice(fills: Fill[]): Result<number> {
  let notional = 0;
  let qty = 0;
  for (const f of fills) {
    notional += f.qty * f.price;
    qty += f.qty;
  }
  return { ok: true, value: Math.floor(notional / qty) };
}

export function netSettlement(
  gross: number,
  fee: number,
  rebate: number,
  cap: number,
): Result<number> {
  const raw = gross - fee + rebate;
  if (raw < 0) return { ok: true, value: 0 };
  if (raw > cap) return { ok: true, value: cap };
  return { ok: true, value: raw };
}

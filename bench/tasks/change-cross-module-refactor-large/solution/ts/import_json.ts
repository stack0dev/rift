import { minorDecimals, parseCurrency } from "./currency.ts";
import { type Money, type Res, err, moneyNew, ok } from "./money.ts";

export function parseMoneyText(raw: string): Res<Money> {
  const parts = raw.trim().split(" ");
  if (parts.length !== 2) return err("invalid money text");
  const cRes = parseCurrency(parts[1]!);
  if (!cRes.ok) return cRes;
  const c = cRes.value;
  const dec = minorDecimals(c);
  let num = parts[0]!;
  let neg = false;
  if (num.startsWith("-")) {
    neg = true;
    num = num.slice(1);
  }
  if (num.length === 0) return err("empty amount");
  const dot = num.split(".");
  if (dec === 0) {
    if (dot.length !== 1 || !/^\d+$/.test(dot[0]!)) {
      return err("zero-decimal currency cannot have fractional digits");
    }
    const w = Number(dot[0]!);
    if (!Number.isSafeInteger(w)) return err("amount out of safe integer range");
    return ok(moneyNew(neg ? -w : w, c));
  }
  if (dot.length !== 2 || !/^\d+$/.test(dot[0]!) || !/^\d{2}$/.test(dot[1]!)) {
    return err("expected 2 decimal places");
  }
  const whole = Number(dot[0]!);
  const frac = Number(dot[1]!);
  const mag = whole * 100 + frac;
  if (!Number.isSafeInteger(whole) || !Number.isSafeInteger(mag)) {
    return err("amount out of safe integer range");
  }
  return ok(moneyNew(neg ? -mag : mag, c));
}

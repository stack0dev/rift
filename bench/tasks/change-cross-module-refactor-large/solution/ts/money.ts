import { type Currency, currencyCode, currencyEq, minorDecimals } from "./currency.ts";

export interface Money {
  amount: number;
  currency: Currency;
}

export type Res<T> = { ok: true; value: T } | { ok: false; error: string };

export function ok<T>(value: T): Res<T> {
  return { ok: true, value };
}

export function err<T>(error: string): Res<T> {
  return { ok: false, error };
}

export function moneyNew(amount: number, currency: Currency): Money {
  return { amount, currency };
}

export function moneyZero(currency: Currency): Money {
  return { amount: 0, currency };
}

export function ensureSameCurrency(a: Money, b: Money): Res<Currency> {
  if (!currencyEq(a.currency, b.currency)) {
    return err(`currency mismatch: ${currencyCode(a.currency)} vs ${currencyCode(b.currency)}`);
  }
  return ok(a.currency);
}

export function moneyAdd(a: Money, b: Money): Res<Money> {
  const c = ensureSameCurrency(a, b);
  if (!c.ok) return c;
  return ok({ amount: a.amount + b.amount, currency: c.value });
}

export function moneySub(a: Money, b: Money): Res<Money> {
  const c = ensureSameCurrency(a, b);
  if (!c.ok) return c;
  return ok({ amount: a.amount - b.amount, currency: c.value });
}

export function moneyScaleBps(a: Money, bps: number): Money {
  return { amount: Math.trunc((a.amount * bps) / 10000), currency: a.currency };
}

export function moneyMul(a: Money, qty: number): Money {
  return { amount: a.amount * qty, currency: a.currency };
}

export function moneyMin(a: Money, b: Money): Res<Money> {
  const c = ensureSameCurrency(a, b);
  if (!c.ok) return c;
  return ok({ amount: a.amount < b.amount ? a.amount : b.amount, currency: c.value });
}

export function moneyMax(a: Money, b: Money): Res<Money> {
  const c = ensureSameCurrency(a, b);
  if (!c.ok) return c;
  return ok({ amount: a.amount > b.amount ? a.amount : b.amount, currency: c.value });
}

export function moneyFormat(m: Money): string {
  const code = currencyCode(m.currency);
  const dec = minorDecimals(m.currency);
  const neg = m.amount < 0;
  const v = neg ? -m.amount : m.amount;
  const sign = neg ? "-" : "";
  if (dec === 0) {
    return `${sign}${v} ${code}`;
  }
  const whole = Math.trunc(v / 100);
  const frac = v % 100;
  const fracStr = frac < 10 ? `0${frac}` : `${frac}`;
  return `${sign}${whole}.${fracStr} ${code}`;
}

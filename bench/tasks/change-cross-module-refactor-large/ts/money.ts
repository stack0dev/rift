export type Money = number;

export function moneyZero(): number {
  return 0;
}

export function moneyAdd(a: number, b: number): number {
  return a + b;
}

export function moneySub(a: number, b: number): number {
  return a - b;
}

export function moneyScaleBps(a: number, bps: number): number {
  return Math.trunc((a * bps) / 10000);
}

export function moneyMul(a: number, qty: number): number {
  return a * qty;
}

export function moneyMin(a: number, b: number): number {
  return a < b ? a : b;
}

export function moneyMax(a: number, b: number): number {
  return a > b ? a : b;
}

export function moneyFormat(amount: number): string {
  const neg = amount < 0;
  const v = neg ? -amount : amount;
  const whole = Math.trunc(v / 100);
  const frac = v % 100;
  const fracStr = frac < 10 ? `0${frac}` : `${frac}`;
  return `${neg ? "-" : ""}${whole}.${fracStr} USD`;
}

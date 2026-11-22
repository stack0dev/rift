// Amounts of money as a whole number of cents.

export class MoneyError extends Error {}

// 1234 -> "12.34", -5 -> "-0.05"
export function formatCents(cents: number): string {
  const sign = cents < 0 ? "-" : "";
  const abs = Math.abs(cents);
  const whole = Math.floor(abs / 100);
  const fraction = String(abs % 100).padStart(2, "0");
  return `${sign}${whole}.${fraction}`;
}

// "12.34" -> 1234, "7" -> 700, "0.5" -> 50. At most two decimals, no sign.
export function parseCents(text: string): number {
  const match = /^(\d+)(?:\.(\d{1,2}))?$/.exec(text);
  if (match === null) {
    throw new MoneyError(`cannot read amount "${text}"`);
  }
  const whole = Number(match[1]);
  const fraction = match[2] === undefined ? 0 : Number(match[2].padEnd(2, "0"));
  return whole * 100 + fraction;
}

export interface Money {
  cents: number;
  currency: string;
}

// { cents: 1234, currency: "EUR" } -> "12.34 EUR"
export function formatMoney(money: Money): string {
  return `${formatCents(money.cents)} ${money.currency}`;
}

// "12.34 EUR" -> { cents: 1234, currency: "EUR" }. One space, three capital letters.
export function parseMoney(text: string): Money {
  const match = /^(\S+) ([A-Z]{3})$/.exec(text);
  if (match === null) {
    throw new MoneyError(`cannot read amount "${text}"`);
  }
  return { cents: parseCents(match[1]), currency: match[2] };
}

// Adds amounts per currency. The result has one entry per currency that occurs,
// ordered by currency code.
export function sumByCurrency(amounts: Money[]): Money[] {
  const sums = new Map<string, number>();
  for (const amount of amounts) {
    sums.set(amount.currency, (sums.get(amount.currency) ?? 0) + amount.cents);
  }
  return [...sums.keys()].sort().map((currency) => ({ cents: sums.get(currency) ?? 0, currency }));
}

// "12.34 EUR, 5.00 USD", or "none" for an empty list.
export function formatTotals(totals: Money[]): string {
  return totals.length === 0 ? "none" : totals.map(formatMoney).join(", ");
}

// Splits an amount into `parts` amounts that add up to it. The parts differ by at
// most one cent, and the larger parts come first.
export function splitCents(cents: number, parts: number): number[] {
  if (!Number.isInteger(parts) || parts < 1) {
    throw new MoneyError("parts must be 1 or more");
  }
  const base = Math.floor(cents / parts);
  const extra = cents - base * parts;
  const result: number[] = [];
  for (let i = 0; i < parts; i++) {
    result.push(base + (i < extra ? 1 : 0));
  }
  return result;
}

export type Currency = "USD" | "EUR" | "JPY";

export function currencyCode(c: Currency): string {
  return c;
}

export function minorDecimals(c: Currency): number {
  return c === "JPY" ? 0 : 2;
}

export function currencyEq(a: Currency, b: Currency): boolean {
  return a === b;
}

export function parseCurrency(code: string): { ok: true; value: Currency } | { ok: false; error: string } {
  if (code === "USD" || code === "EUR" || code === "JPY") {
    return { ok: true, value: code };
  }
  return { ok: false, error: `unknown currency: ${code}` };
}

export function allCurrencies(): Currency[] {
  return ["USD", "EUR", "JPY"];
}

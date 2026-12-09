export function tierDiscountBps(name: string): number {
  if (name === "enterprise") return 1500;
  if (name === "pro") return 800;
  if (name === "starter") return 300;
  return 0;
}

export function tierMinSpend(name: string): number {
  if (name === "enterprise") return 5000;
  if (name === "pro") return 2000;
  return 0;
}

export function tierQualifies(name: string, subtotal: number): boolean {
  return subtotal >= tierMinSpend(name);
}

export type Line = {
  sku: string;
  unitCents: number;
  qty: number;
};

/**
 * The amount to charge for an order, in cents.
 *
 * 1. The subtotal is the sum of unitCents * qty over all lines.
 * 2. Orders with a subtotal of 10000 cents or more get 10% off; orders with a
 *    subtotal of 5000 cents or more get 5% off. The discount is rounded down to
 *    whole cents.
 * 3. Tax is 8.25% of the subtotal after the discount, rounded half up to whole cents.
 * 4. The total is the discounted subtotal plus tax.
 */
export function totalCents(lines: Line[]): number {
  const subtotal = lines.reduce((sum, l) => sum + l.unitCents * l.qty, 0);
  const discount = discountCents(subtotal);
  const tax = taxCents(subtotal - discount);
  return subtotal - discount + tax;
}

function discountCents(subtotal: number): number {
  if (subtotal >= 10000) {
    return Math.floor((subtotal * 10) / 100);
  }
  if (subtotal >= 5000) {
    return Math.floor((subtotal * 5) / 100);
  }
  return 0;
}

function taxCents(amount: number): number {
  return Math.floor((amount * 825 + 5000) / 10000);
}

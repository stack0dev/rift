/** A whole number from 1 to 999, with spaces allowed around it, or -1. */
export function parseQuantity(text: string): number {
  const t = text.trim();
  if (!/^[0-9]+$/.test(t)) {
    return -1;
  }
  const n = Number(t);
  if (n < 1 || n > 999) {
    return -1;
  }
  return n;
}

import { err, ok, type Result } from "./result.ts";

/** A whole number from 1 to 999, with spaces allowed around it. */
export function parseQuantity(text: string): Result<number> {
  const t = text.trim();
  if (!/^[0-9]+$/.test(t)) {
    return err(`"${text}" is not a whole number`);
  }
  const n = Number(t);
  if (n < 1 || n > 999) {
    return err(`quantity ${n} is outside 1 to 999`);
  }
  return ok(n);
}

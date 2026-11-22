// Invoice calculation. Every money value is a whole number of cents.
//
// Rules
//
// 1. The gross amount of a line is quantity * unitPriceCents. The quantity is a whole
//    number and is negative on a refund line.
// 2. A line with a proration is charged gross * daysUsed / daysInPeriod.
// 3. A line with a discount (a rate in basis points, 1 bp = 0.01%) is reduced by
//    that share of the prorated amount. The result is the line's net amount.
// 4. Every division in rules 2, 3 and 5 rounds to the nearest cent, and an exact half
//    rounds away from zero. A refund line is therefore always the exact negative of
//    the charge line it refunds.
// 5. Tax is charged per tax rate, not per line: the net amounts of all lines with
//    the same rate are added up, and the tax for that rate is computed and rounded
//    once on the sum. Tax groups are listed by rate, lowest first. A rate with no
//    lines does not appear.
// 6. subtotal = sum of net amounts. total = subtotal + tax.
// 7. Account credit is applied only against a positive total: the credit applied is
//    the smaller of the credit and the total, and is 0 when the total is 0 or
//    negative. amountDue = total - creditApplied (negative when the customer is
//    owed a refund). creditRemaining = credit - creditApplied.

export interface Proration {
  daysUsed: number;
  daysInPeriod: number;
}

export interface Line {
  description: string;
  quantity: number;
  unitPriceCents: number;
  taxRateBp: number;
  discountBp?: number;
  proration?: Proration;
}

export interface InvoiceInput {
  id: string;
  lines: Line[];
  creditCents: number;
}

export interface LineResult {
  description: string;
  grossCents: number;
  netCents: number;
}

export interface TaxGroup {
  rateBp: number;
  taxableCents: number;
  taxCents: number;
}

export interface Invoice {
  id: string;
  lines: LineResult[];
  subtotalCents: number;
  taxGroups: TaxGroup[];
  taxCents: number;
  totalCents: number;
  creditAppliedCents: number;
  creditRemainingCents: number;
  amountDueCents: number;
}

export class InvoiceError extends Error {}

const BP_SCALE = 10000;

// Divides two whole numbers and rounds the result to a whole number (rule 4).
export function divRound(numerator: number, denominator: number): number {
  if (denominator <= 0) {
    throw new InvoiceError("denominator must be positive");
  }
  const sign = numerator < 0 ? -1 : 1;
  const magnitude = Math.abs(numerator);
  const quotient = Math.floor(magnitude / denominator);
  const remainder = magnitude - quotient * denominator;
  const rounded = remainder * 2 >= denominator ? quotient + 1 : quotient;
  return rounded === 0 ? 0 : sign * rounded;
}

function isWholeNumber(n: number): boolean {
  return Number.isInteger(n);
}

function validateLine(line: Line, index: number): void {
  const where = `line ${index + 1}`;
  if (!isWholeNumber(line.quantity)) {
    throw new InvoiceError(`${where}: quantity must be a whole number`);
  }
  if (!isWholeNumber(line.unitPriceCents) || line.unitPriceCents < 0) {
    throw new InvoiceError(`${where}: unit price must be a whole number of cents, 0 or more`);
  }
  if (!isWholeNumber(line.taxRateBp) || line.taxRateBp < 0) {
    throw new InvoiceError(`${where}: tax rate must be 0 or more`);
  }
  if (line.discountBp !== undefined) {
    if (!isWholeNumber(line.discountBp) || line.discountBp < 0 || line.discountBp > BP_SCALE) {
      throw new InvoiceError(`${where}: discount must be between 0 and 10000 basis points`);
    }
  }
  if (line.proration !== undefined) {
    const { daysUsed, daysInPeriod } = line.proration;
    if (!isWholeNumber(daysInPeriod) || daysInPeriod <= 0) {
      throw new InvoiceError(`${where}: days in period must be positive`);
    }
    if (!isWholeNumber(daysUsed) || daysUsed < 0 || daysUsed > daysInPeriod) {
      throw new InvoiceError(`${where}: days used must be between 0 and days in period`);
    }
  }
}

export function lineAmounts(line: Line): LineResult {
  const grossCents = line.quantity * line.unitPriceCents;
  let amount = grossCents;
  if (line.proration !== undefined) {
    amount = divRound(amount * line.proration.daysUsed, line.proration.daysInPeriod);
  }
  if (line.discountBp !== undefined && line.discountBp > 0) {
    const discount = divRound(amount * line.discountBp, BP_SCALE);
    amount = amount - discount;
  }
  return { description: line.description, grossCents, netCents: amount };
}

function taxGroupsFor(lines: Line[], results: LineResult[]): TaxGroup[] {
  const byRate = new Map<number, TaxGroup>();
  for (let i = 0; i < lines.length; i++) {
    const rateBp = lines[i].taxRateBp;
    const netCents = results[i].netCents;
    let group = byRate.get(rateBp);
    if (group === undefined) {
      group = { rateBp, taxableCents: 0, taxCents: 0 };
      byRate.set(rateBp, group);
    }
    group.taxableCents += netCents;
  }
  for (const group of byRate.values()) {
    group.taxCents = divRound(group.taxableCents * group.rateBp, BP_SCALE);
  }
  return [...byRate.values()].sort((a, b) => a.rateBp - b.rateBp);
}

export function computeInvoice(input: InvoiceInput): Invoice {
  if (!isWholeNumber(input.creditCents) || input.creditCents < 0) {
    throw new InvoiceError("credit must be a whole number of cents, 0 or more");
  }
  input.lines.forEach(validateLine);

  const lines = input.lines.map(lineAmounts);
  const subtotalCents = lines.reduce((sum, line) => sum + line.netCents, 0);
  const taxGroups = taxGroupsFor(input.lines, lines);
  const taxCents = taxGroups.reduce((sum, group) => sum + group.taxCents, 0);
  const totalCents = subtotalCents + taxCents;

  const creditAppliedCents = totalCents > 0 ? Math.min(input.creditCents, totalCents) : 0;

  return {
    id: input.id,
    lines,
    subtotalCents,
    taxGroups,
    taxCents,
    totalCents,
    creditAppliedCents,
    creditRemainingCents: input.creditCents - creditAppliedCents,
    amountDueCents: totalCents - creditAppliedCents,
  };
}

export function formatCents(cents: number): string {
  const sign = cents < 0 ? "-" : "";
  const abs = Math.abs(cents);
  const whole = Math.floor(abs / 100);
  const fraction = String(abs % 100).padStart(2, "0");
  return `${sign}${whole}.${fraction}`;
}

function formatRate(rateBp: number): string {
  const whole = Math.floor(rateBp / 100);
  const fraction = String(rateBp % 100).padStart(2, "0");
  return `${whole}.${fraction}%`;
}

export function renderInvoice(invoice: Invoice): string {
  const out: string[] = [];
  out.push(`Invoice ${invoice.id}`);
  for (const line of invoice.lines) {
    out.push(`  ${line.description}: ${formatCents(line.netCents)} (gross ${formatCents(line.grossCents)})`);
  }
  out.push(`  Subtotal: ${formatCents(invoice.subtotalCents)}`);
  for (const group of invoice.taxGroups) {
    out.push(`  Tax ${formatRate(group.rateBp)} on ${formatCents(group.taxableCents)}: ${formatCents(group.taxCents)}`);
  }
  out.push(`  Total: ${formatCents(invoice.totalCents)}`);
  if (invoice.creditAppliedCents !== 0) {
    out.push(`  Credit applied: ${formatCents(invoice.creditAppliedCents)}`);
  }
  out.push(`  Credit remaining: ${formatCents(invoice.creditRemainingCents)}`);
  out.push(`  Amount due: ${formatCents(invoice.amountDueCents)}`);
  return out.join("\n");
}

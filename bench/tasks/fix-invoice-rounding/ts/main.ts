import { computeInvoice, renderInvoice } from "./invoice.ts";
import type { InvoiceInput } from "./invoice.ts";

// A sample invoice. Run: node --experimental-strip-types --no-warnings main.ts
const sample: InvoiceInput = {
  id: "INV-1001",
  creditCents: 500,
  lines: [
    { description: "Team plan, 12 seats", quantity: 12, unitPriceCents: 1500, taxRateBp: 825 },
    { description: "Extra storage (15 of 30 days)", quantity: 1, unitPriceCents: 999, taxRateBp: 825,
      proration: { daysUsed: 15, daysInPeriod: 30 } },
    { description: "Support add-on, 20% off", quantity: 1, unitPriceCents: 4900, taxRateBp: 0, discountBp: 2000 },
  ],
};

console.log(renderInvoice(computeInvoice(sample)));

import { customerExposure, overdue, summary } from "./fx.ts";
import type { Books } from "./fx.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const books: Books = {
  homeCurrency: "EUR",
  rates: [{ currency: "USD", fromDay: 0, perThousand: 920 }, { currency: "SEK", fromDay: 0, perThousand: 88 }],
  invoices: [
    { id: "INV-1", customer: "acme", currency: "USD", amountCents: 150000, issuedDay: 10 },
    { id: "INV-2", customer: "acme", currency: "EUR", amountCents: 40000, issuedDay: 12 },
    { id: "INV-3", customer: "nord", currency: "SEK", amountCents: 990000, issuedDay: 20 },
  ],
  payments: [
    { invoiceId: "INV-1", amountCents: 50000, paidDay: 25 },
    { invoiceId: "INV-3", amountCents: 990000, paidDay: 41 },
  ],
};
for (const line of summary(books, 45)) {
  console.log(line);
}
const exposure = customerExposure(books, "acme", 45);
console.log(`acme exposure ${exposure.ok ? exposure.cents : exposure.reason}`);
console.log(`overdue: ${overdue(books, 45, 30).join(" ")}`);

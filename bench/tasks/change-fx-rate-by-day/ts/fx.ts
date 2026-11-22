// Value of foreign-currency invoices in the home currency.
//
// Every amount is a whole number of cents of its own currency. A rate says how
// many home cents 1000 foreign cents are worth. Days are whole day numbers.
//
// Rules
//
// 1. An amount in the home currency is worth itself. An amount in another
//    currency is worth amount times rate divided by 1000, rounded to the
//    nearest home cent, a half rounding up. A currency without a rate has no
//    value (no_rate).
// 2. An invoice is in one currency. Payments on it are in the same currency.
//    What is open on an invoice is its amount minus its payments.
// 3. The exposure to a customer is the value of everything open on that
//    customer's invoices. If any of those values cannot be worked out, the
//    exposure cannot either.

export interface Rate {
  currency: string;
  perThousand: number;
}

export interface Invoice {
  id: string;
  customer: string;
  currency: string;
  amountCents: number;
  issuedDay: number;
}

export interface Payment {
  invoiceId: string;
  amountCents: number;
  paidDay: number;
}

export interface Books {
  homeCurrency: string;
  rates: Rate[];
  invoices: Invoice[];
  payments: Payment[];
}

export type Reason = "no_rate" | "unknown_invoice";

export type Money = { ok: true; cents: number } | { ok: false; reason: Reason };

export type RateResult = { ok: true; perThousand: number } | { ok: false; reason: "no_rate" };

// amount * rate / 1000, a half rounding up. The amount is 0 or more.
function scale(amountCents: number, perThousand: number): number {
  const product = amountCents * perThousand + 500;
  return (product - (product % 1000)) / 1000;
}

export function rateOf(books: Books, currency: string): RateResult {
  if (currency === books.homeCurrency) {
    return { ok: true, perThousand: 1000 };
  }
  for (const rate of books.rates) {
    if (rate.currency === currency) {
      return { ok: true, perThousand: rate.perThousand };
    }
  }
  return { ok: false, reason: "no_rate" };
}

export function toHome(books: Books, currency: string, amountCents: number): Money {
  const rate = rateOf(books, currency);
  if (!rate.ok) {
    return rate;
  }
  return { ok: true, cents: scale(amountCents, rate.perThousand) };
}

type InvoiceResult = { ok: true; invoice: Invoice } | { ok: false; reason: "unknown_invoice" };

function findInvoice(books: Books, invoiceId: string): InvoiceResult {
  for (const invoice of books.invoices) {
    if (invoice.id === invoiceId) {
      return { ok: true, invoice };
    }
  }
  return { ok: false, reason: "unknown_invoice" };
}

// The payments on an invoice, added up, in the invoice's currency.
export function paidForeign(books: Books, invoiceId: string): number {
  let total = 0;
  for (const payment of books.payments) {
    if (payment.invoiceId === invoiceId) {
      total += payment.amountCents;
    }
  }
  return total;
}

export function invoiceValue(books: Books, invoiceId: string): Money {
  const found = findInvoice(books, invoiceId);
  if (!found.ok) {
    return found;
  }
  return toHome(books, found.invoice.currency, found.invoice.amountCents);
}

export function receivedValue(books: Books, invoiceId: string): Money {
  const found = findInvoice(books, invoiceId);
  if (!found.ok) {
    return found;
  }
  return toHome(books, found.invoice.currency, paidForeign(books, invoiceId));
}

export function openValue(books: Books, invoiceId: string): Money {
  const found = findInvoice(books, invoiceId);
  if (!found.ok) {
    return found;
  }
  return toHome(books, found.invoice.currency, found.invoice.amountCents - paidForeign(books, invoiceId));
}

export function customerExposure(books: Books, customer: string): Money {
  let total = 0;
  for (const invoice of books.invoices) {
    if (invoice.customer !== customer) {
      continue;
    }
    const open = openValue(books, invoice.id);
    if (!open.ok) {
      return open;
    }
    total += open.cents;
  }
  return { ok: true, cents: total };
}

// The invoices with something open that were issued more than `days` days
// before `today`, in the order of the books.
export function overdue(books: Books, today: number, days: number): string[] {
  return books.invoices
    .filter((invoice) => today - invoice.issuedDay > days && invoice.amountCents - paidForeign(books, invoice.id) > 0)
    .map((invoice) => invoice.id);
}

function show(money: Money): string {
  return money.ok ? `${money.cents}` : money.reason;
}

// One line per invoice, in the order of the books.
export function summary(books: Books): string[] {
  return books.invoices.map((invoice) =>
    `${invoice.id} ${invoice.customer} ${invoice.amountCents} ${invoice.currency}: value ${show(invoiceValue(books, invoice.id))} ` +
    `received ${show(receivedValue(books, invoice.id))} open ${show(openValue(books, invoice.id))}`);
}

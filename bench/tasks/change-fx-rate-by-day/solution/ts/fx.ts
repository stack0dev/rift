// Value of foreign-currency invoices in the home currency.
//
// Every amount is a whole number of cents of its own currency. A rate says how
// many home cents 1000 foreign cents are worth, from a given day on. Days are
// whole day numbers.
//
// Rules
//
// 1. A rate applies from its fromDay until a rate of the same currency with a
//    later fromDay takes over. Before a currency's earliest fromDay it has no
//    rate (no_rate). Of two rates with the same currency and fromDay, the one
//    later in the list applies. The home currency is always 1000.
// 2. An amount is worth amount times rate divided by 1000, rounded to the
//    nearest home cent, a half rounding up.
// 3. An invoice is valued at the rate of its issue day, a payment at the rate
//    of its paid day, and what is open as of a day at the rate of that day.
// 4. The realized gain of a payment is its value at its paid day minus its
//    value at the invoice's issue day. The unrealized gain as of a day is the
//    open value as of that day minus the open amount's value at the issue day.
// 5. The exposure to a customer is the value of everything open on that
//    customer's invoices. If any of those values cannot be worked out, the
//    exposure cannot either.

export interface Rate {
  currency: string;
  fromDay: number;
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

export function rateOn(books: Books, currency: string, day: number): RateResult {
  if (currency === books.homeCurrency) {
    return { ok: true, perThousand: 1000 };
  }
  let found = false;
  let bestDay = 0;
  let perThousand = 0;
  for (const rate of books.rates) {
    if (rate.currency === currency && rate.fromDay <= day && (!found || rate.fromDay >= bestDay)) {
      found = true;
      bestDay = rate.fromDay;
      perThousand = rate.perThousand;
    }
  }
  if (!found) {
    return { ok: false, reason: "no_rate" };
  }
  return { ok: true, perThousand };
}

export function toHome(books: Books, currency: string, amountCents: number, day: number): Money {
  const rate = rateOn(books, currency, day);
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

function paymentsUpTo(books: Books, invoiceId: string, asOf: number): Payment[] {
  return books.payments.filter((payment) => payment.invoiceId === invoiceId && payment.paidDay <= asOf);
}

// The payments on an invoice made on or before asOf, added up, in the
// invoice's currency.
export function paidForeign(books: Books, invoiceId: string, asOf: number): number {
  let total = 0;
  for (const payment of paymentsUpTo(books, invoiceId, asOf)) {
    total += payment.amountCents;
  }
  return total;
}

export function invoiceValue(books: Books, invoiceId: string): Money {
  const found = findInvoice(books, invoiceId);
  if (!found.ok) {
    return found;
  }
  return toHome(books, found.invoice.currency, found.invoice.amountCents, found.invoice.issuedDay);
}

export function receivedValue(books: Books, invoiceId: string, asOf: number): Money {
  const found = findInvoice(books, invoiceId);
  if (!found.ok) {
    return found;
  }
  let total = 0;
  for (const payment of paymentsUpTo(books, invoiceId, asOf)) {
    const value = toHome(books, found.invoice.currency, payment.amountCents, payment.paidDay);
    if (!value.ok) {
      return value;
    }
    total += value.cents;
  }
  return { ok: true, cents: total };
}

export function openValue(books: Books, invoiceId: string, asOf: number): Money {
  const found = findInvoice(books, invoiceId);
  if (!found.ok) {
    return found;
  }
  return toHome(books, found.invoice.currency, found.invoice.amountCents - paidForeign(books, invoiceId, asOf), asOf);
}

export function realizedGain(books: Books, invoiceId: string, asOf: number): Money {
  const found = findInvoice(books, invoiceId);
  if (!found.ok) {
    return found;
  }
  let total = 0;
  for (const payment of paymentsUpTo(books, invoiceId, asOf)) {
    const atPaid = toHome(books, found.invoice.currency, payment.amountCents, payment.paidDay);
    if (!atPaid.ok) {
      return atPaid;
    }
    const atIssue = toHome(books, found.invoice.currency, payment.amountCents, found.invoice.issuedDay);
    if (!atIssue.ok) {
      return atIssue;
    }
    total += atPaid.cents - atIssue.cents;
  }
  return { ok: true, cents: total };
}

export function unrealizedGain(books: Books, invoiceId: string, asOf: number): Money {
  const found = findInvoice(books, invoiceId);
  if (!found.ok) {
    return found;
  }
  const open = found.invoice.amountCents - paidForeign(books, invoiceId, asOf);
  const now = toHome(books, found.invoice.currency, open, asOf);
  if (!now.ok) {
    return now;
  }
  const atIssue = toHome(books, found.invoice.currency, open, found.invoice.issuedDay);
  if (!atIssue.ok) {
    return atIssue;
  }
  return { ok: true, cents: now.cents - atIssue.cents };
}

export function customerExposure(books: Books, customer: string, asOf: number): Money {
  let total = 0;
  for (const invoice of books.invoices) {
    if (invoice.customer !== customer || invoice.issuedDay > asOf) {
      continue;
    }
    const open = openValue(books, invoice.id, asOf);
    if (!open.ok) {
      return open;
    }
    total += open.cents;
  }
  return { ok: true, cents: total };
}

// The invoices with something open as of today that were issued more than
// `days` days before `today`, in the order of the books.
export function overdue(books: Books, today: number, days: number): string[] {
  return books.invoices
    .filter((invoice) => today - invoice.issuedDay > days && invoice.amountCents - paidForeign(books, invoice.id, today) > 0)
    .map((invoice) => invoice.id);
}

function show(money: Money): string {
  return money.ok ? `${money.cents}` : money.reason;
}

// One line per invoice issued on or before asOf, in the order of the books.
export function summary(books: Books, asOf: number): string[] {
  return books.invoices.filter((invoice) => invoice.issuedDay <= asOf).map((invoice) =>
    `${invoice.id} ${invoice.customer} ${invoice.amountCents} ${invoice.currency}: value ${show(invoiceValue(books, invoice.id))} ` +
    `received ${show(receivedValue(books, invoice.id, asOf))} open ${show(openValue(books, invoice.id, asOf))} ` +
    `realized ${show(realizedGain(books, invoice.id, asOf))} unrealized ${show(unrealizedGain(books, invoice.id, asOf))}`);
}

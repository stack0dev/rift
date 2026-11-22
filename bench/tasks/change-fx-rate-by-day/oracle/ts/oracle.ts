import {
  customerExposure, invoiceValue, openValue, overdue, paidForeign, rateOn, realizedGain, receivedValue, summary, toHome, unrealizedGain,
} from "./fx.ts";
import type { Books, Money } from "./fx.ts";

const books: Books = {
  homeCurrency: "EUR",
  rates: [
    { currency: "USD", fromDay: 30, perThousand: 931 },
    { currency: "USD", fromDay: 10, perThousand: 920 },
    { currency: "USD", fromDay: 50, perThousand: 905 },
    { currency: "SEK", fromDay: 20, perThousand: 88 },
    { currency: "SEK", fromDay: 40, perThousand: 91 },
    { currency: "USD", fromDay: 30, perThousand: 933 },
    { currency: "JPY", fromDay: 0, perThousand: 6 },
    { currency: "JPY", fromDay: 45, perThousand: 7 },
    { currency: "EUR", fromDay: 0, perThousand: 5 },
  ],
  invoices: [
    { id: "A1", customer: "acme", currency: "USD", amountCents: 150000, issuedDay: 10 },
    { id: "A2", customer: "acme", currency: "EUR", amountCents: 40000, issuedDay: 12 },
    { id: "A3", customer: "acme", currency: "USD", amountCents: 33333, issuedDay: 29 },
    { id: "N1", customer: "nord", currency: "SEK", amountCents: 990000, issuedDay: 20 },
    { id: "N2", customer: "nord", currency: "SEK", amountCents: 500, issuedDay: 15 },
    { id: "N3", customer: "nord", currency: "USD", amountCents: 1000, issuedDay: 35 },
    { id: "T1", customer: "toyo", currency: "JPY", amountCents: 1234567, issuedDay: 44 },
    { id: "T2", customer: "toyo", currency: "JPY", amountCents: 83, issuedDay: 0 },
    { id: "Z1", customer: "zeta", currency: "CHF", amountCents: 7000, issuedDay: 5 },
    { id: "E1", customer: "early", currency: "USD", amountCents: 20000, issuedDay: 4 },
    { id: "L1", customer: "late", currency: "USD", amountCents: 77777, issuedDay: 60 },
  ],
  payments: [
    { invoiceId: "A1", amountCents: 50000, paidDay: 25 },
    { invoiceId: "A1", amountCents: 33333, paidDay: 30 },
    { invoiceId: "A1", amountCents: 1, paidDay: 49 },
    { invoiceId: "A1", amountCents: 66666, paidDay: 50 },
    { invoiceId: "A2", amountCents: 15000, paidDay: 31 },
    { invoiceId: "A3", amountCents: 33333, paidDay: 55 },
    { invoiceId: "N1", amountCents: 495001, paidDay: 39 },
    { invoiceId: "N1", amountCents: 494999, paidDay: 40 },
    { invoiceId: "N2", amountCents: 250, paidDay: 22 },
    { invoiceId: "T1", amountCents: 617283, paidDay: 44 },
    { invoiceId: "T1", amountCents: 617283, paidDay: 45 },
    { invoiceId: "T2", amountCents: 83, paidDay: 46 },
    { invoiceId: "E1", amountCents: 5000, paidDay: 12 },
    { invoiceId: "E1", amountCents: 5000, paidDay: 9 },
    { invoiceId: "X9", amountCents: 5, paidDay: 1 },
  ],
};

const m = (money: Money): string => (money.ok ? `${money.cents}` : money.reason);

console.log("== rates");
for (const currency of ["USD", "SEK", "JPY", "EUR", "CHF"]) {
  console.log(`${currency}: ${[0, 9, 10, 19, 20, 29, 30, 39, 40, 44, 45, 49, 50, 999].map((day) => {
    const rate = rateOn(books, currency, day);
    return `${day}=${rate.ok ? rate.perThousand : rate.reason}`;
  }).join(" ")}`);
}
console.log([
  toHome(books, "USD", 1000, 10), toHome(books, "USD", 1000, 30), toHome(books, "USD", 1, 30), toHome(books, "USD", 0, 30),
  toHome(books, "USD", 1000, 9), toHome(books, "JPY", 83, 0), toHome(books, "JPY", 84, 0), toHome(books, "JPY", 250, 44),
  toHome(books, "JPY", 71, 45), toHome(books, "JPY", 72, 45), toHome(books, "EUR", 12345, 3), toHome(books, "CHF", 5, 100),
].map(m).join(" "));

console.log("== invoices");
const ids = [...books.invoices.map((invoice) => invoice.id), "Q0"];
for (const id of ids) {
  console.log(`${id}: value ${m(invoiceValue(books, id))}`);
  for (const asOf of [0, 12, 25, 30, 39, 40, 45, 49, 50, 60]) {
    console.log(`  as of ${asOf}: paid ${paidForeign(books, id, asOf)} received ${m(receivedValue(books, id, asOf))} ` +
      `open ${m(openValue(books, id, asOf))} realized ${m(realizedGain(books, id, asOf))} unrealized ${m(unrealizedGain(books, id, asOf))}`);
  }
}

console.log("== customers");
for (const customer of ["acme", "nord", "toyo", "zeta", "early", "late", "nobody"]) {
  console.log(`${customer}: ${[5, 11, 20, 29, 36, 44, 50, 59, 60].map((asOf) => `${asOf}=${m(customerExposure(books, customer, asOf))}`).join(" ")}`);
}

console.log("== overdue");
for (const [today, days] of [[45, 30], [45, 0], [30, 9], [50, 10], [100, 30], [25, 10], [39, 18], [40, 18]]) {
  console.log(`today ${today}, ${days} days: ${overdue(books, today, days).join(" ") || "-"}`);
}

console.log("== summaries");
for (const asOf of [3, 22, 45, 61]) {
  console.log(`as of ${asOf}`);
  for (const line of summary(books, asOf)) {
    console.log(`  ${line}`);
  }
}

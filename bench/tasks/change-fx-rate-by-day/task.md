The books keep one exchange rate per currency, so every invoice and payment is valued at today's rate. Rates change from day to day, and the accountants need each amount valued at the rate of the right day. Change `fx.ts` as follows.

`Rate` becomes `{ currency: string; fromDay: number; perThousand: number }`. A rate applies from its `fromDay` on, until a rate of the same currency with a later `fromDay` takes over. Before a currency's earliest `fromDay` it has no rate. If two rates have the same currency and `fromDay`, the one later in the list applies. The home currency is always 1000.

Functions (all take `books: Books` first; `Money`, `RateResult`, `Books`, `Invoice`, `Payment` keep their shape):

- `rateOn(books, currency: string, day: number): RateResult` replaces `rateOf`.
- `toHome(books, currency: string, amountCents: number, day: number): Money` values an amount at the rate of that day.
- `invoiceValue(books, invoiceId: string): Money` values the invoice amount at the rate of its issue day.
- `paidForeign(books, invoiceId: string, asOf: number): number` adds up the payments with a paid day on or before `asOf`.
- `receivedValue(books, invoiceId: string, asOf: number): Money` values each payment made on or before `asOf` at the rate of its own paid day, each rounded on its own, and adds them up.
- `openValue(books, invoiceId: string, asOf: number): Money` values what is open after the payments made on or before `asOf`, at the rate of day `asOf`.
- New `realizedGain(books, invoiceId: string, asOf: number): Money`: for each payment made on or before `asOf`, its value at the rate of its paid day minus its value at the rate of the invoice's issue day, added up. The result may be negative.
- New `unrealizedGain(books, invoiceId: string, asOf: number): Money`: the open value as of `asOf` minus the value of the same open amount at the rate of the invoice's issue day. The result may be negative.
- `customerExposure(books, customer: string, asOf: number): Money` adds up `openValue` as of `asOf` for the customer's invoices issued on or before `asOf`.
- `overdue(books, today: number, days: number): string[]` keeps its parameters; what is open is what is open as of `today`.
- `summary(books, asOf: number): string[]` has one line per invoice issued on or before `asOf`: `<id> <customer> <amount> <currency>: value <v> received <r> open <o> realized <g> unrealized <u>`, each figure as of `asOf`, and a figure that cannot be worked out printed as its reason, as today.

A function whose value needs a rate that does not exist returns `no_rate`, also when only one of several payments lacks one. `main.ts` must still run; give its two rates `fromDay: 0` and pass day 45 where a day is needed.

In Rift: the file is `fx.rift`, names are in lower_snake_case (`rateOn` is `rate_on`, `fromDay` is `from_day`), and `main.rift` runs with `rift run . --entry main.main`. `Money` and `RateResult` are both `Result<I64, Reason>`: `Ok(cents)` or `Ok(per_thousand)`, and `Err(reason)`. A `string` is `Text`, a `number` is `I64`, and a `string[]` is `List<Text>`.

# change-fx-rate-by-day

Kind: change an interface with many callers. Domain: foreign-currency valuation of invoices. Difficulty: medium. 177 lines. The rate lookup is reached from seven functions.

The change: a rate lookup by currency gains a second key, the day. Every caller has to decide which day it means: the invoice's issue day (`invoiceValue`), each payment's own paid day (`receivedValue`), the as-of day (`openValue`, `customerExposure`), and two days at once for the new `realizedGain` and `unrealizedGain`. Payments after the as-of day must be left out. `receivedValue` can no longer convert the sum of the payments; it must convert each payment at its own rate and add the rounded results.

Things the check looks at: the rate that applies on a day (latest `fromDay` not after it; the later list entry when two share a `fromDay`; no rate before the first), a payment on a day without a rate making the whole figure `no_rate`, as-of days before and after each payment, the home currency ignoring a rate entry for itself.

Language independence: the types are records of text and whole numbers, and adding a parameter breaks the same calls everywhere. The difficulty is choosing the right day in each caller. Rounding is half up on non-negative whole numbers, written out with a remainder.

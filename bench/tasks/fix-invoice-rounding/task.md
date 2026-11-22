Three customers have reported invoice amounts that do not match their own calculation.

1. An invoice with three lines of 0.99 each, all taxed at 7.25%, shows 0.21 tax. The customer's accountant gets 0.22, computing the tax once on the 2.97.
2. A refund line for a prorated charge (quantity -1, 4.99, 15 of 30 days) comes out as -2.49, while the original charge was 2.50, so the refund does not cancel the charge.
3. An invoice whose total is negative (more refunded than charged) for a customer with 10.00 of account credit shows a "credit applied" line with a negative amount, and the customer's remaining credit goes up.

The rules for all of this are written in the comment at the top of `invoice.ts`. Make the calculation follow those rules in every case, not only in these three. Do not change the exported names, the shape of the result, or the rendered text format. You can run a sample with `node --experimental-strip-types --no-warnings main.ts`.

In Rift: the file is `invoice.rift`, names are in lower_snake_case (`divRound` is `div_round`), a function that raises an error in TypeScript returns `Err`, and the sample runs with `rift run . --entry main.main`.

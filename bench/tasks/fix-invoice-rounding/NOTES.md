# fix-invoice-rounding

Kind: fix a bug from a report. Domain: billing. Difficulty: medium.

Three faults in `invoice.ts`:

1. `divRound` uses the platform's float rounding, which rounds a negative half toward zero (-2.5 gives -2). Rule 4 asks for halves away from zero. The fix must use whole-number arithmetic (the oracle calls `divRound` with 99999999985/10, which is exact in a 64-bit float but would not be if the fix added 0.5 to a quotient carelessly; it also checks that -1/3 prints `0`, not `-0`).
2. `taxGroupsFor` rounds tax per line and adds the rounded values. Rule 5 asks for one rounding per tax rate on the sum.
3. `computeInvoice` applies `min(credit, total)` even when the total is negative, giving a negative credit applied. Rule 7 says 0.

The check prints 13 invoices, a table of `divRound` results, `formatCents` values, and whether 5 invalid inputs are refused (no message wording is compared). Cases the report does not mention: discount on refund lines (A9), negative tax on a refund group (A10), a zero total with credit (A13), an invoice with no lines (A7).

When porting, keep the result of dividing a negative number exact: a language whose integer division truncates and one whose division floors both need the sign handled as in the solution.

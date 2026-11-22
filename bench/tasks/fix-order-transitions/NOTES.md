# fix-order-transitions

Kind: fix a bug from a report. Domain: order workflow (state machine). Difficulty: medium.

Faults in `orders.ts`:

1. `cancel` refuses only `delivered` (final states are refused earlier in `apply`), so it accepts `packed` and `shipped`. Rule 5 allows only draft, placed, paid. The report names shipped; packed is checked too.
2. `pay` adds the amount to `paidCents` before the over-total test, so a refused payment still changes the order (rule 8). After that the order can never be paid in full.
3. `refund` compares the amount with `paidCents` instead of what is left to refund, so partial refunds can add up to more than was paid, and the order then never reaches `refunded`.

The check runs 16 event scripts and prints the outcome of each event (accepted, or the refusal reason code, which is part of the interface), whether a refused event changed the order (compared by serializing the order before and after), the final description and the history. It then tries `cancel` from each of the 8 states. No case depends on which of two possible refusal reasons is reported first.

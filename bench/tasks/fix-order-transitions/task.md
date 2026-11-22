Support has escalated three problems with orders.

- An order that had already been shipped was cancelled from the customer's account page, and the system accepted it and marked the money as returned.
- A customer tried to pay 30.00 on an order with 24.50 left to pay. The payment was refused, as it should be, but afterwards the order showed 30.00 more as paid.
- A delivered order of 24.50 was refunded 20.00 and then 20.00 again. Both refunds were accepted.

The rules for the order life cycle are in the comment at the top of `orders.ts`. Make `apply` follow them for every event in every state. Keep the exported names, the event and result shapes, the refusal reasons, and the text of the history entries as they are. You can run a sample with `node --experimental-strip-types --no-warnings main.ts`.

In Rift: the file is `orders.rift`, names are in lower_snake_case (`newOrder` is `new_order`), `apply` returns an `Applied` record that holds the order after the event and the result, and the sample runs with `rift run . --entry main.main`.

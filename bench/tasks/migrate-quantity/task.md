`parse_quantity` returns -1 for bad input, and its callers silently drop the bad lines. Change it so errors are reported.

- `parse_quantity` returns a Result: the quantity, or an error message. A quantity is written only with the digits 0 to 9 (no sign) and is from 1 to 999, with spaces allowed around it. The messages are exactly:
  - `"x" is not a whole number` (with the input in double quotes, as given, before trimming)
  - `quantity 1000 is outside 1 to 999` (with the parsed number)
- `add_line` returns a Result: the cart with the new line, or the error from `parse_quantity` prefixed with the SKU and `: `, for example `pen: quantity 0 is outside 1 to 999`.
- `parse_order_lines` returns a Result: the cart, or the error from the first bad line prefixed with `line N: `, counting lines from 1, for example `line 2: pen: "two" is not a whole number`. A line without a comma is an error: `line N: expected sku,quantity`. Empty lines are skipped, but still counted.

Keep the names of the functions. In TypeScript, use the `Result` type in `result.ts`; in other languages use the language's own Result type.

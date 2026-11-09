import { parseQuantity } from "./quantity.ts";
import { parseOrderLines } from "./orders.ts";

for (const q of [" 7 ", "abc", "0", "1000", "999", "", "12x"]) {
  const r = parseQuantity(q);
  console.log(r.ok ? `quantity ${r.value}` : `error: ${r.error}`);
}
for (const t of ["pen,2\nlamp, 1", "pen,2\nlamp,two", "pen,0", "desk,1000", "\npen,3\n\nlamp", "cup, 12 \nplate,999", "mug,+3", "mug,-3"]) {
  const r = parseOrderLines(t);
  console.log(r.ok ? "ok: " + r.value.lines.map((l) => `${l.sku} x${l.qty}`).join(", ") : `error: ${r.error}`);
}

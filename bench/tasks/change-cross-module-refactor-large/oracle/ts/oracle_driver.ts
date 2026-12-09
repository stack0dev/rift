import "./main.ts";
import { parseMoneyText } from "./import_json.ts";
import { moneyFormat, moneySub } from "./money.ts";

function must<T>(r: { ok: true; value: T } | { ok: false; error: string }): T {
  if (!r.ok) throw new Error(r.error);
  return r.value;
}

const negEur = must(parseMoneyText("-0.05 EUR"));
const jpy0 = must(parseMoneyText("0 JPY"));
const jpyNeg = must(parseMoneyText("-42 JPY"));
console.log(`ORC_FMT ${moneyFormat(negEur)} | ${moneyFormat(jpy0)} | ${moneyFormat(jpyNeg)}`);
const sub = moneySub(must(parseMoneyText("1.00 EUR")), must(parseMoneyText("100 JPY")));
console.log(sub.ok ? "ORC_SUB BAD" : `ORC_SUB ${sub.error}`);
const p = must(parseMoneyText("-999 JPY"));
console.log(`ORC_PARSE ${moneyFormat(p)}`);

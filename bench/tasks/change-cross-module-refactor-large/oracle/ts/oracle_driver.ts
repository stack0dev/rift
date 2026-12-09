import "./main.ts";
import { parseMoneyText } from "./import_json.ts";
import { moneyFormat, moneyNew, moneySub } from "./money.ts";

const negEur = moneyNew(-5, "EUR");
const jpy0 = moneyNew(0, "JPY");
const jpyNeg = moneyNew(-42, "JPY");
console.log(`ORC_FMT ${moneyFormat(negEur)} | ${moneyFormat(jpy0)} | ${moneyFormat(jpyNeg)}`);
const sub = moneySub(moneyNew(100, "EUR"), moneyNew(100, "JPY"));
console.log(sub.ok ? "ORC_SUB BAD" : `ORC_SUB ${sub.error}`);
const p = parseMoneyText("-999 JPY");
if (!p.ok) throw new Error(p.error);
console.log(`ORC_PARSE ${moneyFormat(p.value)}`);

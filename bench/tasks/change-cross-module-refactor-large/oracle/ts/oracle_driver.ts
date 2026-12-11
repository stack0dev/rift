import "./main.ts";
import { parseCurrency } from "./currency.ts";
import { formatPayoutJson, formatRollupJson } from "./export_json.ts";
import { parseMoneyText } from "./import_json.ts";
import { type Invoice } from "./invoice.ts";
import { moneyFormat, moneyMax, moneyMin, moneySub } from "./money.ts";
import { buildPayoutBatch, settleSingleCurrency } from "./payout.ts";
import { type RefundOutcome } from "./refund.ts";
import { buildMerchantRollup } from "./report_merchant.ts";

function must<T>(r: { ok: true; value: T } | { ok: false; error: string }): T {
  if (!r.ok) throw new Error(r.error);
  return r.value;
}

const negEur = must(parseMoneyText("-0.05 EUR"));
const jpy0 = must(parseMoneyText("0 JPY"));
const jpyNeg = must(parseMoneyText("-42 JPY"));
console.log(`ORC_FMT ${moneyFormat(negEur)} | ${moneyFormat(jpy0)} | ${moneyFormat(jpyNeg)}`);
const e1 = must(parseMoneyText("1.00 EUR"));
const j1 = must(parseMoneyText("100 JPY"));
const sub = moneySub(e1, j1);
console.log(sub.ok ? "ORC_SUB BAD" : `ORC_SUB ${sub.error}`);
const mn = moneyMin(e1, j1);
console.log(mn.ok ? "ORC_MIN BAD" : `ORC_MIN ${mn.error}`);
const mx = moneyMax(e1, j1);
console.log(mx.ok ? "ORC_MAX BAD" : `ORC_MAX ${mx.error}`);
const p = must(parseMoneyText("-999 JPY"));
console.log(`ORC_PARSE ${moneyFormat(p)}`);

const u0 = must(parseMoneyText("0.00 USD"));
const u100 = must(parseMoneyText("100.00 USD"));
const u5 = must(parseMoneyText("5.00 USD"));
const u50 = must(parseMoneyText("50.00 USD"));
const u250 = must(parseMoneyText("2.50 USD"));
const u80 = must(parseMoneyText("80.00 USD"));
const u4 = must(parseMoneyText("4.00 USD"));
const u20 = must(parseMoneyText("20.00 USD"));
const j1000 = must(parseMoneyText("1000 JPY"));
const j50 = must(parseMoneyText("50 JPY"));

const invA1: Invoice = {
  invoiceId: "o_a1", orderId: "ord_a1", merchantId: "mA", customerId: "c1",
  subtotal: u100, discountTotal: u0, taxTotal: u0, shippingCost: u0,
  total: u100, fees: u5, paid: u100,
};
const invA2: Invoice = {
  invoiceId: "o_a2", orderId: "ord_a2", merchantId: "mA", customerId: "c2",
  subtotal: u50, discountTotal: u0, taxTotal: u0, shippingCost: u0,
  total: u50, fees: u250, paid: u50,
};
const invB1: Invoice = {
  invoiceId: "o_b1", orderId: "ord_b1", merchantId: "mB", customerId: "c3",
  subtotal: u80, discountTotal: u0, taxTotal: u0, shippingCost: u0,
  total: u80, fees: u4, paid: u80,
};
const invB2: Invoice = {
  invoiceId: "o_b2", orderId: "ord_b2", merchantId: "mB", customerId: "c4",
  subtotal: j1000, discountTotal: jpy0, taxTotal: jpy0, shippingCost: jpy0,
  total: j1000, fees: j50, paid: j1000,
};
const refB1: RefundOutcome = {
  refundId: "o_ref_b1", invoiceId: "o_b1",
  refundAmount: u20, feeClawback: u0, netMerchantImpact: u20,
};
const invs = [invA1, invA2, invB1, invB2];
const refs = [refB1];

const pa = must(buildPayoutBatch("mA", invs, refs));
console.log(`ORC_PAYOUT_MA ${formatPayoutJson(pa)}`);
const pb = must(buildPayoutBatch("mB", invs, refs));
console.log(`ORC_PAYOUT_MB ${formatPayoutJson(pb)}`);

const usd = must(parseCurrency("USD"));
const sa = must(settleSingleCurrency("mA", usd, invs));
console.log(`ORC_SINGLE_MA ${moneyFormat(sa)}`);
const sb = settleSingleCurrency("mB", usd, invs);
console.log(sb.ok ? "ORC_SINGLE_MB BAD" : "ORC_SINGLE_MB REJECTED");
const ra = must(buildMerchantRollup("mA", invs));
console.log(`ORC_ROLLUP_MA ${formatRollupJson(ra)}`);

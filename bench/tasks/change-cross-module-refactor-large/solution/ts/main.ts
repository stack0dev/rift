import { auditInvoice, auditPayout, auditRefund } from "./audit.ts";
import { formatSnapshot, snapshotAccount } from "./balance.ts";
import { makeProduct } from "./catalog.ts";
import { emptyCoupon } from "./coupon.ts";
import { applyCreditToDue, issueCredit } from "./credit.ts";
import { customerSummary, makeCustomer } from "./customer.ts";
import { formatPayoutJson, formatRollupJson } from "./export_json.ts";
import { parseMoneyText } from "./import_json.ts";
import { emptyLedger } from "./ledger.ts";
import { type Res, moneyAdd, moneyFormat, moneyNew } from "./money.ts";
import { buildPayoutBatch, settleSingleCurrency } from "./payout.ts";
import { formatDailyReport } from "./report_daily.ts";
import { buildMerchantRollup } from "./report_merchant.ts";
import { formatMonthlyReport } from "./report_monthly.ts";
import { buildStatement, closingBalance } from "./statement.ts";
import { formatInvoiceWebhook, formatRefundWebhook } from "./webhook_fmt.ts";
import { runCheckout, runRefundFlow, runSubscriptionCycle } from "./workflow.ts";

function unwrap<T>(r: Res<T>): T {
  if (!r.ok) throw new Error(r.error);
  return r.value;
}

const usd = "USD" as const;
const eur = "EUR" as const;
const jpy = "JPY" as const;

const custUs = unwrap(makeCustomer("c_us", "pro", usd, moneyNew(50000, usd), moneyNew(1000, usd)));
const custEu = unwrap(makeCustomer("c_eu", "enterprise", eur, moneyNew(50000, eur), moneyNew(1000, eur)));
const custJp = unwrap(makeCustomer("c_jp", "starter", jpy, moneyNew(50000, jpy), moneyNew(500, jpy)));

const pUs = makeProduct("SKU-US", moneyNew(3500, usd), 825, 400);
const pEu = makeProduct("SKU-EU", moneyNew(4200, eur), 1900, 600);
const pJp = makeProduct("SKU-JP", moneyNew(3200, jpy), 1000, 300);

const cartUs = { orderId: "o1", merchantId: "m1", currency: usd, lines: [{ product: pUs, qty: 2 }] };
const cartEu = { orderId: "o2", merchantId: "m1", currency: eur, lines: [{ product: pEu, qty: 2 }] };
const cartJp = { orderId: "o3", merchantId: "m1", currency: jpy, lines: [{ product: pJp, qty: 2 }] };

const cpUs = { code: "SAVE5", pctBps: 500, flatOff: moneyNew(200, usd), minSpend: moneyNew(2000, usd) };
const cpEu = emptyCoupon(eur);
const cpJp = { code: "JP300", pctBps: 0, flatOff: moneyNew(300, jpy), minSpend: moneyNew(1000, jpy) };

let led = emptyLedger();
const r1 = unwrap(runCheckout("inv1", cartUs, custUs, cpUs, led));
led = r1.led;
const r2 = unwrap(runCheckout("inv2", cartEu, custEu, cpEu, led));
led = r2.led;
const r3 = unwrap(runCheckout("inv3", cartJp, custJp, cpJp, led));
led = r3.led;

const invoices = [r1.inv, r2.inv, r3.inv];
const rf = unwrap(runRefundFlow("ref1", r1.inv, moneyNew(1000, usd), led));
led = rf.led;
const ref1 = rf.outcome;
const refunds = [ref1];

const cm = unwrap(issueCredit("cm1", r2.inv, moneyNew(500, eur), "goodwill"));
const afterCm = unwrap(applyCreditToDue(r2.inv, cm));

const pb = unwrap(buildPayoutBatch("m1", invoices, refunds));
const rollup = unwrap(buildMerchantRollup("m1", invoices));

const planA = { planId: "basic", monthlyPrice: moneyNew(2000, usd), includedUnits: 100, overageUnitPrice: moneyNew(5, usd) };
const planB = { planId: "plus", monthlyPrice: moneyNew(5000, usd), includedUnits: 200, overageUnitPrice: moneyNew(4, usd) };
const subA = { subId: "s1", customerId: "c_us", plan: planA, seats: 2 };
const subB = { subId: "s1", customerId: "c_us", plan: planB, seats: 2 };
const subDue = unwrap(runSubscriptionCycle(subA, subB, 15, 30, { subId: "s1", unitsUsed: 450 }));

const stUs = unwrap(buildStatement(led, "m1", usd));
const snapUs = unwrap(snapshotAccount(led, "m1", usd));
const snapEu = unwrap(snapshotAccount(led, "m1", eur));
const snapJp = unwrap(snapshotAccount(led, "m1", jpy));

console.log(customerSummary(custUs));
console.log(auditInvoice(r1.inv));
console.log(auditInvoice(r2.inv));
console.log(auditInvoice(r3.inv));
console.log(auditRefund(ref1));
console.log(`CREDIT_DUE ${moneyFormat(afterCm)}`);
console.log(auditPayout(pb));
console.log(formatPayoutJson(pb));
console.log(formatRollupJson(rollup));
console.log(unwrap(formatDailyReport("2026-12-09", invoices)));
console.log(unwrap(formatMonthlyReport("2026-12", invoices, refunds)));
console.log(`SUB_CYCLE ${moneyFormat(subDue)}`);
console.log(`STMT_CLOSE_USD ${moneyFormat(unwrap(closingBalance(stUs, usd)))}`);
console.log(`SNAP ${formatSnapshot(snapUs)} | ${formatSnapshot(snapEu)} | ${formatSnapshot(snapJp)}`);
console.log(formatInvoiceWebhook(r3.inv));
console.log(formatRefundWebhook(ref1));

const pUsd = unwrap(parseMoneyText("12.34 USD"));
const pEur = unwrap(parseMoneyText("-0.05 EUR"));
const pJpy = unwrap(parseMoneyText("500 JPY"));
console.log(`PARSED ${moneyFormat(pUsd)} | ${moneyFormat(pEur)} | ${moneyFormat(pJpy)}`);

const mm = moneyAdd(pUsd, pEur);
console.log(mm.ok ? "MISMATCH_ERR UNEXPECTED_OK" : `MISMATCH_ERR ${mm.error}`);
const jf = parseMoneyText("12.34 JPY");
console.log(jf.ok ? "JPY_FRAC_ERR UNEXPECTED_OK" : "JPY_FRAC_ERR REJECTED");
const sc = settleSingleCurrency("m1", usd, invoices);
console.log(sc.ok ? "SINGLE_CURR_ERR UNEXPECTED_OK" : "SINGLE_CURR_ERR REJECTED");

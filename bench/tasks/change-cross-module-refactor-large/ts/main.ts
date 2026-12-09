import { auditInvoice, auditPayout, auditRefund } from "./audit.ts";
import { formatSnapshot, snapshotAccount } from "./balance.ts";
import { makeProduct } from "./catalog.ts";
import { emptyCoupon } from "./coupon.ts";
import { applyCreditToDue, issueCredit } from "./credit.ts";
import { customerSummary, makeCustomer } from "./customer.ts";
import { formatPayoutJson, formatRollupJson } from "./export_json.ts";
import { parseMoneyText } from "./import_json.ts";
import { emptyLedger } from "./ledger.ts";
import { moneyFormat } from "./money.ts";
import { buildPayoutBatch } from "./payout.ts";
import { formatDailyReport } from "./report_daily.ts";
import { buildMerchantRollup } from "./report_merchant.ts";
import { formatMonthlyReport } from "./report_monthly.ts";
import { buildStatement, closingBalance } from "./statement.ts";
import { formatInvoiceWebhook, formatRefundWebhook } from "./webhook_fmt.ts";
import { runCheckout, runRefundFlow, runSubscriptionCycle } from "./workflow.ts";

function unwrap<T>(r: { ok: true; value: T } | { ok: false; error: string }): T {
  if (!r.ok) throw new Error(r.error);
  return r.value;
}

const custUs = makeCustomer("c_us", "pro", 50000, 1000);
const custEu = makeCustomer("c_eu", "enterprise", 50000, 1000);
const custJp = makeCustomer("c_jp", "starter", 50000, 500);

const pUs = makeProduct("SKU-US", 3500, 825, 400);
const pEu = makeProduct("SKU-EU", 4200, 1900, 600);
const pJp = makeProduct("SKU-JP", 3200, 1000, 300);

const cartUs = { orderId: "o1", merchantId: "m1", lines: [{ product: pUs, qty: 2 }] };
const cartEu = { orderId: "o2", merchantId: "m1", lines: [{ product: pEu, qty: 2 }] };
const cartJp = { orderId: "o3", merchantId: "m1", lines: [{ product: pJp, qty: 2 }] };

const cpUs = { code: "SAVE5", pctBps: 500, flatOff: 200, minSpend: 2000 };
const cpEu = emptyCoupon();
const cpJp = { code: "JP300", pctBps: 0, flatOff: 300, minSpend: 1000 };

let led = emptyLedger();
const r1 = unwrap(runCheckout("inv1", cartUs, custUs, cpUs, led));
led = r1.led;
const r2 = unwrap(runCheckout("inv2", cartEu, custEu, cpEu, led));
led = r2.led;
const r3 = unwrap(runCheckout("inv3", cartJp, custJp, cpJp, led));
led = r3.led;

const invoices = [r1.inv, r2.inv, r3.inv];
const ref1 = runRefundFlow("ref1", r1.inv, 1000, led);
const refunds = [ref1];

const cm = issueCredit("cm1", r2.inv, 500, "goodwill");
const afterCm = applyCreditToDue(r2.inv, cm);

const pb = buildPayoutBatch("m1", invoices, refunds);
const rollup = buildMerchantRollup("m1", invoices);

const planA = { planId: "basic", monthlyPrice: 2000, includedUnits: 100, overageUnitPrice: 5 };
const planB = { planId: "plus", monthlyPrice: 5000, includedUnits: 200, overageUnitPrice: 4 };
const subA = { subId: "s1", customerId: "c_us", plan: planA, seats: 2 };
const subB = { subId: "s1", customerId: "c_us", plan: planB, seats: 2 };
const subDue = runSubscriptionCycle(subA, subB, 15, 30, { subId: "s1", unitsUsed: 450 });

const stLines = buildStatement(led, "m1");
const snap = snapshotAccount(led, "m1");

console.log(customerSummary(custUs));
console.log(auditInvoice(r1.inv));
console.log(auditInvoice(r2.inv));
console.log(auditInvoice(r3.inv));
console.log(auditRefund(ref1));
console.log(`CREDIT_DUE ${moneyFormat(afterCm)}`);
console.log(auditPayout(pb));
console.log(formatPayoutJson(pb));
console.log(formatRollupJson(rollup));
console.log(formatDailyReport("2026-12-09", invoices));
console.log(formatMonthlyReport("2026-12", invoices, refunds));
console.log(`SUB_CYCLE ${moneyFormat(subDue)}`);
console.log(`STMT_CLOSE ${moneyFormat(closingBalance(stLines))}`);
console.log(`SNAP ${formatSnapshot(snap)}`);
console.log(formatInvoiceWebhook(r3.inv));
console.log(formatRefundWebhook(ref1));
const parsed = unwrap(parseMoneyText("12.34 USD"));
console.log(`PARSED ${moneyFormat(parsed)}`);

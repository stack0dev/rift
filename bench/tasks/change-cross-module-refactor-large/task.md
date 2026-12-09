# Refactor the 32-module billing engine from untagged cents to currency-tagged Money

This 32-module billing and fulfillment codebase currently represents all monetary values as plain integer cents (`I64` in Rift / `number` in TypeScript), implicitly formatting everything as `USD` and silently adding amounts from different currencies together in payouts, ledgers, and merchant rollups.

Refactor all 32 modules so every monetary value carries an explicit currency (`USD`, `EUR`, or `JPY`) with zero silent cross-currency arithmetic.

## Required Design & Behavior

1. **Currency (`currency`)**:
   - `USD` (2 decimal places), `EUR` (2 decimal places), `JPY` (0 decimal places).
   - `all_currencies` / `allCurrencies` returns `[USD, EUR, JPY]` in that canonical order.
   - `parse_currency` / `parseCurrency` accepts `"USD"`, `"EUR"`, `"JPY"`, rejecting anything else.

2. **Money (`money`)**:
   - Tagged value `{ amount, currency }` (`Money` record in Rift / interface in TypeScript).
   - `money_add`/`moneyAdd`, `money_sub`/`moneySub`, `money_min`/`moneyMin`, `money_max`/`moneyMax` check currency equality and return an error `"currency mismatch: <A> vs <B>"` when currencies differ (in Rift: `Result<Money, Text>`; in TypeScript: `{ ok: true; value: Money } | { ok: false; error: string }`, matching `import_json.ts` and `workflow.ts` in the starter).
   - `money_format`/`moneyFormat`:
     - 2-decimal currencies (`USD`, `EUR`): `1234 -> "12.34 USD"`, `-5 -> "-0.05 EUR"`, `0 -> "0.00 USD"`.
     - 0-decimal currency (`JPY`): `500 -> "500 JPY"`, `-5 -> "-5 JPY"`, `0 -> "0 JPY"`.

3. **Currency-aware fees & shipping**:
   - `shipping`:
     - Free shipping thresholds: `USD: 10000` (`100.00 USD`), `EUR: 9000` (`90.00 EUR`), `JPY: 15000` (`15000 JPY`).
     - Standard shipping base + per-500g step: `USD: 500 + 150`, `EUR: 450 + 120`, `JPY: 700 + 200`.
   - `fee`:
     - Platform fee: `250` bps (`2.5%`).
     - Processing fee: `290` bps (`2.9%`) plus fixed fee `USD: 30`, `EUR: 25`, `JPY: 40`.

4. **All domain modules (`customer`, `catalog`, `cart`, `tier`, `discount`, `coupon`, `tax`, `pricing`, `invoice`, `credit`, `refund`, `ledger`, `balance`, `statement`, `subscription`, `proration`, `usage`, `workflow`)**:
   - Thread `Money` and `Currency` cleanly through every struct/record and function signature.
   - `run_refund_flow` / `runRefundFlow` must return the updated ledger (posting the negative `net_merchant_impact` entry) alongside the `RefundOutcome`.
   - `ledger`, `balance`, and `statement` query per-currency (`account_balance_in` / `accountBalanceIn`, `snapshot_account` / `snapshotAccount`, `build_statement` / `buildStatement`, `closing_balance` / `closingBalance`).

5. **Multi-currency aggregation fixes (`payout`, `metrics`, `report_daily`, `report_monthly`, `report_merchant`, `audit`, `export_json`)**:
   - **Payout trap**: `build_payout_batch` / `buildPayoutBatch` MUST group payouts by currency in `[USD, EUR, JPY]` order (only including currencies with activity for that merchant; only counting refunds whose `invoice_id` belongs to that merchant!) rather than adding USD + EUR + JPY into one number. Also add `settle_single_currency` / `settleSingleCurrency(merchant_id, target, invoices)` which rejects mixed-currency invoice sets with a currency mismatch error.
   - **Merchant rollup trap**: `build_merchant_rollup` / `buildMerchantRollup` MUST group order counts, gross revenue, fees, and net revenue per currency in `[USD, EUR, JPY]` order.
   - `export_json`:
     - `format_payout_json` / `formatPayoutJson`: `{"merchant_id":"m1","payouts":[{"currency":"USD","net_payout":"..."},...]}`
     - `format_rollup_json` / `formatRollupJson`: `{"merchant_id":"m1","currencies":[{"currency":"USD","orders":1,"net_revenue":"..."},...]}`
   - `audit_payout` / `auditPayout`: `AUDIT payout=m1 [USD:...,EUR:...,JPY:...]`
   - `report_daily`: `DAILY <day> USD(aov=...,net=...);EUR(...);JPY(...)`
   - `report_monthly`: `MONTHLY <month> USD(gross=...,ref=...,net=...);EUR(...);JPY(...)`

6. **Parsing (`import_json`)**:
   - `parse_money_text` / `parseMoneyText` parses `"12.34 USD"`, `"-0.05 EUR"`, `"500 JPY"` into tagged `Money`, and MUST reject fractional amounts for zero-decimal currencies (e.g. `"12.34 JPY"`).

7. **Entrypoint (`main`)**:
   - Wire `c_us` (`USD`), `c_eu` (`EUR`), and `c_jp` (`JPY`) with their respective currencies, products, coupons, checkouts, refund (`ref1` for `10.00 USD`), credit memo (`cm1` for `5.00 EUR`), payouts, rollups, daily/monthly reports, subscription cycle, statements, snapshots, and webhooks (`invoice.created` for `inv3` and `refund.issued` for `ref1` only — keep the exact same 16 lines from the starter, updating `STMT_CLOSE` to `STMT_CLOSE_USD <bal>` and `SNAP` to `SNAP m1=<usd> | m1=<eur> | m1=<jpy>`).
   - Replace the final `PARSED ...` line with these exact 4 lines:
     - `PARSED 12.34 USD | -0.05 EUR | 500 JPY` (round-tripped via `parse_money_text`/`parseMoneyText` and `money_format`/`moneyFormat`)
     - `MISMATCH_ERR currency mismatch: USD vs EUR` (from `money_add`/`moneyAdd` on `12.34 USD` and `-0.05 EUR`)
     - `JPY_FRAC_ERR REJECTED` (from `parse_money_text`/`parseMoneyText` on `"12.34 JPY"`)
     - `SINGLE_CURR_ERR REJECTED` (from `settle_single_currency`/`settleSingleCurrency("m1", USD, invoices)`)

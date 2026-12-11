# Build a signed webhook & JSON-RPC 2.0 ledger HTTP service

Build an HTTP/1.1 TCP service from scratch that ingests HMAC-SHA256 signed ledger webhook events (with replay protection, idempotency conflict detection, and overdraft protection) and serves a JSON-RPC 2.0 query API.

## CLI Contract
- TypeScript: `node --experimental-strip-types --no-warnings main.ts --port <PORT> --secret <SECRET>`
- Rift: `rift run . -- --port <PORT> --secret <SECRET>`
- Bind to `127.0.0.1:<PORT>`. When `<PORT>` is `0`, bind an OS-assigned ephemeral port on `127.0.0.1`.
- Immediately after listening and ready to accept connections, print exactly one line to stdout and flush:
  `READY <bound_port>`
  (for example `READY 54321`).

## Endpoints (HTTP/1.1, JSON responses with `Content-Type: application/json`)

### 1. `GET /health`
- Returns `200` with `{"ok":true,"events":<N>}` where `<N>` is the number of accepted unique webhook events so far.

### 2. `POST /webhooks/events`
- Headers (case-insensitive header names):
  - `X-Signature`: `t=<epoch_int>,v1=<64_hex_chars>`
  - `X-Now-Epoch`: integer unix epoch seconds representing current server time
- Validation order:
  1. Parse `X-Signature` (`t=` integer and `v1=` 64-char hex) and `X-Now-Epoch` (integer). If either header is missing or malformed -> `401` `{"error":"invalid_signature"}`.
  2. Replay window: if `|now_epoch - t| > 300` -> `401` `{"error":"timestamp_out_of_range"}`.
  3. Signature check: compute `HMAC-SHA256(secret, "<t>." + raw_body)` and compare in constant time against `v1` bytes (`bytes_eq_const` in Rift, `crypto.timingSafeEqual` in TypeScript). If invalid -> `401` `{"error":"invalid_signature"}`.
  4. Parse JSON body as an object with:
     - `event_id`: non-empty string
     - `kind`: `"credit"` or `"debit"`
     - `account`: non-empty string
     - `amount`: positive integer (`> 0`)
     If JSON is invalid or any field fails validation -> `400` `{"error":"invalid_payload"}`.
  5. Idempotency (keyed by `event_id`):
     - If `event_id` was previously accepted with identical `(kind, account, amount)` -> `200` `{"status":"duplicate","event_id":"<id>","balance":<current_balance>}` without re-applying.
     - If `event_id` was previously accepted with ANY different `(kind, account, amount)` -> `409` `{"error":"idempotency_conflict","event_id":"<id>"}`.
  6. Overdraft check:
     - If `kind == "debit"` and `current_balance < amount` -> `422` `{"error":"insufficient_funds","balance":<current_balance>}` (do NOT store `event_id` as accepted).
  7. Apply event (`credit` adds `amount`, `debit` subtracts `amount`), store in ledger history and idempotency map, and return `201` `{"status":"accepted","event_id":"<id>","balance":<new_balance>}`.

### 3. `POST /rpc` (JSON-RPC 2.0)
- Always returns HTTP `200` with JSON-RPC 2.0 response envelope `{"jsonrpc":"2.0","id":<id>,...}`.
- Invalid JSON -> `{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"parse_error"}}`.
- Not an object, or `jsonrpc != "2.0"`, or `method` not a string -> `{"jsonrpc":"2.0","id":<id_or_null>,"error":{"code":-32600,"message":"invalid_request"}}` (where `<id_or_null>` is the request `id` if it is a string/int/null, else `null`).
- Supported methods:
  - `ledger.balance`: `params` object with non-empty string `account` -> `result: {"account":"<acc>","balance":<bal>}` (0 if unknown).
  - `ledger.history`: `params` object with non-empty string `account` and optional positive integer `limit` (`> 0`). Returns `result: {"account":"<acc>","events":[{"event_id":...,"kind":...,"amount":...}, ...]}` in chronological order (oldest first; if `limit` is provided, return the most recent `limit` events in chronological order). If `limit` is present and not a positive integer -> `-32602`.
  - `ledger.summary`: `params` omitted, `null`, or `{}` -> `result: {"accounts":<distinct_accounts_count>,"events":<accepted_events_count>,"total_balance":<sum_of_balances>}`.
- Invalid/missing params -> `{"jsonrpc":"2.0","id":<id>,"error":{"code":-32602,"message":"invalid_params"}}`.
- Unknown method -> `{"jsonrpc":"2.0","id":<id>,"error":{"code":-32601,"message":"method_not_found"}}`.

### 4. `POST /shutdown`
- Returns `200` `{"ok":true}`, closes the listener cleanly, and exits with status `0`.

### 5. Any other route
- Returns `404` `{"error":"not_found"}`.

## Notes
- In Rift: you may use the built-in `web_http` / `web_webhook` standard modules (`import web_http`, `import web_webhook`) or prelude primitives (`program_args`, `net_listen`, `net_listener_address`, `net_accept`, `net_read`, `net_write`, `net_close`, `net_close_listener`, `hmac_sha256`, `bytes_of_hex`, `bytes_eq_const`, `json_parse`, `json_text`, `set_exit_status`). Keep the workspace clean and `rift check .` passing.
- In TypeScript: use Node built-ins (`node:http`, `node:crypto`, `node.d.ts` is provided). Keep `tsc -p .` passing cleanly.

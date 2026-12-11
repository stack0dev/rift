# Complete the Paginated Inventory Sync Client Across API Versions

Complete the CLI HTTP client (`sync_client`) that fetches paginated inventory
records from a remote HTTP API undergoing a v1-to-v2 schema migration, with
retries, early stopping, deduplication, partial-response tracking, and cursor
loop protection.

## CLI Interface

- TypeScript: `node --experimental-strip-types sync_client.ts --base-url <URL> --token <TOK> --max-items <N>`
- Rift: `rift run . -- --base-url <URL> --token <TOK> --max-items <N>`

## Protocol & Behavior

### 1. Request format
- Fetch `GET <base_url>/items?limit=3` for page 1, and
  `GET <base_url>/items?limit=3&cursor=<url_encoded_cursor>` for each subsequent page.
- Send headers on every request:
  - `Authorization: Bearer <token>`
  - `X-Client-Version: 2`

### 2. Dual API Version Envelopes
The server may respond with either schema (even across different endpoints/runs):
- **v1**:
  `{"items": [{"id": "i1", "name": "Widget", "qty": 10}, ...], "next": "c2" | null}`
- **v2**:
  `{"api_version": "2", "data": {"records": [{"id": "i1", "label": "Widget", "count": 10}, ...], "page": {"next_cursor": "c2" | null, "partial": false}}}`
- Normalize both shapes to `(id, name, qty)` (mapping v2 `label -> name`, `count -> qty`).

### 3. Retry Policy
- Retry transient HTTP statuses **`429`** and **`503`** up to **at most 3 retries**
  per page (4 total attempts per page).
  - If `Retry-After` is a non-negative integer (seconds), sleep `min(retry_after_sec * 1000, 1000)` ms
    (otherwise brief backoff, e.g. 20ms).
- **Never retry** client errors (`400`, `401`, `403`, `404`): fail immediately on
  the first response with exit status 1 and print `ERR http=<status>`.
- If all 3 retries on `429`/`503` are exhausted, exit with status 1 and print
  `ERR retries_exhausted status=<status>`.

### 4. Deduplication, Early Stop (`--max-items`), Partial Responses & Loop Guard
- Deduplicate collected items by `id`, preserving first-seen order.
- As soon as `max_items` unique items have been collected, **stop immediately**
  (truncate the current page if needed and do **NOT** fetch another page!).
- Track all requested cursors: if a response returns a non-empty `next_cursor`
  that has already been seen/requested, fail immediately with exit status 1 and
  print `ERR cursor_loop`.
- Partial responses: mark `partial=true` if any fetched page had HTTP status `206`,
  or response header `X-Partial-Response: true`, or v2 `page.partial == true`;
  otherwise `partial=false`. Continue pagination if a `next_cursor` is present
  and `max_items` is not yet reached.

### 5. Output Format (on success, exit status 0)
- One line per collected unique item (in first-seen order):
  `ITEM <id> <name> <qty>`
- Final summary line:
  `SUMMARY count=<N> pages=<P> partial=<true|false>`
  where `<P>` is the number of successful (`200`/`206`) pages fetched.

## TypeScript files & names
- Files: `sync_client.ts` (uses Node's built-in `fetch` / `URLSearchParams`)

## Rift files & names
- Files: `sync_client.rift`, `main.rift` (uses built-in `import web_client` — no install required)

# rift-web

Build an HTTP/1.1 app with tenant-scoped data access. The [Notes example](../rift-web-examples/notes/) uses the same request handlers and parameterized SQL with SQLite and PostgreSQL. The [Live Board example](../rift-web-examples/live-board/) combines HTTP, tenant-scoped WebSocket broadcast rooms, shared proved validation compiled to browser WASM, generated `rift ts-types` declarations, and `@rift/react`.

## Scaffold or install the package

Create a starter project with `rift new` (`--template web` for an API server or `--template fullstack` for a Rift server plus React/TypeScript frontend):

```sh
rift new my-app --template web
# or: rift new my-app --template fullstack
```

Or copy the Notes example from the Rift repository root and install `rift-web` locally. For an existing project, run the package commands in its directory.

```sh
repo=$(pwd)
export PATH="$repo/target/release:$PATH"
app=$(mktemp -d)
cp "$repo"/packages/rift-web-examples/notes/*.rift "$app/"
cd "$app"
rift pkg init
rift pkg add rift-web "$repo/packages/rift-web"
rift pkg audit
rift check .
```

Import each module by name, for example `import web_http`. Keep the project manifest and lockfile with your app.

| Module | Use |
| --- | --- |
| `web_db` | Bind query parameters as `SqlValue`. Read a `Row` with typed accessors such as `row_int` and `row_text`. Both drivers report a `DbError` with a code and message. |
| `web_http` | Read an HTTP request with body and time limits. Use `match_route` to extract path parameters. Use `body_json` to parse a request. Use `json_response` or `html_response` to build a response. Use `serve_on` for HTTP or `serve_tls_on` for HTTPS. Both give each open connection a task, up to 512, and stop on a signal from the stop channel. |
| `web_auth` | Sign a session with `sign_session`. Check its signature and expiry with `verify_session`. Use `scope_for` to check the tenant. Use `require_role` for a role check. |
| `web_html` | Use `t` for user text. Compose nodes with `el` or helpers such as `li`. Use `doc` to render a page. The renderer escapes text and attribute values. Use `raw` only for trusted markup. |
| `web_sqlite` | Use `open` for a file or `open_memory` for a temporary database. Use `exec`, `query`, or `query_one` with bound parameters. Call `close` after the last operation. The driver uses the system SQLite library through C FFI. |
| `web_pg` | Pass a `PgConfig` to `connect` or `connect_with_ssl` for PostgreSQL TLS negotiation with SCRAM-SHA-256 authentication. Use actor-backed `PgPool` (`pool_open`, `pool_acquire_within`, `pool_release`, `pool_discard`, `pool_close`) for pooled connections, and `listen`/`unlisten`/`notify`/`wait_notification` for asynchronous `LISTEN`/`NOTIFY`. |
| `web_ws` | Upgrade an HTTP connection to an RFC 6455 WebSocket. Send and receive text, binary data, and control frames. |
| `web_migrate` | Apply transactional SQL migrations to SQLite or PostgreSQL. Verify the checksum of each applied migration. |
| `web_client` | Send HTTP and HTTPS requests (`get`, `get_json`, `post_json`, `put_json`, `patch_json`, `delete_req`, `request`, `request_with_retry`) with configurable timeouts, bounded exponential backoff + `Retry-After` retries, `with_bearer`/`with_header` helpers, body limits, custom CA bundles, chunked transfer decoding, EOF fallback, and redirect following that strips sensitive headers cross-origin. `request_stream` gives each part of the body to a function as it arrives. |
| `web_sse` | Read the events of a `text/event-stream` body (`reader`, `feed`), wherever the parts of the body are cut. Use it with `web_client.request_stream`. |
| `web_webhook` | Timestamped HMAC-SHA256 webhook signing & constant-time verification (`sign_payload`, `verify_signature` with replay window & secret-rotation multi-`v1` support, GitHub-style `verify_sha256_header`, and outbound `deliver_webhook` with bounded retries). |
| `web_rpc` | Reusable typed HTTP/JSON RPC & Pylon server-function client (`new_client`, `with_header`, `with_retry`, `call_fn`, `call_path`, `query_path`, `decode_rpc_response`) with bearer auth, structured `RpcError`, and automatic retries. |
| `web_mw` | Compose web middleware: allowlist CORS (`default_cors`, `cors_preflight`, `with_cors`), HMAC-SHA256 CSRF tokens (`csrf_token`, `verify_csrf`), channel-backed fixed-window rate limiting (`new_rate_limiter`, `allow`), structured single-line JSON access logs (`format_access_log`), and traversal-safe static file serving (`serve_static`). |
| `web_query` | SQL-injection-safe query builder and portable DDL generator (`create_table_sql`, `create_index_sql`, `from`, `columns`, `where_eq`, `where_op`, `where_in`, `for_tenant`, `order_by`, `paginate`, `page_meta`, `compile_select`, `compile_insert`, `compile_update`, `compile_delete`, and SQLite runners). Rejects unsafe full-table `UPDATE`/`DELETE` without `WHERE`. |
| `web_cache` | Concurrent channel-backed bounded TTL + LRU cache (`new_cache`, `get`, `set`, `remember`, `get_json`, `set_json`, `prune`, `stats`) with explicit timestamps for deterministic testing. |
| `web_jobs` | Persistent SQLite-backed background job queue (`init_sqlite`, `enqueue_sqlite`, `claim_next_sqlite`, `run_once_sqlite`, exponential backoff retries, dead-letter inspection & `retry_dead_sqlite`, `queue_stats_sqlite`) plus 5-field cron expression parsing and matching (`parse_cron`, `cron_matches`). |
| `web_mail` | Typed email builder (`email`, `with_html`, `with_cc`, `with_reply_to`, `validate_email` with CRLF injection rejection) and pluggable `Mailer` transports (`new_inbox_mailer` for tests, `new_file_mailer` local `.json` outbox, and `new_http_mailer` Resend-compatible JSON HTTP API). |
| `web_storage` | Unified object storage (`put`, `get`, `exists`, `delete`) with strict key validation (`clean_key` rejecting `..`, leading `/`, backslashes, and NUL bytes) across `Memory`, traversal-safe `Local`, and S3/R2/MinIO `S3` with native AWS Signature Version 4 signing (`sigv4_headers`). |
| `web_edge` | Stateless Web Fetch adapter (`parse_edge_url`, `decode_edge_envelope`, `encode_edge_response`, `dispatch_edge`, `dispatch_edge_clock`) and drop-in JavaScript templates (`edge/adapter.mjs`, `edge/vercel-route.mjs`, `edge/cloudflare-worker.mjs`) for deploying compiled `rift-web` WASM handlers to Stack0, Vercel Functions, Cloudflare Workers, Deno Deploy, Bun, and Node 20+. |

## Serve HTTPS

Open a listener with `net_listen`. Pass the certificate and private key as PEM file paths. Use the same request handler and stop channel as for `serve_on`.

```rift
const listener = net_listen(cfg.host + ":" + text_of_int(cfg.port))?
web_http.serve_tls_on(listener, "cert.pem", "key.pem", cfg, stop, handler)
```

## Connect to PostgreSQL over TLS

Pass a `PgConfig`, a TLS mode, and a certificate authority file path. Use an empty path for the system trust store. The `"require"` mode returns an error if the server refuses TLS. The `"prefer"` mode permits a plain connection if the server refuses TLS. The `"disable"` mode opens a plain connection.

```rift
const conn = web_pg.connect_with_ssl(cfg, "require", "ca.pem")?
```

## Pool PostgreSQL connections and use LISTEN/NOTIFY

`pool_open` starts a lazy actor-backed `PgPool` that opens connections up to `max_conns` on demand, checks connection health on checkout and release, and supports TLS. Discard broken connections with `pool_discard` so waiters can open replacements.

```rift
const pool = web_pg.pool_open(cfg, "require", "ca.pem", 8)?
const conn = web_pg.pool_acquire_within(pool, 5000)?
match web_pg.query(conn, "SELECT 1", []) {
  Ok(out) => web_pg.pool_release(pool, out.conn)
  Err(_) => web_pg.pool_discard(pool, conn)
}
web_pg.pool_close(pool)
```

For asynchronous notifications, subscribe with `listen`, publish with parameterized `notify`, and await frames with `wait_notification` (which returns `Ok(None)` on timeout and drains any notifications buffered during earlier queries):

```rift
web_pg.listen(listener_conn, "board_events")?
web_pg.notify(writer_conn, "board_events", "task:1")?
const note = web_pg.wait_notification(listener_conn, 5000)?
```

## Make HTTP and HTTPS requests

`web_client` handles `http://` and `https://`, chunked transfer decoding, EOF bodies, and redirects (stripping `Authorization`, `Proxy-Authorization`, and `Cookie` across origins). Set `ca_file` on `ClientConfig` to trust a custom CA bundle, or leave it empty for the system trust store.

```rift
const cfg = web_client.ClientConfig { ..web_client.default_config(), ca_file: "ca.pem" }
const resp = web_client.get("https://api.example/items", cfg)?
const data = web_client.response_json(resp)?

const created = web_client.post_json("https://api.example/items", data, cfg)?
const etag = web_client.header(created, "ETag")
```

## Add CORS, CSRF, rate limiting, logs, and static files

`web_mw` provides composable helpers for `web_http` handlers:

```rift
const cors = web_mw.default_cors(["https://app.example"])
const limiter = web_mw.new_rate_limiter(60, 60000, 1024)

match web_mw.cors_preflight(req, cors) {
  Some(pre) => return pre
  None => {}
}
if !web_mw.allow(limiter, client_key, now_ms()) {
  return web_http.text_response(429, "too many requests")
}
if req.method == "POST" && !web_mw.verify_csrf(secret, session_id, req, "X-CSRF-Token") {
  return web_http.forbidden("invalid csrf token")
}
const resp = if text_starts_with(req.path, "/static/") {
  web_mw.serve_static("public", text_slice(req.path, 7, text_length(req.path)), 1048576)
} else {
  web_http.text_response(200, "ok")
}
const out = web_mw.with_cors(req, resp, cors)
print(web_mw.format_access_log(req, out, elapsed_ms, request_id))
```

## Accept a WebSocket

Read the HTTP request with `web_http.read_buffered`. Pass the unread bytes to `accept` because the input buffer can already contain the first frame. This example sends a text message and waits up to five seconds for a reply.

```rift
const trailing = bytes_slice(buf.data, buf.pos, bytes_length(buf.data))
const ws = web_ws.accept(conn, req, trailing)?
web_ws.send_text(ws, "ready")?
const reply = web_ws.recv(ws, 5000)?
```

## Apply SQL migrations

Give each migration a positive version and a name. List the versions in increasing order. Each pending migration runs in its own transaction. On the next run, the driver checks the saved name and SHA-256 checksum before it skips an applied version.

```rift
const changes = [web_migrate.migration(1, "create_tags", "CREATE TABLE tags (name TEXT PRIMARY KEY)")]
const report = web_migrate.migrate_sqlite(conn, changes)?
```

For a PostgreSQL connection, use `web_migrate.migrate_pg(conn, changes)?`. Both functions return a report with version numbers in `applied` and `skipped`.

## Write a Transaction Script

A Transaction Script puts the steps for one request in one function. In Notes, the dispatcher matches the route and checks the session before it calls a handler. A missing, invalid, or expired session gets HTTP 401. A valid session for another tenant gets HTTP 403.

Pass the `TenantScope` from `scope_for(session, requested_tenant)` to each database operation. Treat it as the capability to act for that tenant. Use its `tenant_id` as a bound SQL parameter on inserts and reads. A lookup by ID also needs this filter. Construct scopes only from checked sessions in application code.

The create handler reads the JSON object, checks the title and body, inserts the note, and returns HTTP 201. Its single SQL statement returns the saved row with `RETURNING`. For a script with several dependent writes, use one connection. Call `begin`, then `commit` on success or `rollback` on failure. See [the handlers](../rift-web-examples/notes/scripts.rift) and [the database adapter](../rift-web-examples/notes/db.rift).

## Run Notes

Set a signing secret. To make a local test session, save this function in `issue.rift` in the new project. Run it from a trusted shell.

```rift
module issue
import web_auth

function main_token() -> Result<Unit, Text>
effects { env, clock, io }
{
  const secret = match env_get("NOTES_SECRET") { Some(s) => s None => { return Err("set NOTES_SECRET") } }
  const session = web_auth.AuthSession { user_id: "demo", tenant_id: "acme", role: "writer", expires_at_ms: now_ms() + 3600000 }
  print(web_auth.sign_session(bytes_of_text(secret), session))
  return Ok(())
}
```

```sh
export NOTES_SECRET=$(openssl rand -hex 32)
token=$(rift run . --entry issue.main_token)
NOTES_DB=sqlite NOTES_SQLITE_PATH=notes.db rift run . &
server=$!
```

Wait for the server to print its address. It listens on loopback at port 8080 by default. Send these requests from the same shell.

```sh
url=http://127.0.0.1:8080
curl -sS "$url/health"
curl -sS -H "Authorization: Bearer $token" -H 'Content-Type: application/json' \
  -d '{"title":"First note","body":"<hello>"}' "$url/tenants/acme/notes"
curl -sS -b "session=$token" "$url/tenants/acme/notes?limit=10"
curl -sS -b "session=$token" "$url/tenants/acme/notes.html"
curl -sS -b "session=$token" "$url/tenants/acme/notes/1"
kill "$server"
```

The list shows the newest IDs first. The default limit is 50. The maximum is 100. A detail request returns HTTP 404 when the tenant has no note with that ID.

To use PostgreSQL, select a database and a role that can create the notes table and index. The app creates them on the first authorized notes request. Set `NOTES_PG_PASS` to the role's password in the server environment.

```sh
NOTES_DB=postgres NOTES_PG_HOST=127.0.0.1 NOTES_PG_PORT=5432 \
  NOTES_PG_USER=notes NOTES_PG_DB=notes rift run .
```

Set `NOTES_PORT` to change the HTTP port. Use 0 to let the system select a port. The example handles one request per connection. Set `NOTES_MAX_REQUESTS` to a positive count for a finite run. The default of 0 keeps the server running.

## Deploy to Serverless (Stack0, Vercel & Cloudflare Workers)

Compile any stateless `rift-web` handler to a standalone WebAssembly module plus zero-dependency ESM bindings (run from the Rift repository root, or prefix the relative `.rift` paths with `$repo/`):

```sh
rift build --wasm --js --entry web_edge.demo_fetch \
  packages/rift-web/web_http.rift \
  packages/rift-web/web_html.rift \
  packages/rift-web/web_auth.rift \
  packages/rift-web/web_edge.rift \
  -o api/rift_app.wasm
```

> **Demo-only auth warning:** `web_edge.demo_fetch` is a self-contained reference handler with a hardcoded demo signing key and an unauthenticated `/api/login` route — do not deploy it as-is for production authentication. Production handlers should verify real credentials and read a private signing key from the platform's runtime environment (`process.env` / Worker `env`).

Then wrap the generated `rift_app.mjs` with `edge/adapter.mjs` (standard Web Fetch `(Request) => Promise<Response>` interface — portable across Stack0, Vercel, Cloudflare Workers, Deno Deploy, Bun, and Node 20+):

- **Next.js App Router (Vercel)**: copy `edge/adapter.mjs` alongside `rift_app.wasm` / `rift_app.mjs` inside `app/[[...rift]]/`, and copy `edge/vercel-route.mjs` to `app/[[...rift]]/route.js` (optional catch-all matches both `/` and `/api/*`; if you rename it to `route.ts`, enable `"allowJs": true` in `tsconfig.json` so TypeScript accepts the `.mjs` module imports).
- **Standalone Vercel Functions**: copy `edge/adapter.mjs` to `api/adapter.mjs` and `edge/vercel-route.mjs` to `api/index.mjs` beside `api/rift_app.wasm` / `api/rift_app.mjs`, and add a `vercel.json` catch-all rewrite so `/` and `/api/*` route to the function while preserving the pathname Rift matches:
  ```json
  { "rewrites": [{ "source": "/(.*)", "destination": "/api/index" }] }
  ```
- **Cloudflare Workers**: copy `edge/adapter.mjs` and `edge/cloudflare-worker.mjs` next to `rift_app.wasm` / `rift_app.mjs` (imports the `.wasm` module directly as a precompiled `WebAssembly.Module`).

Because `adapter.mjs` passes the host clock (`Date.now()`) as a top-level envelope field (`now_ms`) rather than reading HTTP headers, client requests cannot spoof timestamps used for session expiry checks in `web_auth.verify_session`.

## Build a standalone server

Install a C compiler and the SQLite development library on the build host. The Notes binary includes both driver paths. Build from the installed project, then run the executable with the same environment settings. The target host needs the linked SQLite library.

```sh
rift build --aot-c . -o notes-server
NOTES_DB=sqlite ./notes-server
```

## Record and replay a request

Stop the live server first. Start a recording with either database configuration. Send one authenticated HTTP request from another shell. The server closes after its response and finishes the trace.

```sh
NOTES_MAX_REQUESTS=1 rift run . --record notes.trace
rift run . --replay notes.trace
```

Replay uses the recorded HTTP, database, clock, and environment effects. It runs offline without a listener, a SQLite file, or a PostgreSQL server. Restrict access to the trace. It contains request data, session tokens, and configuration secrets.

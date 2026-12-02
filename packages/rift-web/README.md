# rift-web

Build an HTTP/1.1 app with tenant-scoped data access. The [Notes example](../rift-web-examples/notes/) uses the same request handlers and parameterized SQL with SQLite and PostgreSQL.

## Install the package

Run these commands from the Rift repository root. They copy the example to a new project. For an existing project, run the package commands in its directory.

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
| `web_http` | Read an HTTP request with body and time limits. Use `match_route` to extract path parameters. Use `body_json` to parse a request. Use `json_response` or `html_response` to build a response. Use `serve_on` for HTTP or `serve_tls_on` for HTTPS. Both use a worker pool with a stop channel. |
| `web_auth` | Sign a session with `sign_session`. Check its signature and expiry with `verify_session`. Use `scope_for` to check the tenant. Use `require_role` for a role check. |
| `web_db` | Bind query parameters as `SqlValue`. Read a `Row` with typed accessors such as `row_int` and `row_text`. Both drivers report a `DbError` with a code and message. |
| `web_html` | Use `t` for user text. Compose nodes with `el` or helpers such as `li`. Use `doc` to render a page. The renderer escapes text and attribute values. Use `raw` only for trusted markup. |
| `web_sqlite` | Use `open` for a file or `open_memory` for a temporary database. Use `exec`, `query`, or `query_one` with bound parameters. Call `close` after the last operation. The driver uses the system SQLite library through C FFI. |
| `web_pg` | Pass a `PgConfig` to `connect`. Use `connect_with_ssl` for PostgreSQL TLS negotiation. The driver speaks the PostgreSQL wire protocol and supports SCRAM-SHA-256 password authentication. Read `.result` from `query` or `.row` from `query_one`. Use `close` to release a connection. |
| `web_ws` | Upgrade an HTTP connection to an RFC 6455 WebSocket. Send and receive text, binary data, and control frames. |
| `web_migrate` | Apply transactional SQL migrations to SQLite or PostgreSQL. Verify the checksum of each applied migration. |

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

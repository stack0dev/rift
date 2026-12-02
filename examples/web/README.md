# Transaction Script HTTP starter kit

A transaction script handles one operation from authentication to response. Each account script in `handlers.rift` takes the request and a credential check function. It gets a tenant scope, validates the input, and sends one command to the store.

## Run a transaction

Run these commands from the repository root. Use disposable credentials for this local example. A trace contains the credentials, request bodies, and responses.

```sh
export WEB_ALPHA_TOKEN=local-alpha
export WEB_BETA_TOKEN=local-beta
export WEB_SHUTDOWN_TOKEN=local-stop
rift run examples/web --record web.trace -- 127.0.0.1:8080 5000
```

The server prints its bound address. The first argument sets the address and port. Port zero selects a free port. The second argument sets the read deadline in milliseconds and the time allowed for a response write. Its range is 1 to 60000. The defaults are `127.0.0.1:8080` and `5000`.

Use a second shell for the requests.

```sh
url=http://127.0.0.1:8080
auth='Authorization: Bearer local-alpha'
curl -sS "$url/health"
curl -sS -H "$auth" -d '{"id":"a","balance":10}' "$url/accounts"
curl -sS -H "$auth" -d '{"id":"b","balance":0}' "$url/accounts"
curl -sS -H "$auth" -d '{"from":"a","to":"b","amount":7}' "$url/transfers"
curl -sS -H "$auth" "$url/accounts"
curl -sS -X POST -H 'Authorization: Bearer local-stop' "$url/shutdown"
```

The final balances are 3 and 7. After the server prints `stopped`, replay the trace.

```sh
rift run examples/web --replay web.trace
```

Replay takes its arguments, credentials, socket reads, and channel order from the trace. It checks the response writes and prints the recorded output. It requires no listener or client.

## HTTP interface

| Method and path | Input | Success |
| --- | --- | --- |
| `GET /health` | None | 200 with the JSON string `"ok"` |
| `POST /accounts` | Object with `id` and integer `balance` | 201 with the account |
| `GET /accounts/{id}` | Account ID in the path | 200 with the account |
| `GET /accounts` | None | 200 with an array of accounts |
| `POST /transfers` | Object with `from`, `to`, and integer `amount` | 200 with the destination account |
| `PUT /items/{id}` | JSON object | 200 with the stored object |
| `GET /items/{id}` | Item ID in the path | 200 with the stored object |
| `POST /shutdown` | Shutdown bearer token | 200 before the workers exit |

Accounts and items require an `Authorization: Bearer TOKEN` header. The token selects tenant `alpha` or `beta`. An optional `X-Tenant` header must match that tenant. Set distinct tokens. Leave `WEB_SHUTDOWN_TOKEN` unset to disable the shutdown route.

IDs contain 1 to 64 ASCII letters, digits, hyphens, or underscores. Balances range from 0 to 1000000000. A transfer requires two different accounts and a positive amount in that range.

Invalid input returns 400. Invalid credentials return 401. A tenant mismatch returns 403. A missing route or record returns 404. A duplicate account returns 409. Insufficient funds or a destination balance above the limit returns 422. A rejected transfer preserves both balances.

The server accepts one HTTP/1.1 request per connection. It requires a Host header and unique header names. Use Content-Length for request bodies. The head limit is 8192 bytes including the blank line. The body limit is 65536 bytes. The server rejects transfer encoding. Four worker tasks serve connections. Shutdown closes the listener and lets the workers finish accepted requests before it closes the stores.

## Add a transaction script

1. Add a command to `store.Op` if the operation needs state. Handle it in `store.serve`. Each tenant has one actor. The actor owns its maps in memory. A restart starts with empty maps.
2. Add a function to `handlers.rift`. Call `authorize` before reading tenant data. The verifier in `auth.rift` holds the credential table in a closure. A valid `AuthSession` supplies a `TenantScope` with the channel for that tenant. An ID or tenant name alone cannot address a store.
3. Parse the input and call `store.ask` with the scope. Keep all writes for one transaction in one store command. Return a JSON reply or a status error.
4. Register the method and path in `handlers.route`. Add a live request and a failure case in `tests/web.rs`.

```sh
rift check examples/web
rift stops examples/web/auth.rift
cargo test --release --test web
```

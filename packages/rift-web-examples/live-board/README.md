# Live Board (`rift-web` + `@rift/react`)

A full-stack collaborative task board combining:

- **`validate.rift`**: shared `proved` validation module (0 open stops via `rift stops`) used directly on the server and compiled to browser WASM via `rift build --wasm --js`.
- **`db.rift`**: SQLite and PostgreSQL schema migrations (`web_migrate`) and tenant-scoped task queries (`web_auth`, `web_db`, `web_sqlite`, `web_pg`).
- **`server.rift`**: HTTP JSON API (`GET /boards/:tenant/tasks`, `POST /boards/:tenant/tasks`, `POST /boards/:tenant/tasks/:id/toggle`) and tenant-scoped WebSocket broadcast rooms (`GET /ws/:tenant`) built with `web_http`, `web_ws`, `spawn`, and `channel`.
- **`ui/board.tsx`**: TypeScript React client using generated `rift ts-types --json` declarations, `@rift/react` (`createRiftClient`, `createRiftSocket`, `useRiftQuery`, `useRiftAction`, `useRiftSocket`, `useRiftWasm`), and the WASM validator.

## Install `rift-web` and Check

```sh
repo=$(pwd)
export PATH="$repo/target/release:$PATH"
work=$(mktemp -d)
cp "$repo"/packages/rift-web-examples/live-board/*.rift "$work/"
mkdir -p "$work/ui"
cp "$repo"/packages/rift-web-examples/live-board/ui/board.tsx "$work/ui/"
cd "$work"
rift pkg init --name live-board
rift pkg add rift-web "$repo/packages/rift-web"
rift check .
rift stops --open validate.rift
```

## Generate TypeScript Types and WASM Validator

```sh
rift ts-types . --json -o ui/types.d.ts
rift build --wasm --js validate.rift -o ui/validate.wasm
```

## Run the Server

```sh
BOARD_SECRET=local-test-key BOARD_PORT=8080 BOARD_DB=sqlite BOARD_SQLITE_PATH=board.db \
  rift run .
```

To use PostgreSQL, set `BOARD_DB=postgres` along with `BOARD_PG_HOST`, `BOARD_PG_PORT`, `BOARD_PG_USER`, `BOARD_PG_PASS`, and `BOARD_PG_DB`.

## Record and Replay Offline

Set `BOARD_MAX_CONNECTIONS` to a finite count (for example, `3` for one WebSocket subscriber plus two HTTP requests) and pass `--record`:

```sh
BOARD_SECRET=local-test-key BOARD_PORT=0 BOARD_MAX_CONNECTIONS=3 \
  rift run . --record board.trace
rift run . --replay board.trace
```

// Drop-in Vercel Functions / Next.js App Router route handler for a compiled `rift-web` WASM bundle.
//
// Build your Rift handler to WebAssembly (from the Rift repository root):
//   rift build --wasm --js --entry web_edge.demo_fetch \
//     packages/rift-web/web_http.rift packages/rift-web/web_html.rift \
//     packages/rift-web/web_auth.rift packages/rift-web/web_edge.rift \
//     -o api/rift_app.wasm
//
// Routing:
// - Next.js App Router: copy `adapter.mjs` beside `rift_app.wasm` / `rift_app.mjs` in `app/[[...rift]]/` and save this file as
//   `app/[[...rift]]/route.js` (optional catch-all handles `/` and `/api/*`; if using `route.ts`, enable `"allowJs": true` in `tsconfig.json`).
// - Standalone Vercel Functions: export from `api/index.mjs` and add a `vercel.json` rewrite so `/` and `/api/*`
//   forward to `/api/index` while preserving the original request pathname:
//     { "rewrites": [{ "source": "/(.*)", "destination": "/api/index" }] }
//
// NOTE: `web_edge.demo_fetch` uses a fixed demo signing key and unauthenticated `/api/login` for illustration only.
// For production, implement real authentication and pass a private signing key from `process.env`.

import { createFetchHandler } from "./adapter.mjs";
import { instantiate } from "./rift_app.mjs";

const handler = createFetchHandler(() => instantiate(new URL("./rift_app.wasm", import.meta.url)), {
  entry: "demo_fetch",
});

export const GET = handler;
export const HEAD = handler;
export const POST = handler;
export const PUT = handler;
export const PATCH = handler;
export const DELETE = handler;
export const OPTIONS = handler;

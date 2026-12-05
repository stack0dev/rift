// Drop-in Vercel Functions / Next.js App Router route handler for a compiled `rift-web` WASM bundle.
//
// Build your Rift handler to WebAssembly:
//   rift build --wasm --js --entry web_edge.demo_fetch \
//     packages/rift-web/web_http.rift packages/rift-web/web_html.rift \
//     packages/rift-web/web_auth.rift packages/rift-web/web_edge.rift \
//     -o api/rift_app.wasm
//
// Then export HTTP methods from `api/index.mjs` (Vercel Functions) or `app/api/[...rift]/route.ts`:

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

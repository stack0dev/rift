// Drop-in Cloudflare Worker for a compiled `rift-web` WASM bundle.
//
// Build your Rift handler to WebAssembly:
//   rift build --wasm --js --entry web_edge.demo_fetch \
//     packages/rift-web/web_http.rift packages/rift-web/web_html.rift \
//     packages/rift-web/web_auth.rift packages/rift-web/web_edge.rift \
//     -o src/rift_app.wasm
//
// In Cloudflare Workers, import the `.wasm` module directly (Wrangler pre-compiles it as WebAssembly.Module):

import { createFetchHandler } from "./adapter.mjs";
import wasmModule from "./rift_app.wasm";
import { instantiate } from "./rift_app.mjs";

const handler = createFetchHandler(() => instantiate(wasmModule), {
  entry: "demo_fetch",
});

export default {
  fetch(request) {
    return handler(request);
  },
};

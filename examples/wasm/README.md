# WebAssembly 1.0 + JS/TypeScript Demo

Compiles `demo.rift` directly to a standalone `.wasm` binary plus zero-dependency ES module (`demo.mjs`) and TypeScript declarations (`demo.d.ts`) — no `wasm-ld`, `emcc`, or `wasi-sdk` required.

## Build

```sh
rift build --wasm --js examples/wasm/demo.rift -o examples/wasm/demo.wasm
```

## Run in Node.js

```sh
node --input-type=module -e '
  import { instantiate } from "./examples/wasm/demo.mjs";
  const mod = await instantiate();
  console.log(mod.format_greeting("Rift"));
  console.log(mod.summarize([9n, -2n, 4n, 1n]));
  console.log(mod.parse_total("[{\"amount\":10},{\"amount\":32}]"));
'
```

## Run in a browser

```sh
python3 -m http.server 8000
# Open http://localhost:8000/examples/wasm/
```

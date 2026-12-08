# `rift-ui` — Agent-Native Deterministic UI for Rift

`rift-ui` is a pure-Rift declarative UI framework inspired by `expo/exact` and
The Elm Architecture (TEA), designed specifically for AI agents and
zero-dependency WebAssembly deployment:

- **Typed design tokens (`style.rift`)**: Constrained `Tone`, `Space` (4px grid),
  `Align`, `Justify`, and `BoxStyle` tokens so agents never invent arbitrary CSS.
- **Pure-data UI trees + built-in a11y audit (`node.rift`)**: Interactive
  elements bind explicit string action IDs (`data-action`, `data-input`,
  `data-toggle`) instead of opaque closures. `audit_tree(root)` statically checks
  for missing labels, missing actions, empty headings, and duplicate sibling keys.
- **Structural VDOM diff & pure patch applier (`diff.rift`)**: `diff_nodes(a, b)`
  produces minimal `List<Patch>` operations verified in-memory by
  `apply_patches(a, diff_nodes(a, b)) == b`.
- **SSR + semantic a11y tree dump (`ssr.rift`)**: Escaped HTML rendering
  (`render_html`), compact semantic tree dumps for agent inspection
  (`render_a11y`), and JSON serialization for Wasm/JS bridges.
- **Deterministic record & replay (`app.rift`)**: `replay_events` executes any
  `List<UiEvent>` from initial state and captures every intermediate state,
  rendered tree, minimal DOM patch list, command, and accessibility audit.
- **Zero-dependency Wasm DOM reconciler (`runtime/dom.mjs`)**: Compiles any
  `rift-ui` app with `rift build --wasm --js` and mounts it onto the browser DOM
  (or a test DOM in Node) in constant memory.
- **Zero-dependency Expo / React Native host runtime (`runtime/expo.mjs`)**:
  Renders the exact same compiled `rift-ui` Wasm app natively onto React Native
  primitives (`SafeAreaView`, `ScrollView`, `View`, `Text`, `Pressable`,
  `TextInput`, `Switch`, `Modal`) with light/dark semantic themes, incremental
  `useSyncExternalStore` VNode patching, `Focus` ref routing, and `Navigate`
  hooks for `expo-router`.

## Quick start

```sh
# Type-check, verify all built-in examples, and audit stop sites:
rift check packages/rift-ui

# Build the interactive demo to WebAssembly + ESM + TypeScript declarations:
rift build --wasm --js packages/rift-ui --entry demo.wasm_entry -o dist/ui_demo.wasm
```

## Mount in Expo / React Native

```js
import React from "react";
import * as RN from "react-native";
import { router } from "expo-router";
import { instantiate } from "./dist/ui_demo.mjs";
import { createRiftExpoComponent } from "./packages/rift-ui/runtime/expo.mjs";

const sdk = await instantiate();
const { Component: RiftScreen } = createRiftExpoComponent(React, RN, sdk, {
  theme: "dark",
  onNavigate: (url) => router.push(url),
});

export default RiftScreen;
```

On the Web (`runtime/dom.mjs`), mount `safe_area` / `scroll_view` into a height-bounded container (for example `height: 100vh`) so `scroll_view` scrolls internally instead of expanding the page.

## Install into a Rift project

```sh
rift pkg add rift-ui ./packages/rift-ui
```

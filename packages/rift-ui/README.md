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
- **Pure-Rift TrueType `.ttf` font rasterizer (`ttf.rift`)**: Zero-dependency
  SFNT parser (`cmap` format 4/12, `head`/`hhea`/`hmtx`/`loca`/`glyf` simple +
  compound glyphs) with 4x analytic coverage anti-aliasing and per-size glyph
  caching (renders Apple SF Pro / Arial / DejaVu Sans natively).
- **Responsive Flexbox + Grid layout & geometry auditor (`layout.rift`)**:
  Pure-Rift 2-pass layout supporting `Row`, `Column`, `wrap_row` (`flex-wrap`),
  `grid` (`repeat(N, 1fr)`), multi-line word wrapping, scroll offsets, `(x, y)`
  `hit_test`, JSON box export (`layout_to_json`), and automated layout checks
  (`LAY001`–`LAY007`).
- **Backend-agnostic Display List & SDF Retina rasterizer (`display.rift`,
  `preview.rift`)**: Emits one shared `DisplayList` (`FillRoundedRect`,
  `StrokeRoundedRect`, `DropShadow`, `DrawText`, `DrawLine`, `ClipPush`/`ClipPop`)
  rasterized with smooth 2D Rounded-Box SDF anti-aliasing, soft shadows, and 2x
  Retina PNG encoding (`rift run packages/rift-ui --entry headless_demo.run_demo -- out.png`).
- **Analytic spring physics & headless agent server (`spring.rift`,
  `headless.rift`)**: Exact closed-form damped harmonic springs (underdamped,
  critically damped, overdamped; velocity-preserving on interrupt) plus a reusable
  `HeadlessSession<S>` and newline-delimited JSON stdio server (`headless.serve_demo`)
  supporting `snapshot`, `click`, `click_xy`, `type`, `key` (`Tab`/`Enter`/`Escape`),
  `scroll`, `advance_ms`, `resize`, `theme`, `display_list`, and `screenshot`.
  `insert` types at the caret of the input that has the focus, and `scroll` with an `id` scrolls
  a surface.
- **Text editing (`edit.rift`)**: A caret, a selection, words, undo, and composed text for each
  text input of a headless session or a macOS window.
- **Large content (`node.surface`)**: The app keeps the scroll offset and gives only the elements
  that show, each at a point (`node.place`). Headless sessions and macOS windows have surfaces.
  `runtime/dom.mjs` and `runtime/expo.mjs` draw them but do not scroll them. In the browser,
  `packages/rift-ui-native/web/page.mjs` draws them with WebGPU and scrolls them.
- **Formatted text (`markdown.rift`, `rich.rift`)**: `markdown.view(key, markdown.parse(text, finished),
  copy)` gives the elements of a Markdown text: headings, lists, quotes, tables, links, and code with a
  button that copies it. `finished` is false while the text arrives, so half of a mark does not show
  as signs. HTML in the text shows as text. The signs of strikethrough are dropped.
- **Feeds (`node.feed`)**: A long list that stays at its end while entries come, until the user scrolls
  up. `runtime/dom.mjs` has no button that goes back to the end. `runtime/expo.mjs` does not draw feeds,
  text areas, and formatted text as such, and does nothing for `ShowEnd`.
- **Jobs (`app.Command.Start` and `Stop`)**: `update` starts work that runs beside the app and gets
  `Progress` and `Done` events. Windows run a job as a Rift task (`packages/rift-ui-native`), and
  the JavaScript hosts call `options.jobs` (`runtime/jobs.mjs`). In a headless session the test or
  the agent answers a job: `answer_job`, the op `job`, or the MCP tool `ui_job`.
- **Automatic state-space crawler (`explore.rift`)**: `explore_app` automatically
  discovers every enabled action/input/toggle from rendered trees and BFS-explores
  reachable states, verifying `audit_tree`, VDOM patch soundness, and multi-viewport
  `audit_layout` directly inside `rift check`.
- **Composable App Widget Kit (`widgets.rift`)**: Sortable `data_table`,
  normalized `bar_chart`, responsive `kpi_strip`, and deterministic cursor-based
  `TextFieldState` editing (`text_insert`, `text_backspace`, `text_move_left`,
  `text_move_right`, `text_field_with_caret`).
- **Pixel-level visual regression diff engine (`visual_diff.rift`)**: Compares
  before/after renders (`compare_canvases`), reports exact changed pixel %, max
  channel delta, and changed bounding box, and composes 3-panel Before | After |
  Diff-Highlight contact sheets (`compose_diff_sheet`).
- **Native JSON-RPC 2.0 MCP server (`mcp.rift`)**: Run
  `rift run packages/rift-ui --entry mcp.run_demo_mcp` to expose `ui_inspect`,
  `ui_click`, `ui_type`, `ui_key`, `ui_job`, `ui_explore`, `ui_render`, and `ui_diff` to
  coding agents over stdio.
- **macOS window**: `packages/rift-ui-native` draws the same `DisplayList` on the GPU and runs
  an app in a window.
- **Zero-dependency Wasm DOM reconciler (`runtime/dom.mjs`)**: Compiles any
  `rift-ui` app with `rift build --wasm --js` and mounts it onto the browser DOM
  (or a test DOM in Node) in constant memory.
- **Styles for the browser (`web_style.rift`, `runtime/ui.css`)**: `rift run --entry
  web_style.print_styles packages/rift-ui > ui.css` and then `cat packages/rift-ui/runtime/ui.css >>
  ui.css` give one stylesheet with the colors and the icons of the native look.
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

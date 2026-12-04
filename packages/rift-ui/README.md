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

## Quick start

```sh
# Type-check, verify all built-in examples, and audit stop sites:
rift check packages/rift-ui

# Build the interactive demo to WebAssembly + ESM + TypeScript declarations:
rift build --wasm --js packages/rift-ui --entry demo.wasm_entry -o dist/ui_demo.wasm
```

## Install into a Rift project

```sh
rift pkg add rift-ui ./packages/rift-ui
```

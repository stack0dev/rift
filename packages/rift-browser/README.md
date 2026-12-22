# `rift-browser` — Instant Pure-Rift Agent Browser, Layout Auditor & JS Runtime

A fast, agent-first headless browser, CSS layout/visual auditor, PNG renderer, and ES2023 JavaScript runtime built in Rift.

## Architecture (Milestone 1 + Milestone 2)

- **`dom.rift`** — Arena-allocated DOM (`NodeId` indices, normalized `inner_text`, `text_content`, `outer_html`, attribute/class/traversal helpers).
- **`html.rift`** — Fault-tolerant HTML5 tokenizer & tree builder (raw text `<script>`/`<style>`, void elements, implicit auto-closing, entity decoding, malformed markup recovery).
- **`selector.rift`** — CSS selector engine (`query_selector`, `query_selector_all`, `matches`, `closest`, `specificity`) supporting all 4 combinators (` `, `>`, `+`, `~`), all 7 attribute operators (`=`, `~=`, `|=`, `^=`, `$=`, `*=`, presence + `i` flag), and pseudo-classes (`:first-child`, `:last-child`, `:only-child`, `:empty`, `:root`, `:checked`, `:disabled`, `:enabled`, `:nth-child(...)`, `:not(...)`, `:is(...)`).
- **`session.rift`** — HTTP/HTTPS session over `web_client` with cookie jar (host-only matching, explicit `Domain=` validation rejecting empty, single-label, and common two-label public suffixes; full Mozilla PSL is not embedded), cross-origin redirect header stripping, history stack, link clicking, and form filling/submission.
- **`snapshot.rift`** — Agent-native semantic snapshotter with stable `@e1`, `@e2`, ... interactive refs, resolved link extraction, and automated HTML/accessibility/HTTP auditing (`duplicate_id`, `missing_alt`, `missing_accessible_name`, `unlabeled_input`, `empty_heading`, `missing_title`, `broken_anchor`, `http_error`).
- **`css.rift`** — Pure-Rift CSS parser & cascade engine (`<style>` blocks, inline `style="..."`, `@media (min-width/max-width)` responsive queries, selector specificity + `!important` + inheritance, colors & lengths).
- **`layout.rift`** — Pure-Rift Box-Model, Flexbox, CSS Grid, and positioned layout engine (`desktop` / `mobile` / custom `WxH` viewports) plus automated visual & layout auditing (`horizontal_overflow`, `overlapping_interactive`, `offscreen_interactive`, `zero_size_interactive`, `clipped_text`, `small_tap_target`, `low_contrast` WCAG 2.1).
- **`render.rift`** — Zero-dependency pure-Rift 2D page renderer & stored-DEFLATE PNG encoder with SDF rounded rectangles, CSS z-order stacking, red/amber layout-bug bounding-box overlays, and side-by-side Desktop + Mobile responsive audit sheets.
- **`js.rift` + `native/qjs_bridge.c`** — Embedded ES2023 JavaScript execution via optional **QuickJS-NG** `extern "C"` FFI (`native/build_qjs.sh` builds `target/rift-browser/librift_browser_qjs.{dylib,so}`) with a Browser DOM & event-loop shim (`document`, `Element`, `Event`, `addEventListener`, `dispatchEvent`, `innerHTML`, `MutationObserver`, `console`, `localStorage`, timers, microtasks) and strict 64 MiB memory + 2s execution timeout limits. Falls back cleanly to the zero-dependency built-in `rift-lite` DOM script evaluator when the native library is not built.
- **`resources.rift`** — Parallel external subresource loader (`<link rel="stylesheet" href="...">` inlined for CSS layout/rendering, `<script src="...">` pre-fetched in document order, and cooperative `fetch()` HTTP/cookie requests for both `http(s)://` and `file://`).
- **`mcp.rift`** — Native JSON-RPC 2.0 MCP server (`rift-browser mcp`) exposing 10 tools (`browser_open`, `browser_snapshot`, `browser_click`, `browser_fill`, `browser_query`, `browser_eval`, `browser_layout`, `browser_audit`, `browser_screenshot`, `browser_status`) as a zero-Chromium Playwright MCP replacement.
- **`server.rift`** — Persistent newline-delimited JSON-RPC stdio control server (`rift-browser serve`) keeping live session, cookies, history, viewport, and JS interaction state warm across agent turns (`open`, `snapshot`, `click`, `fill`, `query`, `eval`, `layout`, `audit`, `screenshot`, `viewport`, `back`, `status`, `quit`).
- **`main.rift`** — Unified CLI with `--json`, `--js`, `--layout`, `--mobile`, `--viewport WxH`, `--responsive`, and full `rift run --record` / `--replay` compatibility.

## Quick start

```sh
# Type-check and run all built-in examples
rift check packages/rift-browser

# Optional: build the native QuickJS-NG ES2023 bridge (macOS .dylib / Linux .so)
sh packages/rift-browser/native/build_qjs.sh

# Snapshot a live page or local HTML file (add --js to hydrate scripts first)
rift run packages/rift-browser -- snapshot https://rift.stack0.app
rift run packages/rift-browser -- eval packages/rift-browser/examples/demo_spa.html 'document.getElementById("hydrated-state").textContent'

# Run responsive CSS layout + WCAG contrast + overlap audit
rift run packages/rift-browser -- layout packages/rift-browser/examples/demo_spa.html --mobile --js

# Render a side-by-side Desktop + Mobile PNG screenshot with visual bug overlays
rift run packages/rift-browser -- screenshot packages/rift-browser/examples/demo_spa.html audit.png --js --responsive

# Audit and crawl same-origin routes in parallel (HTML + a11y + layout)
rift run packages/rift-browser -- check https://rift.stack0.app --crawl --max-pages 10 --layout --json

# Run the persistent JSON-RPC agent control server or MCP server over stdio
rift run packages/rift-browser -- serve
rift run packages/rift-browser -- mcp
```

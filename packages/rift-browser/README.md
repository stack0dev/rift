# `rift-browser` — Instant Pure-Rift Agent Browser & UI Verifier

A fast, zero-dependency, agent-first headless browser and UI verification engine written in Rift.

## Architecture (Milestone 1)

- **`dom.rift`** — Arena-allocated DOM (`NodeId` indices, normalized `inner_text`, `text_content`, `outer_html`, attribute/class/traversal helpers).
- **`html.rift`** — Fault-tolerant HTML5 tokenizer & tree builder (raw text `<script>`/`<style>`, void elements, implicit auto-closing, entity decoding, malformed markup recovery).
- **`selector.rift`** — CSS selector engine (`query_selector`, `query_selector_all`, `matches`, `closest`, `specificity`) supporting all 4 combinators (` `, `>`, `+`, `~`), all 7 attribute operators (`=`, `~=`, `|=`, `^=`, `$=`, `*=`, presence + `i` flag), and pseudo-classes (`:first-child`, `:last-child`, `:only-child`, `:empty`, `:root`, `:checked`, `:disabled`, `:enabled`, `:nth-child(...)`, `:not(...)`, `:is(...)`).
- **`session.rift`** — HTTP/HTTPS session over `web_client` with per-hop cookie jar, redirect handling, history stack, link clicking, and form filling/submission (`fill_input`, `set_checked`, `select_option`, `submit_form`).
- **`snapshot.rift`** — Agent-native semantic snapshotter with stable `@e1`, `@e2`, ... interactive refs, resolved link extraction, and automated HTML/accessibility/HTTP auditing (`duplicate_id`, `missing_alt`, `missing_accessible_name`, `unlabeled_input`, `empty_heading`, `missing_title`, `broken_anchor`, `http_error`).
- **`main.rift`** — CLI supporting `open`, `snapshot`, `query`, `links`, `audit`, and multi-core parallel `check --crawl`, with `--json` output and full `rift run --record` / `--replay` compatibility.

## Quick start

```sh
# Type-check and run all built-in examples
rift check packages/rift-browser

# Snapshot a live page or local HTML file
rift run packages/rift-browser -- snapshot https://rift.stack0.app

# Query elements with CSS selectors
rift run packages/rift-browser -- query https://rift.stack0.app "main h2"

# Audit and crawl same-origin routes in parallel
rift run packages/rift-browser -- check https://rift.stack0.app --crawl --max-pages 10 --json

# Record and replay a live audit deterministically
rift run packages/rift-browser --record run.trace -- check https://rift.stack0.app
rift run packages/rift-browser --replay run.trace -- check https://rift.stack0.app
```

# `rift-tui`

Pure-Rift, agent-native terminal UI framework with a platform-agnostic semantic UI IR, flex 2D cell layout, minimal ANSI diff rendering, SGR mouse + keyboard input, a deterministic headless driver, and a built-in JSON-RPC 2.0 `--mcp` server.

## Modules

- [`style.rift`](style.rift) — Semantic color/intent tokens (`Tone`, `Border`, `Color`, `TextStyle`) shared conceptually with `rift-ui`.
- [`ui.rift`](ui.rift) — Pure-data semantic UI IR (`Stack`, `Row`, `Card`, `Modal`, `Text`, `Badge`, `Divider`, `Spacer`, `Progress`, `Button`, `Input`, `ListView`, `Table`) with explicit string `id`/`action_id`s and `audit_tree`.
- [`buffer.rift`](buffer.rift) — Bounds-clipped 2D character cell buffer, Unicode box drawing (`Single`, `Rounded`, `Double`, `Heavy`), modal backdrop dimming, and `to_plain_text` snapshots.
- [`layout.rift`](layout.rift) — Flex/constraint 2D layout engine that renders to `buffer.Screen` and produces an exact `WidgetBox` hit-test map (`hit_test`, `find_widget`, `widgets_to_json`).
- [`ansi.rift`](ansi.rift) — Minimal ANSI/VT100 diff renderer (`render_full`, `render_diff`) plus alternate-screen and SGR mouse enter/leave helpers.
- [`event.rift`](event.rift) — Typed keyboard + SGR mouse byte-stream parser (`parse_bytes`) and headless key-name parser (`parse_key_name`).
- [`headless.rift`](headless.rift) — Deterministic headless driver (`start`, `screen_text`, `widget_tree_json`, `send_key`, `type_text`, `click`, `click_id`) for unit tests and snapshots.
- [`mcp.rift`](mcp.rift) — Built-in JSON-RPC 2.0 stdio MCP server exposing `screen_text`, `widget_tree`, `send_key`, `type_text`, `click`, and `click_id` on any `rift-tui` app.
- [`tty.rift`](tty.rift) — Live interactive terminal loop using Rift's `io` TTY builtins (`term_size`, `term_raw_enter`, `term_raw_exit`, `print_raw`, `read_stdin_within`).
- [`demo.rift`](demo.rift) — Interactive **Rift Operations Dashboard** showcase.

## Run the Demo

```sh
# Live interactive terminal UI (keyboard + mouse, Ctrl+C or q to quit)
rift run packages/rift-tui --entry demo.run

# Render a crisp 80x24 plain-text snapshot headlessly
rift run packages/rift-tui --entry demo.run -- --headless

# Expose the live TUI as a JSON-RPC 2.0 MCP server over stdio
rift run packages/rift-tui --entry demo.run -- --mcp
```

# rift-agent

A general-purpose, zero-dependency coding agent written in pure Rift — works across any repository or language (Rust, TypeScript, Python, Go, Rift, etc.) with multi-provider LLM support, workspace-scoped tools, MCP JSON-RPC bridging, subagents, persistent JSONL sessions, and automatic context compaction.

## Quick start

```sh
# Single-shot workspace edit (default `workspace` mode: file read/edit/search only)
ANTHROPIC_API_KEY=... rift run packages/rift-agent -- \
  --model claude-sonnet-4-6 \
  --cwd /path/to/repo \
  --prompt "Find and fix the off-by-one bug in parser.rs"

# Full-auto run with shell (`bash`) and stdio MCP (`mcp_call`) enabled
ANTHROPIC_API_KEY=... rift run packages/rift-agent -- \
  --model claude-sonnet-4-6 \
  --mode full-auto \
  --cwd /path/to/repo \
  --prompt "Find and fix the off-by-one bug in parser.rs and run tests"

# Self-hosted open-source model on Modal/vLLM with automatic `rift verify` self-healing gate
MODAL_API_KEY=... rift run packages/rift-agent -- \
  --provider vllm \
  --model Qwen/Qwen3-Coder-30B-A3B-Instruct \
  --api-base https://your-workspace--rift-vllm-serve.modal.run/v1 \
  --api-key-env MODAL_API_KEY \
  --mode workspace \
  --rift-verify \
  --cwd /path/to/rift-app \
  --json \
  --prompt "Implement the invoice webhook endpoint and ensure verification passes"

# Local Ollama model
rift run packages/rift-agent -- \
  --model ollama:qwen2.5-coder \
  --cwd . \
  --prompt "Summarize the architecture of this repo"

# Interactive REPL with persistent JSONL session
rift run packages/rift-agent -- --interactive --model claude-sonnet-4-6 --cwd .

# Resume a previous session and emit structured JSON
rift run packages/rift-agent -- --list-sessions --cwd .
rift run packages/rift-agent -- --resume <session_id> --json --prompt "Now add a regression test"
```

## Architecture

| Module | Role |
| --- | --- |
| `agent_types` | Provider-neutral `Message`, `ToolDef`, `ToolCall`, `Usage`, `ApprovalMode` (`ReadOnly`, `WorkspaceWrite`, `FullAuto`), `AgentConfig`, and JSON result serialization. |
| `agent_http` | Self-contained HTTP/1.1 + HTTPS/TLS client with `Content-Length` & chunked decoding, timeouts, and bounded retry on HTTP 429/5xx. |
| `agent_provider` | Native wire adapters for **OpenAI** (`/v1/chat/completions`), **Anthropic** (`/v1/messages` with `tool_use`/`tool_result` & cache token accounting), and **Ollama** (`/api/chat`). |
| `agent_tools` | Workspace-bounded coding tools (`read_file`, `write_file`, `edit_file`, `list_dir`, `glob`, `grep`, `web_fetch`) plus `full-auto`-only `bash` and interactive `mcp_call` for any stdio MCP server such as `rift mcp`. |
| `agent_session` | Auto-discovery of `AGENTS.md` / `CLAUDE.md` / `.rift-agent.md`, token estimation & automatic context compaction, and `.rift-agent/sessions/<id>.jsonl` persistence/resume. |
| `agent_loop` | Multi-turn tool-calling loop with loop-guard detection, wall-clock deadline, incremental session persistence, and scoped recursive `subagent` delegation. |
| `main` | CLI & interactive REPL (`/help`, `/compact`, `/clear`, `/session`, `/exit`). |

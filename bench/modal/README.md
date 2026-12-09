# Self-hosted Open-Source Coding Models on Modal

Serve an open-source coding model (default: `Qwen/Qwen3-Coder-30B-A3B-Instruct`, MoE with ~3.3B active parameters and native tool calling) on [Modal](https://modal.com) with scale-to-zero and prefix caching, then drive it with either:

1. **`bench/harness`** — measure Rift vs TypeScript across the 36 benchmark tasks (with or without `--rift-mcp true`).
2. **`packages/rift-agent --rift-verify`** — run a self-healing cloud coding agent gated by `rift verify --json .`.

## 1. Deploy on Modal

### Authenticated deployment (recommended)

When `USE_VLLM_API_KEY_SECRET=1` is set, `vllm_server.py` binds vLLM to internal loopback (`127.0.0.1:8001`) behind an ASGI proxy on port `8000` that enforces constant-time `Authorization: Bearer` validation on every route and blocks non-`/v1/*` paths (including vLLM's unauthenticated `/invocations` route).

Generate and retain `VLLM_API_KEY` before creating the Modal secret so the secret and client commands share the exact token:

```sh
pip install modal
modal setup

export MODEL_ID="Qwen/Qwen3-Coder-30B-A3B-Instruct"
RAW_KEY="$(openssl rand -hex 16)" && test -n "$RAW_KEY" && export VLLM_API_KEY="sk-rift-$RAW_KEY"
modal secret create rift-vllm-key VLLM_API_KEY="$VLLM_API_KEY"
USE_VLLM_API_KEY_SECRET=1 modal deploy bench/modal/vllm_server.py
```

### Unauthenticated deployment (public/ephemeral benchmarks only)

If you omit `USE_VLLM_API_KEY_SECRET=1`, the endpoint serves **without Bearer authentication** (do not expose private models or long-lived capacity this way):

```sh
modal deploy bench/modal/vllm_server.py
```

Modal prints a URL of the form `https://<workspace>--rift-vllm-serve.modal.run`. Weights and vLLM compile artifacts persist in Modal Volumes (`rift-hf-cache`, `rift-vllm-cache`), and idle containers scale to zero after `SCALEDOWN_WINDOW` seconds (default `300`).

### Override model or GPU

Export `MODEL_ID` (and keep `USE_VLLM_API_KEY_SECRET=1`) so both the redeployed server and subsequent client commands use the same model:

```sh
export MODEL_ID="Qwen/Qwen3-Coder-30B-A3B-Instruct"
USE_VLLM_API_KEY_SECRET=1 \
GPU_TYPE=A100-80GB \
MAX_MODEL_LEN=65536 \
TOOL_CALL_PARSER=qwen3_coder \
modal deploy bench/modal/vllm_server.py
```

## 2. Smoke-test `/v1/models`, auth isolation, and tool calling

`smoke` retries `/v1/models` across cold start (up to 15 minutes), verifies unauthenticated `/invocations` is rejected when `VLLM_API_KEY` is set, picks the deployed model ID advertised by `/v1/models`, and exits nonzero if the model does not emit a valid `rift_verify` tool call:

```sh
modal run bench/modal/vllm_server.py --base-url https://<workspace>--rift-vllm-serve.modal.run
```

## 3. Run the 36-task Rift vs TypeScript benchmark

Build the release `rift` binary first (`cargo build --release`), add its directory to `PATH`, and pass it via `--rift-bin`.
For `--langs rift,ts`, ensure `tsc` and `node` (v20+ with `--permission` support) are installed on `PATH`; pass `--langs rift` if you only want to benchmark Rift.

```sh
cargo build --release
RIFT_BIN_DIR="$(pwd)/target/release"
export PATH="$RIFT_BIN_DIR:$PATH"

# Use a distinct --out path per model/GPU deployment (reuse the same file only when resuming)
OUT_SLUG="$(printf '%s-%s' "${MODEL_ID:-Qwen/Qwen3-Coder-30B-A3B-Instruct}" "${GPU_TYPE:-L40S}" | tr '/: ' '---')"

# Apples-to-apples 6-tool CLI comparison (Rift vs TypeScript)
rift run bench/harness -- \
  --tasks bench/tasks \
  --list bench/measured.txt \
  --rift-bin "$RIFT_BIN_DIR" \
  --langs rift,ts \
  --agent openai \
  --model "${MODEL_ID:-Qwen/Qwen3-Coder-30B-A3B-Instruct}" \
  --api-base https://<workspace>--rift-vllm-serve.modal.run/v1 \
  --api-key-env VLLM_API_KEY \
  --out "/tmp/${OUT_SLUG}-cli.jsonl"

# Rift with MCP (`rift_verify`, `rift_fix`, `rift_stops`, `rift_laws`, etc.)
rift run bench/harness -- \
  --tasks bench/tasks \
  --list bench/measured.txt \
  --rift-bin "$RIFT_BIN_DIR" \
  --langs rift \
  --agent openai \
  --rift-mcp true \
  --model "${MODEL_ID:-Qwen/Qwen3-Coder-30B-A3B-Instruct}" \
  --api-base https://<workspace>--rift-vllm-serve.modal.run/v1 \
  --api-key-env VLLM_API_KEY \
  --out "/tmp/${OUT_SLUG}-mcp.jsonl"

# Compare pass rates, tokens, and tasks/hour for the OpenAI-compatible agent
rift run bench/analysis -- "/tmp/${OUT_SLUG}-cli.jsonl" --agent openai
```

## 4. Run `rift-agent` with `--rift-verify` self-healing

```sh
rift run packages/rift-agent -- \
  --provider vllm \
  --model "${MODEL_ID:-Qwen/Qwen3-Coder-30B-A3B-Instruct}" \
  --api-base https://<workspace>--rift-vllm-serve.modal.run/v1 \
  --api-key-env VLLM_API_KEY \
  --mode workspace \
  --rift-verify \
  --cwd /path/to/rift-app \
  --json \
  --prompt "Add input validation and examples for the webhook handler"
```

When `--rift-verify` is enabled, `rift-agent` runs `rift verify --json .` before accepting completion and feeds any failing diagnostics, lints, failing examples, open stops, or unproved laws back into the conversation (up to 3 self-healing rounds), reporting `"verified": true` in `--json` output once the project passes cleanly — and exiting nonzero whenever verification does not pass (including `verify_failed`, `max_turns`, `loop_guard`, or `timeout`).

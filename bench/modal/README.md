# Self-hosted Open-Source Coding Models on Modal

Serve an open-source coding model (default: `Qwen/Qwen3-Coder-30B-A3B-Instruct`, MoE with ~3.3B active parameters and native tool calling) on [Modal](https://modal.com) with scale-to-zero and prefix caching, then drive it with either:

1. **`bench/harness`** — measure Rift vs TypeScript across the 36 benchmark tasks (with or without `--rift-mcp true`).
2. **`packages/rift-agent --rift-verify`** — run a self-healing cloud coding agent gated by `rift verify --json .`.

## 1. Deploy on Modal

```sh
pip install modal
modal setup

# Optional: protect the public Modal URL with a Bearer token
modal secret create rift-vllm-key VLLM_API_KEY="sk-rift-$(openssl rand -hex 16)"

# Deploy (add USE_VLLM_API_KEY_SECRET=1 if you created the secret above)
USE_VLLM_API_KEY_SECRET=1 modal deploy bench/modal/vllm_server.py
```

Modal prints a URL of the form `https://<workspace>--rift-vllm-serve.modal.run`. Weights and vLLM compile artifacts persist in Modal Volumes (`rift-hf-cache`, `rift-vllm-cache`), and idle containers scale to zero after `SCALEDOWN_WINDOW` seconds (default `300`).

### Override model or GPU

```sh
MODEL_ID=Qwen/Qwen3-Coder-30B-A3B-Instruct \
GPU_TYPE=A100-80GB \
MAX_MODEL_LEN=65536 \
TOOL_CALL_PARSER=qwen3_coder \
modal deploy bench/modal/vllm_server.py
```

## 2. Smoke-test `/v1/models` and tool calling

```sh
export VLLM_API_KEY="sk-rift-..."
modal run bench/modal/vllm_server.py --base-url https://<workspace>--rift-vllm-serve.modal.run
```

## 3. Run the 36-task Rift vs TypeScript benchmark

```sh
export VLLM_API_KEY="sk-rift-..."

# Apples-to-apples 6-tool CLI comparison (Rift vs TypeScript)
rift run bench/harness -- \
  --tasks bench/tasks \
  --list bench/measured.txt \
  --langs rift,ts \
  --agent openai \
  --model Qwen/Qwen3-Coder-30B-A3B-Instruct \
  --api-base https://<workspace>--rift-vllm-serve.modal.run/v1 \
  --api-key-env VLLM_API_KEY \
  --out /tmp/qwen3-cli.jsonl

# Rift with MCP (`rift_verify`, `rift_fix`, `rift_stops`, `rift_laws`, etc.)
rift run bench/harness -- \
  --tasks bench/tasks \
  --list bench/measured.txt \
  --langs rift \
  --agent openai \
  --rift-mcp true \
  --model Qwen/Qwen3-Coder-30B-A3B-Instruct \
  --api-base https://<workspace>--rift-vllm-serve.modal.run/v1 \
  --api-key-env VLLM_API_KEY \
  --out /tmp/qwen3-mcp.jsonl

# Compare pass rates, tokens, and tasks/hour
rift run bench/analysis -- /tmp/qwen3-cli.jsonl
```

## 4. Run `rift-agent` with `--rift-verify` self-healing

```sh
export VLLM_API_KEY="sk-rift-..."

rift run packages/rift-agent -- \
  --provider vllm \
  --model Qwen/Qwen3-Coder-30B-A3B-Instruct \
  --api-base https://<workspace>--rift-vllm-serve.modal.run/v1 \
  --api-key-env VLLM_API_KEY \
  --mode workspace \
  --rift-verify \
  --cwd /path/to/rift-app \
  --json \
  --prompt "Add input validation and examples for the webhook handler"
```

When `--rift-verify` is enabled, `rift-agent` runs `rift verify --json .` before accepting completion and feeds any failing diagnostics, lints, failing examples, open stops, or unproved laws back into the conversation (up to 3 self-healing rounds), reporting `"verified": true` in `--json` output once the project passes cleanly.

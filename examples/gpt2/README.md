# GPT-2 124M / DialoGPT Chatbot in Pure Rift

A real OpenAI GPT-2 / DialoGPT inference engine and interactive multi-turn chatbot written in 100% pure Rift — **zero Python, zero PyTorch, zero C libraries, zero weight conversion scripts**.

It reads HuggingFace's official `model.safetensors` (`F32`, `F16`, or `BF16`), `config.json`, `vocab.json`, and `merges.txt` directly into Rift's built-in `Array` kernels.

## Files

- `safetensors.rift` — Pure-Rift `.safetensors` binary parser and IEEE-754 `F32`/`F16`/`BF16` decoder (auto-resolves both `h.*` and `transformer.h.*` prefixes).
- `bpe.rift` — Byte-level OpenAI GPT-2 BPE tokenizer (`vocab.json` + `merges.txt`, full 256-byte Unicode bijection, GPT-2 pre-tokenizer, `<|endoftext|>` handling).
- `gpt2.rift` — Full transformer forward pass with per-layer KV cache, LayerNorm, multi-head causal self-attention, `gelu_new` MLP, tied or explicit `lm_head`, top-k / temperature / greedy sampling, one-shot completion mode, and interactive multi-turn chat REPL.

## Quick start

### 1. Download official HuggingFace weights (once)

**Option A — OpenAI GPT-2 Small (124M, F32, ~548 MB):**
```sh
mkdir -p /tmp/gpt2-weights && cd /tmp/gpt2-weights
curl -fsSLO https://huggingface.co/openai-community/gpt2/resolve/main/model.safetensors
curl -fsSLO https://huggingface.co/openai-community/gpt2/resolve/main/config.json
curl -fsSLO https://huggingface.co/openai-community/gpt2/resolve/main/vocab.json
curl -fsSLO https://huggingface.co/openai-community/gpt2/resolve/main/merges.txt
```

**Option B — Microsoft DialoGPT-small (124M conversational fine-tune, F16, ~250 MB):**
```sh
mkdir -p /tmp/dialogpt-weights && cd /tmp/dialogpt-weights
curl -fsSLO https://huggingface.co/microsoft/DialoGPT-small/resolve/main/model.safetensors
curl -fsSLO https://huggingface.co/microsoft/DialoGPT-small/resolve/main/config.json
curl -fsSLO https://huggingface.co/microsoft/DialoGPT-small/resolve/main/vocab.json
curl -fsSLO https://huggingface.co/microsoft/DialoGPT-small/resolve/main/merges.txt
```

### 2. Check & run

```sh
# Type-check all 3 modules and run inline IEEE-754, BPE, LayerNorm, and GELU unit tests (~18 ms):
rift check examples/gpt2

# One-shot text generation:
rift run examples/gpt2 -- /tmp/gpt2-weights \
  --prompt "In a world where AI agents write their own programming languages," \
  --tokens 60 --temp 0.8 --top-k 40

# Interactive multi-turn chatbot (GPT-2):
rift run examples/gpt2 -- /tmp/gpt2-weights

# Interactive multi-turn chatbot (DialoGPT-small):
rift run examples/gpt2 -- /tmp/dialogpt-weights --dialogpt

# Compile to a standalone native C99 binary:
rift build --aot-c examples/gpt2 -o gpt2-chat
./gpt2-chat /tmp/dialogpt-weights --dialogpt
```

## Measured performance (Apple Silicon Mac Studio, pure CPU, zero BLAS/FFI)

- **Type-check + unit tests (`rift check examples/gpt2`):** `17.9 ms` (`0` errors, `0` lints)
- **Weight load (`548 MB` `model.safetensors` F32 -> Rift `Array`s):** `~1.1 s`
- **Decode speed (GPT-2 124M, 12 layers, 50,257 vocab):** `~12–16 tok/s`

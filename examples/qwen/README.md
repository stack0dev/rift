# Qwen2.5-0.5B-Instruct Chatbot in Rift (RMSNorm + RoPE + GQA + SwiGLU + Apple Accelerate FFI)

A modern instruction-following LLM inference engine and multi-turn ChatML chatbot in Rift loading HuggingFace's official `Qwen/Qwen2.5-0.5B-Instruct` (`model.safetensors`, `BF16`, 494M params, 24 layers, 14/2 GQA heads, 151,936 vocab) directly—zero Python, zero PyTorch, zero weight conversion.

## Two backends, one codebase

1. **100% Pure Rift (default):** Zero FFI, zero C code—runs RMSNorm, RoPE, Grouped-Query Attention, KV cache, SwiGLU, and `array_matmul` natively on Rift's built-in `Array` kernels across macOS, Linux, and Windows.
2. **Apple Accelerate AMX / OpenBLAS (`--accel`):** Calls a 150-line optional C BLAS shim (`accel.c`) via Rift's `extern "C"` FFI (`effects { ffi }`), unlocking Apple Silicon AMX matrix throughput while Rift drives `.safetensors` parsing, BPE tokenization, ChatML formatting, sampling, and the interactive chat REPL.

## Quick start

### 1. Download official HuggingFace weights (once, ~988 MB)

```sh
mkdir -p /tmp/qwen-weights && cd /tmp/qwen-weights
curl -fsSLO https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct/resolve/main/model.safetensors
curl -fsSLO https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct/resolve/main/config.json
curl -fsSLO https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct/resolve/main/vocab.json
curl -fsSLO https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct/resolve/main/merges.txt
```

### 2. Optional: compile the Apple Accelerate / OpenBLAS shim

```sh
# macOS (Apple Silicon AMX via Accelerate.framework):
cc -O3 -shared -framework Accelerate examples/qwen/accel.c -o /tmp/qwen-weights/libqwen_accel.dylib

# Linux (OpenBLAS):
cc -O3 -shared -fPIC examples/qwen/accel.c -lopenblas -o /tmp/qwen-weights/libqwen_accel.so
```

### 3. Run

```sh
# Type-check all 3 modules and run inline BF16, BPE, RMSNorm, RoPE, and SiLU unit tests:
rift check examples/qwen

# Fast interactive chatbot with Apple Accelerate AMX (--accel):
DYLD_LIBRARY_PATH=/tmp/qwen-weights rift run examples/qwen -- /tmp/qwen-weights --accel

# One-shot question (--accel):
DYLD_LIBRARY_PATH=/tmp/qwen-weights rift run examples/qwen -- /tmp/qwen-weights --accel \
  --prompt "Explain why static effect systems help AI coding agents in 3 bullet points." \
  --tokens 120 --temp 0.6

# 100% pure Rift (zero FFI):
rift run examples/qwen -- /tmp/qwen-weights --prompt "What is 2 + 2?" --tokens 32 --greedy
```

## Measured performance (Apple Silicon Mac Studio, Qwen2.5-0.5B-Instruct, 494M params, 988 MB BF16)

| Backend | Weight load | Decode speed | Notes |
|---|---:|---:|---|
| 100% Pure Rift (`Array` `array_matmul`) | 3,972 ms | **3.1 tok/s** | Zero FFI, zero C, cross-platform |
| Rift + Apple Accelerate AMX (`--accel`) | **337 ms** | **45.7–46.9 tok/s** | 15× faster via Rift `extern "C"` FFI (`cblas_sgemv`) |

- **`rift check examples/qwen`:** `0` errors, `0` lints, `3/3` inline unit tests in `20.1 ms`.

# `rift-coder` — Local Coding Agent & RLVR Benchmark for Stack0 Rift

End-to-end training, evaluation, OpenCode harness integration, and local CLI for Stack0 Rift on Apple Silicon, supporting:

1. **Local Inkling 2 Mini (Ollama MLX) + OpenCode + `rift mcp` (Recommended, `95.8%` Pass@1+repair):** Pairs Thinking Machines Lab's 26.4B looped MoE (`inkling-2-mini:latest`, 1M context, Apache 2.0) with Rift's full language guide (`docs/guide.md` + `src/prelude.rift`) and live `rift mcp` compiler/prover tools.
2. **Custom Specialist Fine-Tuning (MLX LoRA SFT + Live-Verifier GRPO):** Fine-tunes **Qwen2.5-Coder-7B-Instruct-4bit** from `0.0%` baseline to `45.8%` Pass@1 on 24 strictly held-out Rift tasks using live `rift check` + `rift run` + `rift stops` rewards.
3. **Held-Out 24-Task Benchmark (`eval.py`):** Reproducible evaluation across MLX and Ollama models on `tasks_bank.py` (zero overlap with SFT or GRPO training tasks).
4. **Interactive CLI (`rift_coder.py`):** Local coding REPL and one-shot generator with automatic `rift check`, `rift fmt`, and adaptive compiler-guided self-repair.

## Measured Held-Out Benchmark (Apple M3 Ultra, 24 Strictly Held-Out Tasks)

All runs evaluated identically at `temp=0.0` on the same 24 strictly held-out `EVAL_TASKS` with a hack-proof pure staged verifier reward (`0.0` on any failed `rift check`; `0.40–1.00` for clean check, zero lints, functional test pass, and clean static prover).

| Model / Stage | `rift check` Pass | Zero-Lint Rate | **Pass@1 (Tests)** | **Pass@1 + 1-Turn Repair** | **Mean Reward** |
|---|---:|---:|---:|---:|---:|
| **Qwen2.5-Coder-7B-4bit** (prompted baseline) | `0 / 24` (`0.0%`) | `0 / 24` (`0.0%`) | `0 / 24` (`0.0%`) | `0 / 24` (`0.0%`) | `0.000` |
| **Qwen2.5-Coder-7B-4bit + Verified SFT** (`160` iters, `579` ex.) | `7 / 24` (`29.2%`) | `7 / 24` (`29.2%`) | `5 / 24` (`20.8%`) | `6 / 24` (`25.0%`) | `0.250` |
| **Qwen2.5-Coder-7B-4bit + SFT + Live GRPO** (`288` rollouts, `22` updates) | `12 / 24` (`50.0%`) | `12 / 24` (`50.0%`) | `11 / 24` (`45.8%`) | `11 / 24` (`45.8%`) | `0.475` |
| **Inkling 2 Mini** (Ollama MLX, short prompt) | `12 / 24` (`50.0%`) | `8 / 24` (`33.3%`) | `12 / 24` (`50.0%`) | `17 / 24` (`70.8%`) | `0.479` |
| **Inkling 2 Mini + Full Rift Guide & Prelude** (Ollama MLX, 131K ctx) | **`18 / 24` (`75.0%`)** | **`18 / 24` (`75.0%`)** | **`18 / 24` (`75.0%`)** | **`23 / 24` (`95.8%`)** | **`0.746`** |

Key takeaways:
- **Live-verifier GRPO more than doubled 7B Pass@1 (`20.8% -> 45.8%`)** with zero regressions on any SFT-passing task. Removing partial credit for `1..4` compiler errors and gating updates on `max(rewards) >= 0.40` completely eliminated `SYN001` reward hacking (KL stayed within `0.004–0.016`).
- **Rift's self-contained spec + live compiler feedback shines on long-context local models:** Loading `docs/guide.md` + `src/prelude.rift` (`~55K` tokens) into local `inkling-2-mini:latest` jumped zero-lint Pass@1 from `33.3% -> 75.0%` and Pass@1+repair from `70.8% -> 95.8%` (`23/24`) completely locally on a Mac Studio.

## Quick Start 1: OpenCode + Inkling 2 Mini + `rift mcp` (Recommended)

Requires [Ollama](https://ollama.com) with `inkling-2-mini:latest` and [OpenCode](https://opencode.ai):

```sh
# 1. Build the release Rift compiler (provides `rift mcp`)
cargo build --release

# 2. Launch OpenCode pre-wired to local Ollama Inkling 2 Mini and `rift mcp`
OPENCODE_DISABLE_CLAUDE_CODE=1 OPENCODE_CONFIG=tools/rift-coder/opencode.json opencode
```

Verify the MCP connection anytime with:
```sh
OPENCODE_CONFIG=tools/rift-coder/opencode.json opencode mcp list
```

> **Performance tips:**
> - `opencode.json` runs `rift mcp --compact .`, which sends Rift's `~2.5K`-token brief quick-reference at startup (instead of all `159 KB` of `docs/guide.md`) while keeping `rift_guide(section=...)` available on demand — keeping base context small and cold starts fast.
> - Set Ollama's **Context length** slider to **`128k`** in Ollama Settings so the prefix stays KV-cached across long multi-turn sessions.
> - `opencode.json` sets `"permission": { "skill": "deny" }` and the launch command sets `OPENCODE_DISABLE_CLAUDE_CODE=1` so global non-Rift skills don't add another `~70K` tokens to every turn.
> - For writing Rift apps (outside the compiler repo itself), run OpenCode inside your app folder so it doesn't also load this repo's `160 KB` compiler-internals `AGENTS.md`.

## Quick Start 2: Standalone `rift-coder` CLI

```sh
# Using local Inkling 2 Mini via Ollama MLX + full Rift guide in context (recommended)
python3 tools/rift-coder/rift_coder.py \
  --ollama-model inkling-2-mini:latest \
  --with-guide

# Or one-shot generation with automatic `rift check` + `rift fmt` + adaptive self-repair
python3 tools/rift-coder/rift_coder.py \
  --ollama-model inkling-2-mini:latest \
  --with-guide \
  --prompt 'Write a Rift module with binary search on a sorted List<I64> and inline example tests.'
```

## Files

- `opencode.json` — Drop-in OpenCode config wiring `ollama/inkling-2-mini:latest`, local `rift mcp .`, and `docs/guide.md` + `src/prelude.rift`.
- `verifier.py` — Live `rift check --json` + `rift run` + `rift stops` verifier and pure staged reward (`R in [0, 1]`).
- `tasks_bank.py` — 24 strictly held-out `EVAL_TASKS` + 48 disjoint `RLVR_TRAIN_TASKS`, each with typed Rift test harnesses.
- `build_dataset.py` — Builds ChatML SFT JSONL (`/tmp/rift-coder/data/{train,valid}.jsonl`) filtered by exact token count.
- `train_grpo.py` — Pure MLX positive-gated GRPO / RLVR trainer using the live `rift` binary as reward oracle.
- `eval.py` — Reproducible Pass@1 & Pass@1+repair evaluator for both MLX and Ollama models.
- `rift_coder.py` — Interactive & one-shot local `rift-coder` CLI (supports both Ollama and MLX adapters).

## Reproduce 7B MLX SFT + Live-Verifier GRPO

```sh
# 1. Build the release Rift compiler (used as live verifier)
cargo build --release

# 2. Build the verified SFT dataset
python tools/rift-coder/build_dataset.py --out-dir /tmp/rift-coder/data --max-tokens 1450

# 3. Baseline eval (untrained Qwen2.5-Coder-7B-Instruct-4bit)
python tools/rift-coder/eval.py --label baseline --repair 1 --out /tmp/rift-coder/eval_baseline.json

# 4. Stage 1: MLX LoRA SFT
python -m mlx_lm lora \
  --model mlx-community/Qwen2.5-Coder-7B-Instruct-4bit \
  --train --data /tmp/rift-coder/data \
  --fine-tune-type lora --optimizer adamw --mask-prompt \
  --num-layers 16 --batch-size 1 --grad-accumulation-steps 4 --grad-checkpoint \
  --iters 160 --val-batches 8 --learning-rate 6e-5 --max-seq-length 1536 \
  --adapter-path /tmp/rift-coder/adapters-sft --save-every 80 --steps-per-eval 40

# 5. Stage 2: Live-Verifier Positive-Gated GRPO / RLVR
python tools/rift-coder/train_grpo.py \
  --sft-adapter /tmp/rift-coder/adapters-sft \
  --out-adapter /tmp/rift-coder/adapters-grpo \
  --steps 48 --group-size 6 --max-tokens 448 --temp 0.8 \
  --lr 4e-6 --kl-beta 0.06 --min-pass-reward 0.40

# 6. Held-out 24-task evaluation (MLX or Ollama)
python tools/rift-coder/eval.py \
  --adapter-path /tmp/rift-coder/adapters-grpo \
  --label grpo --repair 1 --out /tmp/rift-coder/eval_grpo.json

python3 tools/rift-coder/eval.py \
  --ollama-model inkling-2-mini:latest --with-guide --num-ctx 131072 \
  --label inkling2-mini-guide --repair 1 --max-tokens 1536 \
  --out /tmp/rift-coder/eval_inkling2_mini_guide.json
```

"""Held-out 24-task Rift coding benchmark evaluator for rift-coder.

Measures Pass@1 (check pass, zero-lint rate, functional test pass, mean reward)
and optional compiler-guided self-repair (`--repair N`) on `EVAL_TASKS`.
Supports both local MLX (`mlx-lm`) checkpoints/adapters and local Ollama models
(e.g. `inkling-2-mini:latest`).
"""

from __future__ import annotations

import argparse
import json
import sys
import time
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tasks_bank import EVAL_TASKS
from verifier import REPO_ROOT, SYSTEM_PROMPT, verify_rift


def make_mlx_generator(model_name: str, adapter_path: str | None, max_tokens: int):
    from mlx_lm import generate, load
    from mlx_lm.sample_utils import make_sampler

    t0 = time.monotonic()
    print(f"Loading MLX {model_name} (adapter={adapter_path})...")
    model, tokenizer = load(model_name, adapter_path=adapter_path)
    tokenizer.add_eos_token("<|im_end|>")
    print(f"Loaded in {time.monotonic() - t0:.1f}s")
    sampler = make_sampler(temp=0.0)

    def _gen(messages: list[dict]) -> str:
        prompt = tokenizer.apply_chat_template(
            messages, tokenize=False, add_generation_prompt=True
        )
        return generate(
            model,
            tokenizer,
            prompt=prompt,
            max_tokens=max_tokens,
            sampler=sampler,
            verbose=False,
        )

    return _gen


def make_ollama_generator(
    ollama_model: str,
    *,
    base_url: str = "http://127.0.0.1:11434",
    max_tokens: int = 2048,
    num_ctx: int = 32768,
    think: bool = False,
):
    print(
        f"Using Ollama model {ollama_model} at {base_url} "
        f"(num_ctx={num_ctx}, max_tokens={max_tokens}, think={think})..."
    )

    def _gen(messages: list[dict]) -> str:
        payload = {
            "model": ollama_model,
            "messages": messages,
            "stream": False,
            "think": think,
            "options": {
                "temperature": 0.0,
                "num_predict": max_tokens,
                "num_ctx": num_ctx,
            },
        }
        req = urllib.request.Request(
            f"{base_url.rstrip('/')}/api/chat",
            data=json.dumps(payload).encode("utf-8"),
            headers={"Content-Type": "application/json"},
            method="POST",
        )
        with urllib.request.urlopen(req, timeout=300) as resp:
            data = json.loads(resp.read().decode("utf-8"))
        return str((data.get("message") or {}).get("content", ""))

    return _gen


def build_system_prompt(with_guide: bool) -> str:
    if not with_guide:
        return SYSTEM_PROMPT
    guide = (REPO_ROOT / "docs" / "guide.md").read_text(encoding="utf-8")
    prelude = (REPO_ROOT / "src" / "prelude.rift").read_text(encoding="utf-8")
    return (
        SYSTEM_PROMPT
        + "\n\n---\n# Complete Stack0 Rift Language Reference (`docs/guide.md`)\n\n"
        + guide
        + "\n\n---\n# Complete Stack0 Rift Prelude (`src/prelude.rift`)\n\n```rift\n"
        + prelude
        + "\n```\n"
    )


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--model",
        default="mlx-community/Qwen2.5-Coder-7B-Instruct-4bit",
    )
    parser.add_argument("--adapter-path", default=None)
    parser.add_argument("--ollama-model", default=None, help="Evaluate an Ollama model instead of MLX")
    parser.add_argument("--ollama-url", default="http://127.0.0.1:11434")
    parser.add_argument("--num-ctx", type=int, default=65536, help="Context length for Ollama")
    parser.add_argument("--think", action="store_true", help="Enable thinking mode in Ollama")
    parser.add_argument(
        "--with-guide",
        action="store_true",
        help="Include full docs/guide.md and src/prelude.rift in system prompt",
    )
    parser.add_argument("--label", default="model")
    parser.add_argument("--repair", type=int, default=0, help="Max compiler self-repair turns")
    parser.add_argument("--max-tokens", type=int, default=768)
    parser.add_argument("--out", type=Path, default=None)
    args = parser.parse_args()

    sys_prompt = build_system_prompt(args.with_guide)
    if args.ollama_model:
        chat_generate = make_ollama_generator(
            args.ollama_model,
            base_url=args.ollama_url,
            max_tokens=args.max_tokens,
            num_ctx=args.num_ctx,
            think=args.think,
        )
        model_id = f"ollama:{args.ollama_model}"
    else:
        chat_generate = make_mlx_generator(args.model, args.adapter_path, args.max_tokens)
        model_id = args.model

    results = []
    n_check = 0
    n_zero_lint = 0
    n_pass = 0
    n_pass_repair = 0
    total_reward = 0.0
    total_reward_repair = 0.0

    t_eval = time.monotonic()
    for idx, task in enumerate(EVAL_TASKS, 1):
        messages = [
            {"role": "system", "content": sys_prompt},
            {"role": "user", "content": task.prompt},
        ]
        raw = chat_generate(messages)
        vr = verify_rift(raw, module_name=task.module_name, harness_code=task.harness)

        if vr.check_ok:
            n_check += 1
            if vr.num_lints == 0:
                n_zero_lint += 1
        if vr.run_ok:
            n_pass += 1
        total_reward += vr.reward

        # Optional compiler-guided self-repair turns
        vr_final = vr
        repair_turns = 0
        if args.repair > 0 and not vr.run_ok:
            conv = list(messages)
            conv.append({"role": "assistant", "content": raw})
            cur = vr
            for _ in range(args.repair):
                repair_turns += 1
                feedback = cur.diagnostics_text or f"Output was `{cur.run_stdout}` instead of `PASS`."
                conv.append(
                    {
                        "role": "user",
                        "content": (
                            "Your Rift code failed verification:\n"
                            f"```\n{feedback}\n```\n"
                            "Fix all issues and return the complete corrected `module solution` inside a ```rift block."
                        ),
                    }
                )
                fixed_raw = chat_generate(conv)
                conv.append({"role": "assistant", "content": fixed_raw})
                cur = verify_rift(fixed_raw, module_name=task.module_name, harness_code=task.harness)
                vr_final = cur
                if cur.run_ok:
                    break

        if vr_final.run_ok:
            n_pass_repair += 1
        total_reward_repair += vr_final.reward

        status = "PASS" if vr.run_ok else ("CHK " if vr.check_ok else "ERR ")
        rep_note = f" -> {'PASS' if vr_final.run_ok else 'FAIL'} (r={repair_turns})" if repair_turns else ""
        print(
            f"[{idx:02d}/{len(EVAL_TASKS)}] {status} {task.id:<26} "
            f"err={vr.num_errors} lint={vr.num_lints} R={vr.reward:.2f}{rep_note}",
            flush=True,
        )
        results.append(
            {
                "id": task.id,
                "category": task.category,
                "check_ok": vr.check_ok,
                "num_errors": vr.num_errors,
                "num_lints": vr.num_lints,
                "run_ok": bool(vr.run_ok),
                "reward": vr.reward,
                "repair_run_ok": bool(vr_final.run_ok),
                "repair_reward": vr_final.reward,
                "diagnostics": vr.diagnostics_text[:400],
            }
        )

    n = len(EVAL_TASKS)
    summary = {
        "label": args.label,
        "model": model_id,
        "adapter_path": args.adapter_path,
        "with_guide": args.with_guide,
        "tasks": n,
        "check_pass": n_check,
        "check_pass_pct": round(100.0 * n_check / n, 1),
        "zero_lint": n_zero_lint,
        "zero_lint_pct": round(100.0 * n_zero_lint / n, 1),
        "test_pass_at_1": n_pass,
        "test_pass_at_1_pct": round(100.0 * n_pass / n, 1),
        "mean_reward": round(total_reward / n, 4),
        "repair_turns": args.repair,
        "test_pass_with_repair": n_pass_repair,
        "test_pass_with_repair_pct": round(100.0 * n_pass_repair / n, 1),
        "mean_reward_with_repair": round(total_reward_repair / n, 4),
        "elapsed_s": round(time.monotonic() - t_eval, 1),
        "results": results,
    }
    print("\n=== SUMMARY ===")
    print(
        f"{args.label}: check={n_check}/{n} ({summary['check_pass_pct']}%), "
        f"zero_lint={n_zero_lint}/{n} ({summary['zero_lint_pct']}%), "
        f"pass@1={n_pass}/{n} ({summary['test_pass_at_1_pct']}%), "
        f"mean_R={summary['mean_reward']:.3f}"
        + (
            f", pass@1+repair={n_pass_repair}/{n} ({summary['test_pass_with_repair_pct']}%)"
            if args.repair > 0
            else ""
        )
        + f" in {summary['elapsed_s']}s"
    )
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(summary, indent=2), encoding="utf-8")


if __name__ == "__main__":
    main()

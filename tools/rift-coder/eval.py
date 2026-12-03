"""Held-out 24-task Rift coding benchmark evaluator for rift-coder.

Measures Pass@1 (check pass, zero-lint rate, functional test pass, mean reward)
and optional 1-turn compiler-guided self-repair (`--repair 1`) on `EVAL_TASKS`.
"""

from __future__ import annotations

import argparse
import json
import sys
import time
from pathlib import Path

from mlx_lm import generate, load
from mlx_lm.sample_utils import make_sampler

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tasks_bank import EVAL_TASKS
from verifier import SYSTEM_PROMPT, verify_rift


def chat_generate(model, tokenizer, messages: list[dict], max_tokens: int = 768) -> str:
    prompt = tokenizer.apply_chat_template(
        messages, tokenize=False, add_generation_prompt=True
    )
    sampler = make_sampler(temp=0.0)
    return generate(
        model,
        tokenizer,
        prompt=prompt,
        max_tokens=max_tokens,
        sampler=sampler,
        verbose=False,
    )


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--model",
        default="mlx-community/Qwen2.5-Coder-7B-Instruct-4bit",
    )
    parser.add_argument("--adapter-path", default=None)
    parser.add_argument("--label", default="model")
    parser.add_argument("--repair", type=int, default=0, help="Max compiler self-repair turns")
    parser.add_argument("--max-tokens", type=int, default=768)
    parser.add_argument("--out", type=Path, default=None)
    args = parser.parse_args()

    t0 = time.monotonic()
    print(f"Loading {args.model} (adapter={args.adapter_path})...")
    model, tokenizer = load(args.model, adapter_path=args.adapter_path)
    tokenizer.add_eos_token("<|im_end|>")
    print(f"Loaded in {time.monotonic() - t0:.1f}s")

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
            {"role": "system", "content": SYSTEM_PROMPT},
            {"role": "user", "content": task.prompt},
        ]
        raw = chat_generate(model, tokenizer, messages, max_tokens=args.max_tokens)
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
                fixed_raw = chat_generate(model, tokenizer, conv, max_tokens=args.max_tokens)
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
            f"err={vr.num_errors} lint={vr.num_lints} R={vr.reward:.2f}{rep_note}"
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
        "model": args.model,
        "adapter_path": args.adapter_path,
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

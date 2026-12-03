"""Interactive and one-shot rift-coder CLI with automatic `rift check`, `rift fmt`,
and compiler-guided self-repair.

Usage:
  python tools/rift-coder/rift_coder.py --adapter /tmp/rift-coder/adapters-grpo
  python tools/rift-coder/rift_coder.py --adapter /tmp/rift-coder/adapters-grpo \
      --prompt "Write a Rift module with binary search and example tests."
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

from mlx_lm import generate, load
from mlx_lm.sample_utils import make_sampler

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verifier import SYSTEM_PROMPT, format_rift, verify_rift


def solve_with_repair(
    model,
    tokenizer,
    user_prompt: str,
    *,
    max_tokens: int = 1024,
    temp: float = 0.0,
    max_repairs: int = 2,
    auto_format: bool = True,
) -> tuple[str, bool, str]:
    messages = [
        {"role": "system", "content": SYSTEM_PROMPT},
        {"role": "user", "content": user_prompt},
    ]
    sampler = make_sampler(temp=temp)

    for attempt in range(max_repairs + 1):
        prompt = tokenizer.apply_chat_template(
            messages, tokenize=False, add_generation_prompt=True
        )
        raw = generate(
            model,
            tokenizer,
            prompt=prompt,
            max_tokens=max_tokens,
            sampler=sampler,
            verbose=False,
        )
        vr = verify_rift(raw)
        if vr.check_ok and vr.num_lints == 0:
            code = format_rift(vr.extracted_code) if auto_format else vr.extracted_code
            meta = (
                f"[verified: 0 errors, 0 lints, stops: {vr.stops_proved} proved / "
                f"{vr.stops_open} open / {vr.stops_fail} fail, attempt {attempt + 1}]"
            )
            return code, True, meta

        if attempt == max_repairs:
            code = format_rift(vr.extracted_code) if (auto_format and vr.check_ok) else vr.extracted_code
            meta = (
                f"[after {attempt + 1} attempts: {vr.num_errors} error(s), "
                f"{vr.num_lints} lint(s)]\n{vr.diagnostics_text}"
            )
            return code, vr.check_ok, meta

        messages.append({"role": "assistant", "content": raw})
        messages.append(
            {
                "role": "user",
                "content": (
                    "Your Rift code produced these `rift check` diagnostics:\n"
                    f"```\n{vr.diagnostics_text}\n```\n"
                    "Fix every error and lint and return the complete corrected Rift module inside a ```rift block."
                ),
            }
        )

    return "", False, "no attempts run"


def main() -> None:
    parser = argparse.ArgumentParser(description="rift-coder: local Rift coding model + live verifier")
    parser.add_argument("--model", default="mlx-community/Qwen2.5-Coder-7B-Instruct-4bit")
    parser.add_argument("--adapter", default="/tmp/rift-coder/adapters-grpo")
    parser.add_argument("--prompt", default=None, help="One-shot coding prompt")
    parser.add_argument("--out", type=Path, default=None, help="Write verified Rift code to file")
    parser.add_argument("--max-tokens", type=int, default=1024)
    parser.add_argument("--temp", type=float, default=0.0)
    parser.add_argument("--repairs", type=int, default=2, help="Automatic compiler self-repair turns")
    args = parser.parse_args()

    adapter_path = args.adapter if args.adapter and Path(args.adapter).exists() else None
    print(f"Loading {args.model} (adapter={adapter_path})...", file=sys.stderr)
    model, tokenizer = load(args.model, adapter_path=adapter_path)
    tokenizer.add_eos_token("<|im_end|>")

    if args.prompt:
        code, ok, meta = solve_with_repair(
            model,
            tokenizer,
            args.prompt,
            max_tokens=args.max_tokens,
            temp=args.temp,
            max_repairs=args.repairs,
        )
        print(code)
        print(meta, file=sys.stderr)
        if args.out:
            args.out.write_text(code, encoding="utf-8")
        sys.exit(0 if ok else 1)

    print("rift-coder ready (auto `rift check` + `rift fmt` + self-repair). Type a prompt or /quit.", file=sys.stderr)
    while True:
        try:
            line = input("\nrift-coder> ").strip()
        except EOFError:
            break
        if not line or line in {"/quit", "/exit"}:
            break
        code, _ok, meta = solve_with_repair(
            model,
            tokenizer,
            line,
            max_tokens=args.max_tokens,
            temp=args.temp,
            max_repairs=args.repairs,
        )
        print("\n```rift\n" + code.rstrip() + "\n```")
        print(meta, file=sys.stderr)


if __name__ == "__main__":
    main()

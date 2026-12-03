"""Interactive and one-shot rift-coder CLI with automatic `rift check`, `rift fmt`,
and adaptive compiler-guided self-repair.

Supports both:
  1. Local Ollama models (recommended: `inkling-2-mini:latest` with `--with-guide`)
  2. Local MLX (`mlx-lm`) base models + LoRA/GRPO adapters

Usage:
  # Local Inkling 2 Mini via Ollama MLX + full Rift language guide in context
  python3 tools/rift-coder/rift_coder.py --ollama-model inkling-2-mini:latest --with-guide

  # Local Qwen2.5-Coder-7B MLX + trained GRPO LoRA adapter
  python tools/rift-coder/rift_coder.py --adapter /tmp/rift-coder/adapters-grpo
"""

from __future__ import annotations

import argparse
import json
import sys
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verifier import REPO_ROOT, SYSTEM_PROMPT, format_rift, verify_rift

DEFAULT_MODEL = "mlx-community/Qwen2.5-Coder-7B-Instruct-4bit"
DEFAULT_ADAPTER = "/tmp/rift-coder/adapters-grpo"
REPAIR_TEMPS = [0.35, 0.55, 0.75, 0.85]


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


def _repair_hints(diagnostics: str) -> str:
    """Returns concise, rule-specific Rift hints matched to `rift check` diagnostics."""
    hints: list[str] = []
    if "EFF001" in diagnostics:
        hints.append(
            "- Declare required effects on the line immediately after `-> ReturnType` and before `{`, e.g. `function main() -> Unit\\neffects { io }\\n{`."
        )
    if "found `example`" in diagnostics:
        hints.append(
            "- Place every `example <expr>` line in the function signature BEFORE `{`, never after `}`."
        )
    if "TYP003" in diagnostics:
        hints.append(
            "- Supply explicit type arguments on generic builtins: `list_length<T>(xs)`, `list_push<T>(xs, v)`, `list_set<T>(xs, i, v)`, `map_empty<K, V>()`, `map_get<K, V>(m, k)`, `map_set<K, V>(m, k, v)`."
        )
    if "TYP009" in diagnostics:
        hints.append("- Reassigned variables must be declared with `var`, not `const`.")
    if "TYP011" in diagnostics:
        hints.append(
            "- Persistent collection updates return a new value; assign them back (e.g. `xs = list_push<T>(xs, v)` or `m = map_set<K, V>(m, k, v)`)."
        )
    if "NAM006" in diagnostics:
        hints.append(
            "- Local bindings and `match` arm variables cannot shadow an existing parameter or local in the same function; pick a distinct name."
        )
    if "TYP001" in diagnostics and ("Option<" in diagnostics or "Result<" in diagnostics):
        hints.append(
            "- `Option<T>` uses `Some(v)` / `None` (never `Ok`/`Err`); `Result<T, E>` uses `Ok(v)` / `Err(e)`."
        )
    if "TYP008" in diagnostics and "Text" in diagnostics:
        hints.append(
            "- `Text` cannot be indexed with `s[i]`; use `text_chars(s)`, `text_slice(s, start, end)`, and `text_length(s)`."
        )
    if not hints:
        return ""
    return "\nTargeted Rift hints:\n" + "\n".join(hints) + "\n"


def make_mlx_caller(model_name: str, adapter_path: str | None, max_tokens: int):
    from mlx_lm import generate, load
    from mlx_lm.sample_utils import make_sampler

    print(f"Loading MLX {model_name} (adapter={adapter_path})...", file=sys.stderr)
    model, tokenizer = load(model_name, adapter_path=adapter_path)
    tokenizer.add_eos_token("<|im_end|>")

    def _call(messages: list[dict], temp: float) -> str:
        prompt = tokenizer.apply_chat_template(
            messages, tokenize=False, add_generation_prompt=True
        )
        sampler = make_sampler(temp=temp, top_p=0.95)
        return generate(
            model,
            tokenizer,
            prompt=prompt,
            max_tokens=max_tokens,
            sampler=sampler,
            verbose=False,
        )

    return _call


def make_ollama_caller(
    ollama_model: str,
    *,
    base_url: str = "http://127.0.0.1:11434",
    max_tokens: int = 2048,
    num_ctx: int = 131072,
    think: bool = False,
):
    print(
        f"Using Ollama {ollama_model} at {base_url} (num_ctx={num_ctx}, think={think})...",
        file=sys.stderr,
    )

    def _call(messages: list[dict], temp: float) -> str:
        payload = {
            "model": ollama_model,
            "messages": messages,
            "stream": False,
            "think": think,
            "options": {
                "temperature": temp,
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

    return _call


def solve_with_repair(
    chat_call,
    sys_prompt: str,
    user_prompt: str,
    *,
    temp: float = 0.0,
    max_repairs: int = 4,
    auto_format: bool = True,
) -> tuple[str, bool, str]:
    messages = [
        {"role": "system", "content": sys_prompt},
        {"role": "user", "content": user_prompt},
    ]

    best_code = ""
    best_vr = None

    for attempt in range(max_repairs + 1):
        if attempt == 0:
            cur_temp = temp
        else:
            # Bump temperature on repair retries so greedy decoding never loops on the same error
            cur_temp = max(temp, REPAIR_TEMPS[min(attempt - 1, len(REPAIR_TEMPS) - 1)])

        raw = chat_call(messages, cur_temp)
        vr = verify_rift(raw)
        if best_vr is None or (vr.check_ok and not best_vr.check_ok) or (
            vr.check_ok == best_vr.check_ok and vr.num_errors < best_vr.num_errors
        ):
            best_vr = vr
            best_code = vr.extracted_code

        if vr.check_ok and vr.num_lints == 0:
            code = format_rift(vr.extracted_code) if auto_format else vr.extracted_code
            meta = (
                f"[verified: 0 errors, 0 lints, stops: {vr.stops_proved} proved / "
                f"{vr.stops_open} open / {vr.stops_fail} fail, attempt {attempt + 1}]"
            )
            return code, True, meta

        if attempt == max_repairs:
            assert best_vr is not None
            code = format_rift(best_code) if (auto_format and best_vr.check_ok) else best_code
            meta = (
                f"[after {attempt + 1} attempts: {best_vr.num_errors} error(s), "
                f"{best_vr.num_lints} lint(s)]\n{best_vr.diagnostics_text}"
            )
            return code, best_vr.check_ok, meta

        hint_block = _repair_hints(vr.diagnostics_text)
        messages = [
            {"role": "system", "content": sys_prompt},
            {"role": "user", "content": user_prompt},
            {"role": "assistant", "content": f"```rift\n{vr.extracted_code.strip()}\n```"},
            {
                "role": "user",
                "content": (
                    "Your Rift code failed `rift check` with these diagnostics:\n"
                    f"```\n{vr.diagnostics_text}\n```\n"
                    f"{hint_block}"
                    "Fix EVERY error and lint and return the complete corrected Rift module inside a ```rift block."
                ),
            },
        ]

    return "", False, "no attempts run"


def main() -> None:
    parser = argparse.ArgumentParser(description="rift-coder: local Rift coding model + live verifier")
    parser.add_argument("--model", default=DEFAULT_MODEL)
    parser.add_argument("--adapter", default=DEFAULT_ADAPTER)
    parser.add_argument("--ollama-model", default=None, help="Use a local Ollama model (e.g. inkling-2-mini:latest)")
    parser.add_argument("--ollama-url", default="http://127.0.0.1:11434")
    parser.add_argument("--num-ctx", type=int, default=131072)
    parser.add_argument("--think", action="store_true")
    parser.add_argument(
        "--with-guide",
        action="store_true",
        help="Include full docs/guide.md + src/prelude.rift in context (great with 1M-context models)",
    )
    parser.add_argument("--prompt", default=None, help="One-shot coding prompt")
    parser.add_argument("--out", type=Path, default=None, help="Write verified Rift code to file")
    parser.add_argument("--max-tokens", type=int, default=1536)
    parser.add_argument("--temp", type=float, default=0.0)
    parser.add_argument("--repairs", type=int, default=4, help="Automatic compiler self-repair turns")
    args = parser.parse_args()

    sys_prompt = build_system_prompt(args.with_guide)
    if args.ollama_model:
        chat_call = make_ollama_caller(
            args.ollama_model,
            base_url=args.ollama_url,
            max_tokens=args.max_tokens,
            num_ctx=args.num_ctx,
            think=args.think,
        )
    else:
        adapter_path = args.adapter if args.adapter and Path(args.adapter).exists() else None
        chat_call = make_mlx_caller(args.model, adapter_path, args.max_tokens)

    if args.prompt:
        code, ok, meta = solve_with_repair(
            chat_call,
            sys_prompt,
            args.prompt,
            temp=args.temp,
            max_repairs=args.repairs,
        )
        print(code)
        print(meta, file=sys.stderr)
        if args.out:
            args.out.write_text(code, encoding="utf-8")
        sys.exit(0 if ok else 1)

    print("rift-coder ready (auto `rift check` + `rift fmt` + adaptive self-repair). Type a prompt or /quit.", file=sys.stderr)
    while True:
        try:
            line = input("\nrift-coder> ").strip()
        except EOFError:
            break
        if not line or line in {"/quit", "/exit"}:
            break
        code, _ok, meta = solve_with_repair(
            chat_call,
            sys_prompt,
            line,
            temp=args.temp,
            max_repairs=args.repairs,
        )
        print("\n```rift\n" + code.rstrip() + "\n```")
        print(meta, file=sys.stderr)


if __name__ == "__main__":
    main()

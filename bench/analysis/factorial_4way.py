#!/usr/bin/env python3
"""2x2 Factorial Statistical Analyzer for 4-Way Agent Benchmarks.

Decomposes paired agent benchmark runs across the 4 controlled arms:
  - ts       : TypeScript + standard CLI tools
  - ts-mcp   : TypeScript + structured editing & diagnostics MCP (`ts_mcp.py`)
  - rift     : Rift + standard CLI tools
  - rift-mcp : Rift + full `rift mcp`

Computes:
  1. Per-arm pass rates with Wilson 95% confidence intervals, median wall time,
     mean output tokens per success, mean turns per success, and throughput
     (correct tasks / hour).
  2. Paired exact two-sided McNemar p-values and paired bootstrap 95% CIs for:
     - Language effect (standard CLI)  : rift - ts
     - Language effect (structured MCP): rift-mcp - ts-mcp
     - Tooling effect (TypeScript)     : ts-mcp - ts
     - Tooling effect (Rift)           : rift-mcp - rift
     - Interaction (Diff-in-Diff)      : (rift-mcp - rift) - (ts-mcp - ts)
"""

import argparse
import csv
import math
from pathlib import Path
import random
import statistics


ARMS = ("ts", "ts-mcp", "py", "rift", "rift-mcp")


def wilson_ci(successes: int, total: int, z: float = 1.959963984540054) -> tuple[float, float]:
    if total <= 0:
        return (0.0, 0.0)
    p = successes / total
    denom = 1.0 + (z * z) / total
    center = (p + (z * z) / (2.0 * total)) / denom
    margin = (z * math.sqrt((p * (1.0 - p) + (z * z) / (4.0 * total)) / total)) / denom
    return (max(0.0, center - margin), min(1.0, center + margin))


def mcnemar_exact_p(n_a_only: int, n_b_only: int) -> float:
    """Two-sided exact binomial McNemar p-value on discordant pairs (overflow-safe)."""
    n = n_a_only + n_b_only
    if n == 0:
        return 1.0
    k = min(n_a_only, n_b_only)
    if k * 2 == n:
        return 1.0
    # Use integer ratio via bit_length scaling so n >= 1024 never overflows float.
    num = sum(math.comb(n, i) for i in range(0, k + 1))
    shift = max(0, n - 900)
    tail = (num >> shift) / float(1 << (n - shift))
    return min(1.0, 2.0 * tail)


def paired_bootstrap_ci(
    deltas: list[float], n_boot: int = 4000, seed: int = 2026
) -> tuple[float, float]:
    if not deltas:
        return (0.0, 0.0)
    rng = random.Random(seed)
    n = len(deltas)
    means = sorted(
        sum(deltas[rng.randrange(n)] for _ in range(n)) / n for _ in range(n_boot)
    )
    lo = means[int(0.025 * n_boot)]
    hi = means[min(n_boot - 1, int(0.975 * n_boot))]
    return (lo, hi)


def parse_bool(val: object) -> bool:
    return str(val).strip().lower() in ("true", "1", "yes")


def load_rows(paths: list[Path]) -> list[dict]:
    rows: list[dict] = []
    seen: set[tuple[int, str, str, int, str]] = set()
    for src_idx, p in enumerate(paths):
        with p.open("r", encoding="utf-8", newline="") as f:
            for row in csv.DictReader(f):
                rec = {
                    "source": src_idx,
                    "model": row["model"],
                    "task": row["task"],
                    "run": int(row["run"]),
                    "arm": row["arm"],
                    "pass": parse_bool(row["pass"]),
                    "timed_out": parse_bool(row.get("timed_out", "false")),
                    "turns": int(float(row.get("turns", 0) or 0)),
                    "tokens_in": int(float(row.get("tokens_in", 0) or 0)),
                    "tokens_out": int(float(row.get("tokens_out", 0) or 0)),
                    "seconds": float(row.get("seconds", 0.0) or 0.0),
                }
                identity = (src_idx, rec["model"], rec["task"], rec["run"], rec["arm"])
                if identity in seen:
                    raise ValueError(f"Duplicate observation {identity[1:]} in {p}")
                seen.add(identity)
                rows.append(rec)
    return rows


def summarize_arm(rows: list[dict], arm: str) -> dict:
    sub = [r for r in rows if r["arm"] == arm]
    n = len(sub)
    passed = [r for r in sub if r["pass"]]
    k = len(passed)
    lo, hi = wilson_ci(k, n)
    total_sec = sum(r["seconds"] for r in sub)
    med_sec = statistics.median([r["seconds"] for r in sub]) if sub else 0.0
    tok_per_ok = (sum(r["tokens_out"] for r in sub) / k) if k > 0 else float("inf")
    turns_ok = (sum(r["turns"] for r in passed) / k) if k > 0 else 0.0
    tasks_per_hr = (k / (total_sec / 3600.0)) if total_sec > 0 else 0.0
    return {
        "arm": arm,
        "n": n,
        "pass": k,
        "rate": (k / n) if n else 0.0,
        "ci_lo": lo,
        "ci_hi": hi,
        "median_s": med_sec,
        "tok_out_per_success": tok_per_ok,
        "mean_turns_success": turns_ok,
        "tasks_per_hr": tasks_per_hr,
    }


def _pair_key(r: dict) -> tuple[int, str, str, int]:
    return (int(r.get("source", 0)), r["model"], r["task"], r["run"])


def paired_contrast(rows: list[dict], arm_a: str, arm_b: str, label: str) -> dict:
    """Computes paired `arm_a - arm_b` over matched `(source, model, task, run)` keys."""
    by_key_a: dict[tuple[int, str, str, int], dict] = {}
    by_key_b: dict[tuple[int, str, str, int], dict] = {}
    for r in rows:
        k = _pair_key(r)
        if r["arm"] == arm_a:
            if k in by_key_a:
                raise ValueError(f"Duplicate observation for arm `{arm_a}` at {k}")
            by_key_a[k] = r
        elif r["arm"] == arm_b:
            if k in by_key_b:
                raise ValueError(f"Duplicate observation for arm `{arm_b}` at {k}")
            by_key_b[k] = r
    keys = sorted(set(by_key_a) & set(by_key_b))
    a_only = 0
    b_only = 0
    pass_deltas: list[float] = []
    sec_deltas: list[float] = []
    for key in keys:
        ra = by_key_a[key]
        rb = by_key_b[key]
        pa = 1.0 if ra["pass"] else 0.0
        pb = 1.0 if rb["pass"] else 0.0
        pass_deltas.append(pa - pb)
        sec_deltas.append(ra["seconds"] - rb["seconds"])
        if ra["pass"] and not rb["pass"]:
            a_only += 1
        elif rb["pass"] and not ra["pass"]:
            b_only += 1
    if not keys:
        return {
            "label": label,
            "contrast": f"{arm_a} - {arm_b}",
            "pairs": 0,
            "a_only": 0,
            "b_only": 0,
            "delta_pp": None,
            "ci_lo_pp": None,
            "ci_hi_pp": None,
            "p_mcnemar": None,
            "mean_sec_delta": None,
        }
    mean_delta = sum(pass_deltas) / len(pass_deltas)
    ci_lo, ci_hi = paired_bootstrap_ci(pass_deltas)
    return {
        "label": label,
        "contrast": f"{arm_a} - {arm_b}",
        "pairs": len(keys),
        "a_only": a_only,
        "b_only": b_only,
        "delta_pp": mean_delta * 100.0,
        "ci_lo_pp": ci_lo * 100.0,
        "ci_hi_pp": ci_hi * 100.0,
        "p_mcnemar": mcnemar_exact_p(a_only, b_only),
        "mean_sec_delta": sum(sec_deltas) / len(sec_deltas),
    }


def interaction_did(rows: list[dict]) -> dict:
    """Computes paired Diff-in-Diff `(rift-mcp - rift) - (ts-mcp - ts)`."""
    by_arm: dict[str, dict[tuple[int, str, str, int], dict]] = {arm: {} for arm in ARMS}
    for r in rows:
        arm = r["arm"]
        if arm in by_arm:
            k = _pair_key(r)
            if k in by_arm[arm]:
                raise ValueError(f"Duplicate observation for arm `{arm}` at {k}")
            by_arm[arm][k] = r
    keys = sorted(set(by_arm["ts"]) & set(by_arm["ts-mcp"]) & set(by_arm["rift"]) & set(by_arm["rift-mcp"]))
    if not keys:
        return {"quads": 0, "did_pp": None, "ci_lo_pp": None, "ci_hi_pp": None}
    dids = [
        ((1.0 if by_arm["rift-mcp"][k]["pass"] else 0.0) - (1.0 if by_arm["rift"][k]["pass"] else 0.0))
        - ((1.0 if by_arm["ts-mcp"][k]["pass"] else 0.0) - (1.0 if by_arm["ts"][k]["pass"] else 0.0))
        for k in keys
    ]
    mean_did = sum(dids) / len(dids)
    lo, hi = paired_bootstrap_ci(dids)
    return {
        "quads": len(keys),
        "did_pp": mean_did * 100.0,
        "ci_lo_pp": lo * 100.0,
        "ci_hi_pp": hi * 100.0,
    }


def format_markdown(rows: list[dict]) -> str:
    models = sorted({r["model"] for r in rows})
    tasks = sorted({r["task"] for r in rows})
    lines = [
        "# 4-Way Agent Benchmark Report (2x2 Factorial: Language x Tooling)",
        "",
        f"- **Models**: {', '.join(models) if models else 'none'} ({len(models)})",
        f"- **Tasks**: {len(tasks)}",
        f"- **Total measured trials**: {len(rows)}",
        "",
        "## Per-Arm Summary",
        "",
        "| Arm | Pass | Pass Rate (95% Wilson CI) | Median Time | Out Tokens / Success | Correct Tasks / Hr |",
        "|---|---:|---:|---:|---:|---:|",
    ]
    for arm in ARMS:
        s = summarize_arm(rows, arm)
        if s["n"] == 0:
            continue
        tok_s = f"{s['tok_out_per_success']:,.0f}" if math.isfinite(s["tok_out_per_success"]) else "n/a"
        lines.append(
            f"| `{arm}` | {s['pass']}/{s['n']} | {s['rate']*100:.1f}% ({s['ci_lo']*100:.1f}–{s['ci_hi']*100:.1f}%) "
            f"| {s['median_s']:.1f}s | {tok_s} | {s['tasks_per_hr']:.1f} |"
        )

    contrasts = [
        paired_contrast(rows, "rift", "ts", "Pure Language Effect (Standard CLI)"),
        paired_contrast(rows, "rift-mcp", "ts-mcp", "Pure Language Effect (Structured MCP)"),
        paired_contrast(rows, "ts-mcp", "ts", "Pure Tooling Effect (TypeScript)"),
        paired_contrast(rows, "rift-mcp", "rift", "Pure Tooling Effect (Rift)"),
    ]
    if any(r["arm"] == "py" for r in rows):
        contrasts.extend(
            [
                paired_contrast(rows, "rift", "py", "Language Effect vs Typed Python (CLI)"),
                paired_contrast(rows, "rift-mcp", "py", "Rift MCP vs Typed Python (CLI)"),
                paired_contrast(rows, "ts", "py", "TypeScript vs Typed Python (CLI)"),
            ]
        )
    lines += [
        "",
        "## 2x2 Factorial Effect Decomposition (Paired)",
        "",
        "| Effect | Contrast | Pairs | Discordant (+ / -) | Delta (95% Boot CI) | Exact McNemar p | Mean Time Delta |",
        "|---|---|---:|---:|---:|---:|---:|",
    ]
    for c in contrasts:
        if c["pairs"] == 0:
            lines.append(f"| {c['label']} | `{c['contrast']}` | 0 | 0 / 0 | n/a | n/a | n/a |")
            continue
        lines.append(
            f"| {c['label']} | `{c['contrast']}` | {c['pairs']} | {c['a_only']} / {c['b_only']} "
            f"| {c['delta_pp']:+.1f} pp ({c['ci_lo_pp']:+.1f}, {c['ci_hi_pp']:+.1f}) | {c['p_mcnemar']:.4f} "
            f"| {c['mean_sec_delta']:+.1f}s |"
        )

    did = interaction_did(rows)
    if did["quads"] == 0:
        lines += [
            "",
            "**Language x Tooling Interaction (Diff-in-Diff, n=0 complete quads):** n/a.",
            "",
        ]
    else:
        lines += [
            "",
            f"**Language x Tooling Interaction (Diff-in-Diff, n={did['quads']} complete quads):** "
            f"`{did['did_pp']:+.1f} pp` (95% bootstrap CI `{did['ci_lo_pp']:+.1f}` to `{did['ci_hi_pp']:+.1f} pp`).",
            "",
        ]
    return "\n".join(lines)


def self_test() -> None:
    assert abs(mcnemar_exact_p(8, 0) - (2.0 / 256.0)) < 1e-12
    assert abs(mcnemar_exact_p(0, 0) - 1.0) < 1e-12
    assert abs(mcnemar_exact_p(512, 512) - 1.0) < 1e-12
    assert mcnemar_exact_p(600, 500) < 0.01
    lo, hi = wilson_ci(9, 10)
    assert 0.55 < lo < 0.9 < hi < 1.0
    empty_md = format_markdown([])
    assert "n/a" in empty_md
    sample = []
    for i in range(1, 11):
        sample.append({"model": "m", "task": f"t{i}", "run": 1, "arm": "ts", "pass": i <= 5, "timed_out": False, "turns": 8, "tokens_in": 1000, "tokens_out": 800, "seconds": 20.0})
        sample.append({"model": "m", "task": f"t{i}", "run": 1, "arm": "ts-mcp", "pass": i <= 6, "timed_out": False, "turns": 7, "tokens_in": 1000, "tokens_out": 700, "seconds": 18.0})
        sample.append({"model": "m", "task": f"t{i}", "run": 1, "arm": "rift", "pass": i <= 7, "timed_out": False, "turns": 6, "tokens_in": 900, "tokens_out": 600, "seconds": 14.0})
        sample.append({"model": "m", "task": f"t{i}", "run": 1, "arm": "rift-mcp", "pass": i <= 9, "timed_out": False, "turns": 5, "tokens_in": 900, "tokens_out": 500, "seconds": 11.0})
    c_lang_cli = paired_contrast(sample, "rift", "ts", "lang_cli")
    assert abs(c_lang_cli["delta_pp"] - 20.0) < 1e-9
    c_lang_mcp = paired_contrast(sample, "rift-mcp", "ts-mcp", "lang_mcp")
    assert abs(c_lang_mcp["delta_pp"] - 30.0) < 1e-9
    did = interaction_did(sample)
    assert abs(did["did_pp"] - 10.0) < 1e-9
    md = format_markdown(sample)
    assert "Pure Language Effect (Structured MCP)" in md
    print("factorial_4way self-test ok")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("csvs", nargs="*", type=Path, help="One or more summary.csv files from agent_matrix.py")
    ap.add_argument("--md", type=Path, help="Optional output Markdown report path")
    ap.add_argument("--self-test", action="store_true", help="Run built-in statistical self-tests")
    args = ap.parse_args()
    if args.self_test:
        self_test()
        return 0
    if not args.csvs:
        ap.error("Provide at least one summary.csv or pass --self-test")
    rows = load_rows(args.csvs)
    md = format_markdown(rows)
    if args.md:
        args.md.write_text(md, encoding="utf-8")
    print(md)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

"""Run controlled 2x2 factorial coding tasks (Language x Structured MCP Tooling).

Four controlled arms:
  - ts       : TypeScript + standard CLI tools
  - ts-mcp   : TypeScript + structured editing & diagnostics MCP (`ts_mcp.py`)
  - rift     : Rift + standard CLI tools
  - rift-mcp : Rift + full `rift mcp`
"""

import argparse
import csv
import json
from pathlib import Path
import random
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target/release"
ARMS = {
    "ts": ("ts", "false", "false"),
    "ts-mcp": ("ts", "false", "true"),
    "py": ("py", "false", "false"),
    "rift": ("rift", "false", "false"),
    "rift-mcp": ("rift", "true", "false"),
}
FIELDS = [
    "model",
    "task",
    "run",
    "arm",
    "pass",
    "timed_out",
    "turns",
    "tokens_in",
    "tokens_out",
    "cost_usd",
    "guide_bytes",
    "seconds",
]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--model", required=True, action="append", help="Model name (repeatable)")
    parser.add_argument(
        "--agent",
        choices=("openai", "claude"),
        default="openai",
        help="Agent backend: openai (OpenAI-compatible / Ollama) or claude (Claude Code CLI)",
    )
    parser.add_argument(
        "--config-dir",
        default="",
        help="Dedicated clean Claude Code config dir (required when --agent claude)",
    )
    parser.add_argument("--list", type=Path, default=ROOT / "bench/smoke.txt")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--timeout", type=int, default=480)
    parser.add_argument("--max-turns", type=int, default=25)
    parser.add_argument("--api-base", default="http://127.0.0.1:11434/v1")
    parser.add_argument("--api-key-env", default="")
    parser.add_argument("--think", default="low")
    parser.add_argument(
        "--arms",
        default="ts,ts-mcp,rift,rift-mcp",
        help="Comma-separated subset of arms from ts,ts-mcp,py,rift,rift-mcp",
    )
    parser.add_argument(
        "--guide-mode",
        choices=("full", "brief", "mini"),
        default="brief",
        help="Rift guide mode injected into Rift arms (full, brief, or mini)",
    )
    parser.add_argument(
        "--compact-mcp",
        action="store_true",
        help="Launch `rift mcp --compact` (mini instructions + compact tool schemas) for rift-mcp",
    )
    parser.add_argument("--out", required=True, type=Path, help="Directory for a new or resumed evaluation")
    args = parser.parse_args()

    selected_arms = [a.strip() for a in args.arms.split(",") if a.strip()]
    if (
        not selected_arms
        or len(set(selected_arms)) != len(selected_arms)
        or any(a not in ARMS for a in selected_arms)
    ):
        parser.error(f"Use a nonempty list of distinct arms from {list(ARMS)}")
    tasks = [line.split("#")[0].strip() for line in args.list.read_text().splitlines()]
    tasks = [t for t in tasks if t]
    if not tasks or len(set(tasks)) != len(tasks) or len(set(args.model)) != len(args.model):
        parser.error("Use a nonempty list of distinct tasks and models")
    if min(args.runs, args.timeout, args.max_turns) < 1:
        parser.error("Use positive runs, timeout, and max-turns")
    needed_langs = sorted({ARMS[a][0] for a in selected_arms})
    for task in tasks:
        if Path(task).name != task or not all(
            (ROOT / "bench/tasks" / task / "oracle" / lang / "check.sh").is_file()
            for lang in needed_langs
        ):
            parser.error(f"Need oracles for {needed_langs} in {task}")

    if args.agent == "claude" and not args.config_dir:
        parser.error("--agent claude requires --config-dir DIR (a dedicated clean Claude config folder)")

    output = args.out.resolve()
    output.mkdir(parents=True, exist_ok=True)
    config = dict(
        models=args.model,
        agent=args.agent,
        config_dir=args.config_dir,
        tasks=tasks,
        runs=args.runs,
        timeout=args.timeout,
        max_turns=args.max_turns,
        api_base=args.api_base,
        arms=selected_arms,
        guide_mode=args.guide_mode,
        compact_mcp=args.compact_mcp,
    )
    manifest = output / "config.json"
    if manifest.exists():
        saved = json.loads(manifest.read_text())
        saved.setdefault("agent", "openai")
        saved.setdefault("config_dir", "")
        saved.setdefault("guide_mode", "brief")
        saved.setdefault("compact_mcp", False)
        if saved != config:
            parser.error("Use a new output directory for a different evaluation")
    manifest.write_text(json.dumps(config, indent=2) + "\n")

    rng = random.Random(8197)
    rows = []
    for trial in range(1, args.runs + 1):
        for task in tasks:
            for index, model in enumerate(args.model):
                for arm in rng.sample(selected_arms, len(selected_arms)):
                    lang, rift_mcp, ts_mcp = ARMS[arm]
                    folder = output / f"model-{index}" / arm
                    folder.mkdir(parents=True, exist_ok=True)
                    log = folder / "runs.jsonl"
                    print(model, task, trial, arm, flush=True)
                    cmd = [
                        BIN / "rift",
                        "run",
                        "bench/harness",
                        "--",
                        "--tasks",
                        "bench/tasks",
                        "--rift-bin",
                        BIN,
                        "--task",
                        task,
                        "--langs",
                        lang,
                        "--agent",
                        args.agent,
                        "--model",
                        model,
                        "--brief-guide",
                        "true" if args.guide_mode == "brief" else "false",
                        "--mini-guide",
                        "true" if args.guide_mode == "mini" else "false",
                        "--rift-mcp",
                        rift_mcp,
                        "--rift-mcp-compact",
                        "true" if (args.compact_mcp and rift_mcp == "true") else "false",
                        "--ts-mcp",
                        ts_mcp,
                        "--timeout",
                        str(args.timeout),
                        "--runs",
                        str(trial),
                        "--out",
                        log,
                        "--transcripts",
                        folder / "transcripts",
                    ]
                    if args.agent == "claude":
                        cmd.extend(["--config-dir", args.config_dir])
                    else:
                        cmd.extend(
                            [
                                "--api-base",
                                args.api_base,
                                "--api-key-env",
                                args.api_key_env,
                                "--think",
                                args.think,
                                "--max-turns",
                                str(args.max_turns),
                            ]
                        )
                    subprocess.run(
                        cmd,
                        cwd=ROOT,
                        check=True,
                    )
                    records = [json.loads(line) for line in log.read_text().splitlines()]
                    # Keep full logs in the output directory. Publish only measurements.
                    (record,) = [
                        r for r in records if r["task"] == task and r["run"] == trial and r["counted"]
                    ]
                    if record["model"] != model or record["lang"] != lang or not record["env_ok"]:
                        raise ValueError(f"Unexpected setup in {log}")
                    rows.append({**record, "arm": arm})

    summary_csv = output / "summary.csv"
    with summary_csv.open("w", newline="") as file:
        writer = csv.DictWriter(file, fieldnames=FIELDS, extrasaction="ignore", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)

    report_md = output / "report.md"
    subprocess.run(
        [sys.executable, str(ROOT / "bench/analysis/factorial_4way.py"), str(summary_csv), "--md", str(report_md)],
        cwd=ROOT,
        check=True,
    )


if __name__ == "__main__":
    main()

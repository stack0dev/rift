"""Update the run speed section and homepage from one complete benchmark run."""

import argparse
import csv
import json
import math
from pathlib import Path
from statistics import median, quantiles

from compare import HERE, PROGRAMS

ROOT = HERE.parents[1]
BUILDS = ("rift", "source", "rust", "go", "node", "python")
START = "<!-- bench/lang/scorecard.py -->"
END = "<!-- end bench/lang/scorecard.py -->"


def read_samples(path):
    samples = {(p, b): {} for p in PROGRAMS for b in BUILDS}
    checksums = {}
    with path.open(newline="") as file:
        for row in csv.DictReader(file):
            program, build = row["program"], row["build"]
            trial = int(row["round"])
            group = samples.get((program, build))
            if group is None or trial in group:
                raise ValueError(f"Unexpected sample {program} {build} {trial}")
            if not row["output"] or checksums.setdefault(program, row["output"]) != row["output"]:
                raise ValueError(f"Output mismatch for {program}")
            ms, peak = float(row["cpu_ms"]), int(row["peak_bytes"])
            if not math.isfinite(ms) or ms <= 0 or peak <= 0:
                raise ValueError(f"Invalid timing or memory for {program} {build}")
            group[trial] = (ms, peak)
    runs = len(next(iter(samples.values())))
    expected = set(range(1, runs + 1))
    if runs < 5 or any(group.keys() != expected for group in samples.values()):
        raise ValueError("Need at least five complete rounds for all six builds")
    return runs, samples


def summarize(samples):
    times, memory, close = {}, {}, {}
    for program in PROGRAMS:
        times[program], memory[program], close[program] = {}, {}, {}
        bounds = {}
        for build in BUILDS:
            cpu, peak = zip(*samples[program, build].values())
            low, mid, high = quantiles(cpu, method="inclusive")
            times[program][build] = mid
            memory[program][build] = median(peak)
            bounds[build] = low, high
        for mode in ("rift", "source"):
            low, high = bounds[mode]
            close[program][mode] = [
                b for b in BUILDS[2:] if low <= bounds[b][1] and bounds[b][0] <= high
            ]
    return times, memory, close


def table(rows, divisor):
    lines = ["| Program | Rift AOT | `rift run` | Rust | Go | Node | Python |",
             "|---|---:|---:|---:|---:|---:|---:|"]
    for program, values in rows.items():
        cells = " | ".join(f"{values[key] / divisor:.3f}" for key in BUILDS)
        lines.append(f"| {program} | {cells} |")
    return "\n".join(lines)


def summary(rows, mode):
    parts = []
    for build in ("rust", "go", "node", "python"):
        wins = sum(row[mode] < row[build] for row in rows.values())
        parts.append(f"{build.capitalize()} on {wins}/{len(rows)}")
    return ", ".join(parts[:-1]) + ", and " + parts[-1]


def update(path, contents, check):
    if path.exists() and path.read_text() == contents:
        return
    if check:
        raise SystemExit(f"Stale {path.name}. Run python3 bench/lang/scorecard.py")
    path.write_text(contents)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Fail if the published data is stale")
    args = parser.parse_args()
    meta = json.loads((HERE / "results.json").read_text())
    runs, samples = read_samples(HERE / "results.csv")
    times, memory, close = summarize(samples)
    report = f"""### Compiled Rift and `rift run`

The benchmark ran on {meta['date']} on an {meta['machine']} with {meta['os']}.
It used Apple Clang {meta['clang']}, Rust {meta['rust']}, Go {meta['go']},
Node {meta['node']}, and Python {meta['python']}. All six builds gave the same output for each program.

`rift build --aot-c` compiles Rift ahead of time (AOT). The benchmark excludes build time
for Rift AOT, Rust, and Go. Each sample includes process startup. The `rift run` column
also includes compilation. The runner discards one warmup per build. It changes the
order in each of {runs} rounds. See the [method](../bench/lang/README.md#compiled-rift-rust-and-go)
and [raw measurements](../bench/lang/results.csv).

**Median CPU time in milliseconds** includes user and system time. Lower is faster.

{table(times, 1)}

The summary counts lower medians. A small difference can change between runs.
The homepage marks a result as close when the middle 50% of the CPU times overlap.
Rift AOT and Rust were close on {', '.join(f"`{p}`" for p in PROGRAMS if 'rust' in close[p]['rift']) or 'no programs'}.
With compilation included, `rift run` used less median CPU time than {summary(times, 'source')} programs.

**Median peak memory in MB** uses the maximum resident set of each process.
One MB is 1,000,000 bytes. Lower is better.

{table(memory, 1_000_000)}"""
    doc = ROOT / "docs/scorecard.md"
    before, rest = doc.read_text().split(START)
    _, after = rest.split(END)
    head, rest = before.split("| Run speed |")
    _, tail = rest.split("| Program size |")
    summary_rows = (
        "| Run speed | Python, Node, Go, Rust | [Rift AOT](#run-speed-and-memory-use) used less median CPU time than "
        f"{summary(times, 'rift')} programs. Close results can change order. |\n"
        "| Memory use | Python, Node, Go, Rust | [Rift AOT](#run-speed-and-memory-use) used less median peak memory than "
        f"{summary(memory, 'rift')} programs. |\n"
    )
    before = head + summary_rows + "| Program size |" + tail
    update(doc, f"{before}{START}\n{report}\n{END}{after}", args.check)
    rows = [dict(program=p, **times[p], close=close[p]) for p in PROGRAMS]
    data = dict(**meta, runs=runs, rows=rows)
    module = ("// Generated by bench/lang/scorecard.py. Times are CPU milliseconds.\n"
              f"export const runtime = {json.dumps(data, indent=2)};\n")
    update(ROOT / "site/lib/runtime-results.ts", module, args.check)


if __name__ == "__main__":
    main()

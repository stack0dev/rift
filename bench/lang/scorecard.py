"""Build the scorecard and homepage from complete, checked benchmark rounds."""

import argparse
import csv
import json
import math
from statistics import median

from compare import EXPECTED, FIELDS, HERE, PROGRAMS, TUNED, quartiles
from extended import PROGRAMS as EXTRA

ROOT = HERE.parents[1]
BASE = ("rift", "source", "rust", "go", "node", "python")
CORE = {p: [*BASE, *(k + "Tuned" for k in TUNED if p in TUNED[k])] for p in PROGRAMS}
EXTENDED = {p: ["rift", "source", *keys.split()] for p, keys in EXTRA.items()}
LABELS = dict(rift="Rift AOT", source="`rift run`", rust="Rust", go="Go", node="Node",
              python="Python", c="C", java="Java", rustTuned="Rust tuned", goTuned="Go tuned")
START = "<!-- bench/lang/scorecard.py -->"
END = "<!-- end bench/lang/scorecard.py -->"


def number(value):
    n = float(value)
    if not math.isfinite(n) or n <= 0:
        raise ValueError(f"Expected a positive measurement, got {value!r}")
    return n


def checked_rounds(path, keys, get_key, minimum=5):
    groups = {key: {} for key in keys}
    with path.open(newline="") as file:
        for row in csv.DictReader(file):
            key, trial = get_key(row), int(row["round"])
            if key not in groups or trial in groups[key]:
                raise ValueError(f"Unexpected sample {key} in round {trial}")
            groups[key][trial] = row
    runs = len(next(iter(groups.values())))
    expected = set(range(1, runs + 1))
    if runs < minimum or any(group.keys() != expected for group in groups.values()):
        raise ValueError(f"Need at least {minimum} complete rounds in {path.name}")
    return runs, {k: list(group.values()) for k, group in groups.items()}


def read_samples(path, programs=CORE):
    keys = [(p, b) for p, builds in programs.items() for b in builds]
    runs, groups = checked_rounds(path, keys, lambda r: (r["program"], r["build"]))
    data = {p: {} for p in programs}
    for (program, build), rows in groups.items():
        for row in rows:
            if tuple(row) != FIELDS or row["output"] != EXPECTED[program]:
                raise ValueError(f"Bad output or columns for {program} {build}")
        metrics = {}
        for metric in ("cpu_ms", "wall_ms", "peak_bytes"):
            values = [number(r[metric]) for r in rows]
            metrics[metric] = quartiles(values)
        data[program][build] = metrics
    return runs, data


def comparison(row, rival, tuned):
    return rival + "Tuned" if tuned and rival + "Tuned" in row else rival


def counts(data, mode, rival, metric, tuned):
    wins = ties = losses = 0
    for row in data.values():
        low, mid, high = row[mode][metric]
        other_low, other, other_high = row[comparison(row, rival, tuned)][metric]
        if low <= other_high and other_low <= high:
            ties += 1
        elif mid < other:
            wins += 1
        else:
            losses += 1
    return wins, ties, losses


def summary_table(data):
    lines = ["| Rift mode | Comparison | Lower CPU | Close | Higher CPU | Lower peak memory | Close | Higher peak memory |",
             "|---|---|---:|---:|---:|---:|---:|---:|"]
    for mode in BASE[:2]:
        for rival in BASE[2:]:
            for tuned in ([True, False] if rival in TUNED else [False]):
                label = LABELS[rival] + (" tuned" if tuned else "")
                cells = [LABELS[mode], label]
                for metric in ("cpu_ms", "peak_bytes"):
                    cells.extend(map(str, counts(data, mode, rival, metric, tuned)))
                lines.append("| " + " | ".join(cells) + " |")
    return "\n".join(lines)


def table(rows, metric, keys):
    lines = ["| Program | " + " | ".join(LABELS[k] for k in keys) + " |",
             "|---|" + "---:|" * len(keys)]
    divisor = 1_000_000 if metric == "peak_bytes" else 1
    for name, row in rows.items():
        cells = [f"{row[k][metric][1] / divisor:.3f}" if k in row else "—" for k in keys]
        lines.append(f"| {name} | " + " | ".join(cells) + " |")
    return "\n".join(lines)


def middle(rows, key):
    return median(number(r[key]) for r in rows)


def http_section(path):
    runs, groups = checked_rounds(path, ("source", "go"), lambda r: r["build"])
    seconds, = {int(row["seconds"]) for rows in groups.values() for row in rows}
    if seconds <= 0:
        raise ValueError("Expected positive HTTP duration")
    lines = [f"""### HTTP JSON responses

Two loopback servers generated an ID and a Boolean on each request. The client
checked each response. Rift used eight workers. Go used `GOMAXPROCS=8`. The client
kept 64 connections open. Each of {runs} rounds had one second of warmup and {seconds} measured seconds.
The table gives the median of each per-round measurement. A separate server held
256 connections open after one request on each. Memory includes the whole server.
See the [method](../bench/net/README.md) and [samples](../bench/net/results.csv).

| Server | Requests/s | p50 µs | p95 µs | p99 µs | p99.9 µs | Idle MB |
|---|---:|---:|---:|---:|---:|---:|"""]
    latency = ("p50_us", "p95_us", "p99_us", "p999_us")
    for name, rows in groups.items():
        for row in rows:
            times = [number(row[k]) for k in latency]
            if times != sorted(times) or abs(number(row["requests"]) / seconds - number(row["rps"])) > 0.5:
                raise ValueError(f"Invalid HTTP sample for {name}")
        values = " | ".join(f"{middle(rows, k):,.1f}" for k in latency)
        lines.append(f"| {LABELS[name]} | {middle(rows, 'rps'):,.0f} | {values} | "
                     f"{middle(rows, 'idle_256_bytes') / 1e6:.2f} |")
    return "\n".join(lines)


def tool_sections(path):
    keys = [(p, stage) for p in PROGRAMS for stage in ("check", "build")]
    keys.extend(("race", stage) for stage in ("live", "record", "replay1", "replay4", "replay8",
                                             "fault1", "fault4", "fault8"))
    runs, groups = checked_rounds(path, keys, lambda r: (r["program"], r["stage"]))
    for (program, _), samples in groups.items():
        for row in samples:
            number(row["wall_ms"])
            if program != "race":
                number(row["cpu_ms"])
                number(row["peak_bytes"])
    lines = [f"""### Compiler and static analysis

These medians cover {runs} fresh CLI processes after one warmup. Check time includes
JSON output. Build time includes the C compiler and linker. Each compiled executable
printed the expected result. A proved site is a potential runtime error that the
checker ruled out. An open site needs further analysis. See the [raw measurements](../bench/lang/toolchain.csv).

| Program | Check ms | Build ms | Peak build MB | Binary bytes | Proved | Open |
|---|---:|---:|---:|---:|---:|---:|"""]
    for name in PROGRAMS:
        check, build = groups[name, "check"], groups[name, "build"]
        (sites, proved, opened), = {tuple(int(r[k]) for k in ("sites", "proved", "open")) for r in check}
        if sites != proved + opened or min(proved, opened) < 0:
            raise ValueError(f"Invalid site counts for {name}")
        lines.append(f"| {name} | {middle(check, 'wall_ms'):.3f} | {middle(build, 'wall_ms'):.3f} | "
                     f"{middle(build, 'peak_bytes') / 1e6:.2f} | {middle(build, 'size_bytes'):,.0f} | "
                     f"{proved} | {opened} |")

    def elapsed(stage):
        return middle(groups["race", stage], "wall_ms")

    replay = f"""### Settlement replay

The [settlement task](../bench/tasks/trace-channel-race/task.md) includes a trace
of an overdraft. Every replay of that trace reproduced the same incorrect balance.
The corrected program processed the hidden test input on four threads. Its output
matched the expected balances during live execution, recording, and replay.
Each replay received no input. Median elapsed time was {elapsed('live'):.2f} ms live and
{elapsed('record'):.2f} ms with recording. The median trace size was
{middle(groups['race', 'record'], 'size_bytes'):,.0f} bytes.

| Threads | Original fault reproduced | Fixed output matched | Median fixed replay ms |
|---|---:|---:|---:|"""
    for threads in (1, 4, 8):
        ms = elapsed(f"replay{threads}")
        replay += f"\n| {threads} | {runs}/{runs} | {runs}/{runs} | {ms:.2f} |"
    return ["\n".join(lines), replay]


def update(path, contents, check):
    if path.exists() and path.read_text() == contents:
        return
    if check:
        raise SystemExit(f"Stale {path.name}. Run python3 -B bench/lang/scorecard.py")
    path.write_text(contents)


def summary(data, metric):
    lines = ["[Ten core programs](#run-speed-and-memory-use) against tuned Rust and Go"]
    for mode in BASE[:2]:
        parts = []
        for key in TUNED:
            wins, close, losses = counts(data, mode, key, metric, True)
            parts.append(f"{LABELS[key]} ({wins} lower, {close} close, {losses} higher)")
        lines.append(f"{LABELS[mode]} vs " + " and ".join(parts))
    return "<br>".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Fail if the published data is stale")
    args = parser.parse_args()
    meta = json.loads((HERE / "results.json").read_text())
    runs, core = read_samples(HERE / "results.csv")
    extra_runs, extra = read_samples(HERE / "extended.csv", EXTENDED)
    if extra_runs != runs:
        raise ValueError("Use the same number of rounds for both runtime suites")
    sections = []
    for label, data, keys in [
        ("Ten core programs", core, ("rift", "source", "rust", "rustTuned", "go", "goTuned", "node", "python")),
        ("Additional workloads and C comparisons", extra, (*BASE, "java", "c")),
    ]:
        sections.append(f"### {label}")
        for metric, title in [("cpu_ms", "CPU time in ms"), ("wall_ms", "Elapsed time in ms"),
                              ("peak_bytes", "Peak resident memory in MB")]:
            sections.extend([f"**{title}**", table(data, metric, keys)])
    report = f"""### How to read these results

The benchmark ran on {meta['date']} on {meta['machine']} with {meta['os']}.
Rift used compiler revision `{meta['revision']}` and {meta['cc']}.
The other tools were Rust {meta['rust']}, Go {meta['go']}, Node {meta['node']},
Python {meta['python']}, and Java {meta['java']}. Each build produced the expected output.

Each cell shows the median of {runs} fresh processes after one warmup. The runner changes
the order each round. CPU time includes user and system time across all threads.
Elapsed time includes startup. One MB is 1,000,000 bytes. Lower values are better.
`rift build --aot-c` compiles ahead of time (AOT). The compiled programs exclude build
time. The `rift run` column includes compilation. Java includes JVM startup.

The **tuned** comparisons use alternative Rust and Go implementations selected before
timing. A dash means there is no separate measurement. The summary and homepage
use the original implementation wherever no tuned version exists. The summary counts
a result as close if the middle 50% of samples overlap. This describes sample spread.
It does not establish statistical significance.

The `loop` program has fixed inputs. In this build, Rift AOT and tuned Rust
computed the answer at compile time. Their timings mainly measure startup
and output. The native runner also computes the sum during compilation.
Its time includes compilation and step counting. See the [paired measurements](#fixed-sums-in-the-native-runner).
The `weighted` program reads 8 MiB from a file at runtime.
It checks the sum of each byte times its position against a Python calculation.

The `trees` program builds many identical branches. Native `rift run` can share
storage for those branches. It still visits every node. The result can differ
for trees with distinct labels.

{summary_table(core)}

These counts cover only the ten core programs. Additional workloads use different sets
of languages. C comparisons of three core programs use separate rounds. Compare numbers
within one row. See the [method and implementation differences](../bench/lang/README.md),
[core samples](../bench/lang/results.csv), and [additional samples](../bench/lang/extended.csv)."""
    sections.insert(0, report)
    sections.append(http_section(ROOT / "bench/net/results.csv"))
    sections.extend(tool_sections(HERE / "toolchain.csv"))
    doc = ROOT / "docs/scorecard.md"
    before, rest = doc.read_text().split(START)
    _, after = rest.split(END)
    head, rest = before.split("| Run speed |")
    _, tail = rest.split("| Program size |")
    summary_rows = (
        f"| Run speed | Python, Node, Go, Rust | {summary(core, 'cpu_ms')} |\n"
        f"| Memory use | Python, Node, Go, Rust | {summary(core, 'peak_bytes')} |\n"
    )
    before = head + summary_rows + "| Program size |" + tail
    report = "\n\n".join(sections)
    update(doc, f"{before}{START}\n{report}\n{END}{after}", args.check)

    module = """// Generated by bench/lang/scorecard.py. Each range holds Q1, median and Q3.
export type Metric = "cpu_ms" | "wall_ms" | "peak_bytes";
export type Range = [number, number, number];
export type Results = Record<string, Record<string, Record<Metric, Range>>>;

"""
    module += f"export const runtime = {json.dumps(dict(**meta, runs=runs), indent=2)};\n"
    for key, suite in [("core", core), ("extra", extra)]:
        module += f"\nexport const {key}: Results = {{\n"
        for program, builds in suite.items():
            module += f"  {program}: {{\n"
            for build, metrics in builds.items():
                module += f"    {build}: {json.dumps(metrics)},\n"
            module += "  },\n"
        module += "};\n"
    update(ROOT / "site/lib/runtime-results.ts", module, args.check)


if __name__ == "__main__":
    main()

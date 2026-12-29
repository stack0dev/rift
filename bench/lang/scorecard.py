"""Build the scorecard and homepage from complete, checked benchmark rounds."""

import argparse
import csv
import json
import math
from statistics import median

from compare import EXPECTED, FIELDS, HERE, PROGRAMS, TUNED, quartiles
from contention import channel_rechecks, independent_channels, programs as contention, shared_buffered, sustained_channels
from extended import PROGRAMS as EXTRA
from logs import TOOLS as LOG_TOOLS, expected as log_answer
from transfers import programs as transfers
from native_core import programs as native_core
from runtime_controls import programs as runtime_controls
import applications
import worker_scaling as scaling
from metal import measure as metal

ROOT = HERE.parents[1]
BASE = ("rift", "source", "rust", "go", "node", "python")
CORE = {p: [*BASE, *(k + "Tuned" for k in TUNED if p in TUNED[k])] for p in PROGRAMS}
EXTENDED = {p: ["rift", "source", *keys.split()] for p, keys in EXTRA.items()}
LABELS = dict(rift="Rift AOT", source="`rift run`", rust="Rust", go="Go", node="Node",
              python="Python", c="C", java="Java", rustTuned="Rust tuned", goTuned="Go tuned")
START = "<!-- bench/lang/scorecard.py -->"
END = "<!-- end bench/lang/scorecard.py -->"

# Each report records its own program set and round count. Do not infer
# either from the CSV. A missing program or final pair must fail the check.
TRANSFER_SUITE = (21, "handoff rendezvous1 rendezvous2 single1 single2 buffered1 buffered2 records trees")
SHARED_SUITE = (41, "shared-buffered-2 shared-buffered-4")
CONTENTION_SUITE = (21, "independent-unbuffered-2 independent-unbuffered-8 "
                    "independent-buffered-2 independent-buffered-8 "
                    "shared-unbuffered-2 shared-unbuffered-8 shared-buffered-2 shared-buffered-8 "
                    "handoff rendezvous1 rendezvous2 single2 buffered2")
CORE_SUITE = (21, " ".join(PROGRAMS))
RECHECK_SUITE = (101, "independent-unbuffered-16 independent-buffered-1 independent-buffered-28")
RUNTIME_SUITE = (21, "signed_division idle_channels mailboxes queued float_queue flags_queue "
                 "handoff rendezvous1 rendezvous2 single1 single2 buffered1 buffered2")
INDEPENDENT_SUITE = (101, " ".join(f"independent-{mode}-{n}"
                                   for mode in ("unbuffered", "buffered") for n in scaling.WORKERS))
SUSTAINED_SUITE = (21, " ".join(f"{group}-{mode}-{n}" for group in ("independent", "shared")
                               for mode in ("unbuffered", "buffered") for n in (4, 8, 28)))
COMPILER_SUITE = (21, "greet paths timestamps short toml nbody records")
PAIRS = {
    "worker_core": CORE_SUITE,
    "worker_controls": RUNTIME_SUITE,
    "worker_contention": (41, CONTENTION_SUITE[1]),
    "worker_rechecks": INDEPENDENT_SUITE,
    "worker_combined": INDEPENDENT_SUITE,
    "worker_sustained": SUSTAINED_SUITE,
    "reduced_scans": SUSTAINED_SUITE,
    "buffer_core": CORE_SUITE,
    "runtime_controls": RUNTIME_SUITE,
    "buffer_contention": (41, CONTENTION_SUITE[1]),
    "buffer_rechecks": INDEPENDENT_SUITE,
    "native_core": CORE_SUITE,
    "channel_rechecks": RECHECK_SUITE,
    "refills": TRANSFER_SUITE,
    "shared": SHARED_SUITE,
    "contention": CONTENTION_SUITE,
    "backoff": CONTENTION_SUITE,
    "backoff_shared": SHARED_SUITE,
    "transfers": TRANSFER_SUITE,
    "allocations": (21, "access transient wrapped idle_channels handoff spawns trees records json"),
    "containers": (21, "labels status numbers objects strings events tiny unique escaped long many nested json"),
    "toml_scans": (21, "comment space lines strings literal multiline numbers limits tiny flat4096 inline nested"),
    "decimals": (21, "whole cents four sevenths fixed round array precise json nbody strings"),
    "file_reads": (21, "small ascii unicode binary events stationsWide image rle"),
    "indices": (21, "small ascii asciiLarge asciiBack forward reverse random find sparse"),
    "calendar": (21, "utc offsets reject dates strings"),
    "delimiters": (21, "byte pair short absent fields partial fallback repeat stationsWide wordfreq rows longRows"),
    "literals": (21, "numbers flags floats texts json nbody records"),
    "toml": (21, "tiny flat256 flat1024 flat4096 section dotted headers array inline nested"),
    "compiler": COMPILER_SUITE,
    "short_startup": COMPILER_SUITE,
    "run_prelude": (61, COMPILER_SUITE[1]),
    "regex_search": (21, "short tail absent anchored greedy fields empty split capture regex"),
    "timestamps": (21, "utc offsets reject dates strings"),
    "paths": (21, "files short deep unicode strings"),
    "rows": (21, "stations stationsWide events wordfreq json records strings rows longRows"),
    "lists": (21, "scan first shared flags numbers varying sieve records loop"),
    "calls": (21, "local captured searches escape records"),
    "json-lines": (21, "events tiny unique escaped long many nested json"),
    "fields": (21, "stations stationsWide events wordfreq json records strings"),
    "series": (31, "loop linear weighted"),
}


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


def read_samples(path, programs=CORE, expected=EXPECTED):
    keys = [(p, b) for p, builds in programs.items() for b in builds]
    runs, groups = checked_rounds(path, keys, lambda r: (r["program"], r["build"]))
    if expected is None:
        # The paired runners check answers against their own fixtures. At
        # publication, require the same answer from both builds in every round.
        expected = {p: groups[p, "baseline"][0]["output"] for p in programs}
    data = {p: {} for p in programs}
    for (program, build), rows in groups.items():
        for row in rows:
            if tuple(row) != FIELDS or not row["output"] or row["output"] != expected[program]:
                raise ValueError(f"Bad output or columns for {program} {build}")
        metrics = {}
        for metric in ("cpu_ms", "wall_ms", "peak_bytes"):
            values = [number(r[metric]) for r in rows]
            metrics[metric] = quartiles(values)
        data[program][build] = metrics
    return runs, data


def paired_samples(path, rounds, names, expected=None):
    builds = ("baseline", "rift")
    programs = {p: builds for p in names.split()}
    runs, data = read_samples(path, programs, expected=expected)
    if runs != rounds:
        raise ValueError(f"Expected {rounds} pairs in {path.name}, got {runs}")
    return data


def elapsed_change(samples):
    before, after = (samples[b]["wall_ms"] for b in ("baseline", "rift"))
    delta = round(100 * (after[1] / before[1] - 1), 1)
    change = f"{delta:+.1f}%" if delta else "0.0%"
    return change + (" (close)" if overlap(before, after) else "")


def paired_table(data, *, show_elapsed_change=False):
    builds = ("baseline", "rift")
    columns = ["Program", "CPU ms before", "CPU ms after", "CPU change", "Elapsed ms before", "Elapsed ms after"]
    if show_elapsed_change:
        columns.append("Elapsed change")
    columns.extend(["Peak MB before", "Peak MB after"])
    lines = ["| " + " | ".join(columns) + " |", "|---|" + "---:|" * (len(columns) - 1)]
    for program, samples in data.items():
        before, after = (samples[b]["cpu_ms"][1] for b in builds)
        delta = round(100 * (after / before - 1), 1)
        change = f"{delta:+.1f}%".replace("-", "−") if delta else "0.0%"
        elapsed = [f"{samples[b]['wall_ms'][1]:.3f}" for b in builds]
        if show_elapsed_change:
            elapsed.append(elapsed_change(samples))
        peak = [f"{samples[b]['peak_bytes'][1] / 1e6:.2f}" for b in builds]
        cells = [program, f"{before:.3f}", f"{after:.3f}", change, *elapsed, *peak]
        lines.append("| " + " | ".join(cells) + " |")
    return "\n".join(lines)


def log_report(path):
    program = "logs1024"
    runs, data = read_samples(path, {program: LOG_TOOLS}, {program: log_answer(1024)})
    if runs != 5:
        raise ValueError(f"Expected five complete log rounds, got {runs}")
    lines = ["| Tool | CPU s | Elapsed s | MiB/s | Peak MB |", "|---|---:|---:|---:|---:|"]
    times = {}
    for tool in LOG_TOOLS:
        measures = data[program][tool]
        cpu = measures["cpu_ms"][1] / 1000
        wall = measures["wall_ms"][1] / 1000
        peak = measures["peak_bytes"][1] / 1e6
        times[tool] = f"{wall:.2f}"
        lines.append(f"| {LABELS.get(tool, tool)} | {cpu:.3f} | {wall:.3f} | {1024 / wall:.1f} | {peak:.2f} |")
    return "\n".join(lines), times


def overlap(a, b):
    """Whether the middle halves of two sets of samples intersect."""
    return a[0] <= b[2] and b[0] <= a[2]


def scaling_report(path):
    programs = {}
    expected = {}
    for case, workers, answer in scaling.cases():
        name = f"{case}-{workers}"
        programs[name] = scaling.builds(case, workers)
        expected[name] = answer
    rounds, data = read_samples(path, programs, expected)
    if rounds != scaling.ROUNDS:
        raise ValueError(f"Expected {scaling.ROUNDS} worker scaling rounds, got {rounds}")
    lines = []
    times = {}
    for case in ("compute", *scaling.CHANNELS):
        title = "Independent calculations" if case == "compute" else case.replace("-", ", ").capitalize()
        lines.extend([
            f"**{title}**", "",
            "| Workers | Rift before | Rift now | Change | Go | Rust |",
            "|---:|---:|---:|---:|---:|---:|",
        ])
        rows = []
        for workers in scaling.WORKERS:
            samples = data[f"{case}-{workers}"]
            elapsed = {key: sample["wall_ms"][1] for key, sample in samples.items()}
            change = elapsed_change(samples)
            cells = {key: f"{value:.2f}" for key, value in elapsed.items()}
            lines.append(f"| {workers} | {cells['baseline']} | {cells['rift']} | {change} | "
                         f"{cells['go']} | {cells.get('rust', '—')} |")
            rows.append(dict(workers=workers, rift=cells["rift"], go=cells["go"], rust=cells.get("rust")))
        times[case] = rows
        lines.append("")
    return "\n".join(lines).rstrip(), times


def channel_latency(path):
    metrics = ("p50_ns", "p95_ns", "p99_ns", "p999_ns")
    rounds, groups = checked_rounds(path, ("0", "64"), lambda row: row["slots"])
    if rounds != 9:
        raise ValueError("Expected nine latency rounds")
    lines = ["| Slots | p50 µs | p95 µs | p99 µs | p99.9 µs |", "|---:|---:|---:|---:|---:|"]
    for slots, rows in groups.items():
        times = []
        for row in rows:
            values = [number(row[key]) for key in metrics]
            if row["messages"] != "40000" or values != sorted(values):
                raise ValueError("Invalid message count or latency percentiles")
            times.append(values)
        cells = [f"{median(column) / 1000:.3f}" for column in zip(*times)]
        lines.append("| " + " | ".join([slots, *cells]) + " |")
    return "\n".join(lines)


def paired_sections(document):
    for key, (rounds, names) in PAIRS.items():
        start = f"<!-- controls/{key}.csv -->"
        end = f"<!-- end controls/{key}.csv -->"
        if document.count(start) != 1 or document.count(end) != 1 or document.index(start) > document.index(end):
            raise ValueError(f"Expected one pair of table markers for {key}")
        before, rest = document.split(start)
        _, after = rest.split(end)
        expected = None
        runner = {"worker_core": native_core, "worker_controls": runtime_controls,
                  "worker_contention": contention, "worker_rechecks": independent_channels,
                  "worker_combined": independent_channels,
                  "worker_sustained": sustained_channels, "reduced_scans": sustained_channels,
                  "buffer_core": native_core, "runtime_controls": runtime_controls,
                  "buffer_contention": contention, "buffer_rechecks": independent_channels,
                  "native_core": native_core, "transfers": transfers, "refills": transfers,
                  "contention": contention, "backoff": contention, "channel_rechecks": channel_rechecks,
                  "shared": shared_buffered, "backoff_shared": shared_buffered}.get(key)
        if runner:
            expected = {name: answer for name, _, answer in runner()}
            if expected.keys() != set(names.split()):
                raise ValueError(f"The {key} runner and scorecard need the same programs")
        data = paired_samples(HERE / "controls" / f"{key}.csv", rounds, names, expected)
        show_elapsed = key in ("run_prelude", "short_startup", "buffer_contention", "buffer_rechecks", "worker_contention",
                               "worker_rechecks", "worker_sustained", "worker_combined", "reduced_scans")
        table = paired_table(data, show_elapsed_change=show_elapsed)
        document = f"{before}{start}\n{table}\n{end}{after}"
    return document


def comparison(row, rival, tuned):
    return rival + "Tuned" if tuned and rival + "Tuned" in row else rival


def counts(data, mode, rival, metric, tuned):
    wins = ties = losses = 0
    for row in data.values():
        measured = row[mode][metric]
        other = row[comparison(row, rival, tuned)][metric]
        if overlap(measured, other):
            ties += 1
        elif measured[1] < other[1]:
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


STARTUP = {
    "inline": "`rift run -e`",
    "file": "`rift run examples/greet`",
    "stdin": "`rift run -` with file input",
    "module": "`rift run` with a module",
    "node": "`node -e`",
    "python": "`python3 -c`",
}
SCRIPT_ROUNDS = 31
BATCH_REQUESTS = 20


def script_results(folder):
    rounds, data = read_samples(folder / "startup.csv", {"greet": STARTUP}, {"greet": "Hello, Ada!"})
    cases = [(src, mode) for src in ("inline", "file") for mode in ("separate", "batch")]
    runs, groups = checked_rounds(folder / "batch.csv", cases, lambda r: (r["source"], r["mode"]))
    if rounds != SCRIPT_ROUNDS or runs != SCRIPT_ROUNDS:
        raise ValueError(f"Expected {SCRIPT_ROUNDS} rounds for startup and batch")
    times = {}
    for key, rows in groups.items():
        if any(tuple(row) != ("round", "source", "mode", "requests", "elapsed_ms")
               or int(row["requests"]) != BATCH_REQUESTS for row in rows):
            raise ValueError(f"Expected {BATCH_REQUESTS} requests per batch sample")
        times[key] = middle(rows, "elapsed_ms")
    return data["greet"], times


def script_report(folder):
    startup, times = script_results(folder)
    rows = [
        "| Command | Median elapsed ms | Middle 50% ms | Median CPU ms | Median peak MB |",
        "|---|---:|---:|---:|---:|",
    ]
    for name, label in STARTUP.items():
        samples = startup[name]
        lo, wall, hi = samples["wall_ms"]
        cpu, mb = samples["cpu_ms"][1], samples["peak_bytes"][1] / 1e6
        rows.append(f"| {label} | {wall:.3f} | {lo:.3f}–{hi:.3f} | {cpu:.3f} | {mb:.2f} |")
    batch = [
        f"| Source | {BATCH_REQUESTS} launches, ms | One batch of {BATCH_REQUESTS}, ms | Less elapsed time |",
        "|---|---:|---:|---:|",
    ]
    for src, label in [("inline", "Inline code"), ("file", "Script file")]:
        launches, together = times[src, "separate"], times[src, "batch"]
        saved = 100 * (1 - together / launches)
        batch.append(f"| {label} | {launches:.3f} | {together:.3f} | {saved:.1f}% |")
    startup_table = "\n".join(rows)
    batch_table = "\n".join(batch)
    report = f"""### Script startup

Each process read one argument and printed `Hello, Ada!`. The timer includes
startup, compilation, output and shutdown. Rift used the typed JIT.
Both script tests used the [same host and tools](#how-to-read-these-results)
as the core programs. Each test used {SCRIPT_ROUNDS} rounds after one warmup.
The runner changed the order each round and checked every reply.

{startup_table}

The startup test measures a single short command. The [paired Rift runs](#loading-built-in-functions-at-startup)
compare two versions of the compiler in a separate session. See the
[method](../bench/lang/README.md#script-startup),
[runner](../bench/lang/startup.py) and [samples](../bench/lang/controls/startup.csv).

### Repeated script calls

Each call read a different argument. The client checked the greeting before
it sent the next request. Each cell shows a median over {SCRIPT_ROUNDS} rounds.

{batch_table}

The timer includes Python client work, process startup, compilation,
communication, output checks and shutdown. Each batch started a new
process. Later requests reused the workspace and compiled zero new
functions. Rift read the file again for each request in the file test.

Neither script test affects the language rankings. See the
[method](../bench/lang/README.md#repeated-script-calls),
[runner](../bench/lang/batch.py) and [samples](../bench/lang/controls/batch.csv)."""
    rift, node, python = (startup[k]["wall_ms"][1] for k in ("inline", "node", "python"))
    batch_ms = f"{times['file', 'batch']:.2f}"
    single_ms = f"{times['file', 'separate']:.2f}"
    overview = (
        f"| Script startup | Node, Python | [One greeting](#script-startup) took {rift:.2f} ms with inline Rift, "
        f"{node:.2f} ms with Node, and {python:.2f} ms with Python. Median elapsed time for a fresh process. |\n"
        f"| Repeated script calls | Separate Rift processes | [{BATCH_REQUESTS} greetings](#repeated-script-calls) "
        f"from a file took {batch_ms} ms in one batch and {single_ms} ms with separate launches. |\n"
    )
    return report, overview, {"requests": BATCH_REQUESTS, "batchMs": batch_ms, "separateMs": single_ms}


def application_section(path):
    keys = [(name, key) for name, builds in applications.BUILDS.items() for key in builds]
    runs, groups = checked_rounds(path, keys, lambda r: (r["program"], r["build"]))
    labels = dict(LABELS, cached="`--cached-aot` hit", package="Packaged `rift run`")
    titles = {"greet": "Greeting", "stations": "Station CLI", "search": "Guide search"}
    units = {"stations": applications.ROWS, "search": len(applications.QUERIES)}
    lines = [f"""### Application benchmarks

The CLI reads {applications.ROWS:,} temperatures and prints statistics for 250 stations.
The search tool indexes the Rift guide and answers {len(applications.QUERIES)} BM25 queries.
BM25 ranks documents by word frequency and document length. The runner checks
the line numbers, order, text and scores against a separate Python implementation.
Rust and Go use one thread for indexing. Rift can use up to eight.

Each row shows medians for {runs} fresh launches after one warmup. Time includes
startup, input, computation, output and exit. Rates include index construction.
The greeting measures startup with one argument and one line of output.
The packaged build removes symbols. The other Rift launches use a local release build.

| Program | Build | Elapsed ms | CPU ms | Rows/s or queries/s | Peak MB | Executable MB | Extra cache MB |
|---|---|---:|---:|---:|---:|---:|---:|"""]
    timings = {}
    first = {}
    for name, builds in applications.BUILDS.items():
        answers = {r["answer_sha256"] for key in builds for r in groups[name, key]}
        if len(answers) != 1 or len(bytes.fromhex(answers.pop())) != 32:
            raise ValueError(f"Inconsistent answers for {name}")
        timings[name] = {}
        for key in builds:
            rows = groups[name, key]
            size, = {number(r["executable_bytes"]) for r in rows}
            cache, = {int(r["cache_bytes"]) for r in rows}
            if (cache <= 0 if key == "cached" else cache != 0):
                raise ValueError(f"Invalid cache size for {name} {key}")
            for row in rows:
                if bool(row["first_ms"]) != (key == "cached" and row["round"] == "1"):
                    raise ValueError(f"Unexpected first launch for {name} {key}")
                if row["first_ms"]:
                    first[name] = number(row["first_ms"])
            ms = middle(rows, "wall_ms")
            timings[name][key] = round(ms, 2)
            rate = f"{1000 * units[name] / ms:,.0f}" if name in units else "—"
            lines.append(f"| {titles[name]} | {labels[key]} | {ms:.2f} | {middle(rows, 'cpu_ms'):.2f} | "
                         f"{rate} | {middle(rows, 'peak_bytes') / 1e6:.2f} | {size / 1e6:.3f} | {cache / 1e6:.3f} |")
    lines.extend(["", """For `rift run`, executable size means the shared CLI. The cache adds one native
program per build. AOT, Rust and Go sizes refer to each standalone executable.
Sizes exclude source files and shared libraries. Peak memory for cached runs
can reflect only the final process image. It excludes the compiler on a miss.

**First launch with an empty cache**

Each first launch below is a single observation. It includes C compilation.
The next launches verify the executable and run it with fresh input.

| Program | First ms | Cache hit ms | Default ms |
|---|---:|---:|---:|"""])
    for name, times in timings.items():
        lines.append(f"| {titles[name]} | {first[name]:.2f} | {times['cached']:.2f} | {times['source']:.2f} |")
    lines.extend(["", "See the [method](../bench/lang/README.md#application-benchmarks), "
                  "[runner](../bench/lang/applications.py) and [samples](../bench/lang/applications.csv)."])
    return "\n".join(lines), timings


def http_section(path):
    runs, groups = checked_rounds(path, ("rift", "source", "rust", "go"), lambda r: r["build"])
    seconds, = {int(row["seconds"]) for rows in groups.values() for row in rows}
    if seconds <= 0:
        raise ValueError("Expected positive HTTP duration")
    lines = [f"""### HTTP JSON responses

Four loopback servers generated an ID and a Boolean on each request. The client
checked each response. Rift AOT and `rift run` ran the same source. `rift run` used
eight workers. Rift AOT used up to one worker per processor. Go used `GOMAXPROCS=8`.
Rust used one OS thread per connection. The client
kept 64 connections open. Each of {runs} rounds had one second of warmup and {seconds} measured seconds.
The table gives the median of each per-round measurement. CPU time is the server's
processor time per request, over all its threads. A separate server held
256 connections open after one request on each. Memory includes the whole server.
Listen time ends when the server prints its address. The size of `rift run` includes the shared CLI.
Rust formats the two JSON fields directly. Go and Rift use their JSON encoders.
See the [method](../bench/net/README.md) and [samples](../bench/net/results.csv).

| Server | Requests/s | CPU µs/request | p50 µs | p95 µs | p99 µs | p99.9 µs | Idle MB | Listen ms | Executable MB |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|"""]
    latency = ("p50_us", "p95_us", "p99_us", "p999_us")
    for name, rows in groups.items():
        for row in rows:
            times = [number(row[k]) for k in latency]
            if times != sorted(times) or abs(number(row["requests"]) / seconds - number(row["rps"])) > 0.5:
                raise ValueError(f"Invalid HTTP sample for {name}")
        values = " | ".join(f"{middle(rows, k):,.1f}" for k in latency)
        size, = {number(row["executable_bytes"]) for row in rows}
        lines.append(f"| {LABELS[name]} | {middle(rows, 'rps'):,.0f} | {middle(rows, 'cpu_us'):.1f} | {values} | "
                     f"{middle(rows, 'idle_256_bytes') / 1e6:.2f} | {middle(rows, 'listen_ms'):.2f} | {size / 1e6:.3f} |")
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
{meta.get('note', '')}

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
    apps, app_times = application_section(HERE / "applications.csv")
    sections.append(apps)
    sections.append(http_section(ROOT / "bench/net/results.csv"))
    worker_table, worker_times = scaling_report(scaling.SUITE / "results.csv")
    sections.extend([
        "### Worker scaling",
        f"""The tables show median elapsed milliseconds over {scaling.ROUNDS} runs per configuration.
Lower values are better. Each process starts fresh. `rift run --native typed` includes
compilation. Go and Rust run compiled binaries. The runner warms up each case once,
randomizes the order in each round and checks every answer. The change column
compares the two Rift builds. It marks a result as close when the middle 50%
of elapsed times overlap.

The first test splits 28 million arithmetic steps across the workers. The four
channel tests use four senders and four receivers. Independent pairs each have a
channel. Shared pairs use one channel. Each unbuffered test sends 40,000 integers.
Each buffered test sends 400,000 integers through channels with 64 slots.

Rift sets `--tasks`. Go sets `GOMAXPROCS`. Rust uses the specified number of
native threads for calculations. Its channel tests always use eight native
threads. A dash marks a configuration we did not measure. No test pins threads
to cores. The Rust comparison uses the nightly standard library's multi-consumer
channel. These results describe these implementations on one Apple M3 Ultra.

Both builds let idle workers scan the queues up to 64 times.
The new scheduler uses the channel handle that the waiting task already
holds. It no longer copies that handle for cancellation.
See [101 pairs of runs on independent channels](#independent-channels-over-101-runs)
and [longer transfers](#longer-channel-transfers) for more samples.""",
        worker_table,
        """See [builds and commands](../bench/lang/README.md#worker-scaling),
[runner](../bench/lang/worker_scaling.py) and [samples with CPU time and peak memory](../bench/lang/scaling/results.csv).""",
    ])
    sections.extend([
        "### Message latency",
        """Four senders and four receivers used one shared channel on eight workers.
Each round sent 40,000 integers. Each cell shows the median of nine round
percentiles after one warmup. The timer starts before the send and stops
after the receive. It includes queue time, scheduling and two calls to a
shared host clock. A full buffer can hold 64 messages. A zero-slot channel
requires the sender and receiver to meet. These timings describe this load
on one machine. See the [measurement code](../tests/channel_latency.rs)
and [samples](../bench/lang/controls/latency.csv).""",
        channel_latency(HERE / "controls/latency.csv"),
    ])
    logs, log_times = log_report(HERE / "controls/logs.csv")
    sections.extend([
        "### Counting errors in 1 GiB of logs",
        """We filtered 2,097,152 JSON Lines records by level and counted errors by HTTP status.
Each tool read the same file from standard input and wrote the same three counts in order.
The test checks the output of every process. The table shows medians from five rounds
after one warmup. Elapsed time includes process startup. Throughput uses elapsed time.""",
        logs,
        """We used an Apple M3 Ultra with macOS, jq 1.7.1 (Apple) and Python 3.13.7.
Rift AOT uses the C backend. `rift run` includes compilation.
The input repeats a synthetic block of 2,048 records. Each record has 512 bytes.
This measures one filter and aggregation with three groups. Different queries, data
and storage can change the result. This test does not affect the language rankings.
See the [commands](../tools/rift-log/README.md#benchmark), [runner](../bench/lang/logs.py)
and [samples](../bench/lang/controls/logs.csv).""",
    ])
    sections.extend(tool_sections(HERE / "toolchain.csv"))
    scripts, overview, calls = script_report(HERE / "controls")
    sections.append(scripts)
    loops = metal.samples(HERE / "metal/default.csv")
    static = metal.samples(HERE / "metal/static.csv")
    linking = metal.samples(HERE / "metal/linking.csv", metal.LINKING, metal.SHORT_SIZES)
    startup_savings = [100 * (1 - b / a) for _, size, a, b, _ in linking if size == 0]
    sections.extend([
        "### Rift AOT and Metal on ARM64",
        f"""Each command parses one iteration count and prints one integer.
The table gives median elapsed milliseconds for {metal.ROUNDS} pairs per row.
Each pair runs both programs. The timer includes launch and exit.
A ratio above 1 means Metal took longer. A win means Rift finished first in a pair.

Both programs ran on one virtual CPU in the same ARM64 Linux VM on an Apple M3 Ultra.
Rift emitted C99 for GCC 12.2 with `-O3`. Metal generated a static ARM64 executable.
Compilation ran before timing. These integer loops do not measure `rift run`,
server workloads or the programs in Metal's Language Index.""",
        metal.table(loops),
        """#### Static linking control

We repeated the test with static linking for Rift. Metal used the same executables.
The two sessions ran separately. Compare programs within each session.""",
        metal.table(static),
        """#### Rift startup with static linking

This separate run paired two builds of each Rift program on ARM64 Linux.
The default build used dynamic linking. The other used `rift build --aot-c --static`.
Each row includes 32 pairs. Each build ran first in 16 pairs.
The zero-iteration rows measure launch, input parsing, output and exit.
Time saved is the reduction in median elapsed time relative to dynamic linking.
The modulo executable grew from 71,424 bytes to 703,880 bytes.
Compare times within this table. The Metal sessions ran separately.""",
        metal.linking_table(linking),
        """See the [paired startup samples](../bench/lang/metal/linking.csv).
Static linking needs a compatible C compiler and static libraries.""",
        """See the [programs and method](../bench/lang/metal/README.md),
[default samples](../bench/lang/metal/default.csv) and
[static samples](../bench/lang/metal/static.csv).
These results are separate from the main language rankings.""",
    ])
    metal_counts = dict(programs=len(metal.PROGRAMS),
                        staticSavings=round(median(startup_savings)),
                        short=sum(a > b for _, n, a, b, _ in loops if n == 1280),
                        long=sum(a < b for _, n, a, b, _ in loops if n == 10_000_000))
    doc = ROOT / "docs/scorecard.md"
    before, rest = doc.read_text().split(START)
    _, after = rest.split(END)
    after = paired_sections(after)
    head, rest = before.split("| Script startup |")
    _, tail = rest.split("| Diagnostics an agent can act on |")
    before = head + overview + "| Diagnostics an agent can act on |" + tail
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
    module += f"export const metalComparison = {json.dumps(metal_counts)};\n"
    module += f"export const applicationMs = {json.dumps(app_times)};\n"
    module += f"export const scriptCalls = {json.dumps(calls)};\n"
    module += f"export const logSeconds = {json.dumps(log_times)};\n"
    module += f"export const workerMs = {json.dumps(worker_times, indent=2)};\n"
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

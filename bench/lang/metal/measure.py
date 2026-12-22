"""Measure complete prebuilt commands. Run inside native Linux on ARM64."""
import argparse
import csv
import functools
import os
import platform
import random
import statistics
import subprocess
import sys
import time
from pathlib import Path

PROGRAMS = ("modulo", "random", "threshold", "bitmix", "branch", "lookup")
CODES = (8, 3, 11, 9, 10, 5, 15, 4, 12, 1, 14, 6, 2, 0, 7, 13)
SIZES = (0, 160, 1280, 25_000, 100_000, 1_000_000, 10_000_000)
ROUNDS = 32
LANGUAGES = ("rift", "metal")
LINKING = ("dynamic", "static")
SHORT_SIZES = (0, 1280)


def header(builds):
    return ["program", "iterations", "round", "first", *(b + "_ns" for b in builds), "answer"]


@functools.lru_cache(maxsize=None)
def reference(name, n):
    s = int(name == "random")
    for i in range(n):
        if name == "modulo":
            s = (s + i * 7) % 1000000007
        elif name == "random":
            s = (s * 48271 + i) % 2147483647
        elif name == "threshold":
            s = s - 5003 if s >= 5003 else s + i % 17
        elif name == "bitmix":
            s ^= i * 701 + 37
        elif name == "branch":
            s = s - i if s >= i else s + i
        elif name == "lookup":
            s = CODES[(s ^ i) & 15]
        else:
            raise ValueError(name)
    return f"{s}\n".encode()


def timed(name, n, lang, expected):
    cmd = [f"./{lang}-{name}", str(n)]
    start = time.perf_counter_ns()
    output = subprocess.check_output(cmd, stderr=subprocess.STDOUT)
    ns = time.perf_counter_ns() - start
    if output != expected:
        raise RuntimeError((cmd, expected, output))
    return ns


def measure(builds, sizes):
    if platform.machine() != "aarch64":
        raise RuntimeError("This build requires a native Linux ARM64 host")
    cpu = min(os.sched_getaffinity(0))
    os.sched_setaffinity(0, {cpu})
    print("Linux", platform.release(), "CPU", cpu, file=sys.stderr)
    jobs = [(p, n) for p in PROGRAMS for n in sizes]
    expected = {job: reference(*job) for job in jobs}
    langs = list(builds)
    # The timed sizes are even. Exercise odd sizes and small loop boundaries too.
    for name in PROGRAMS:
        for n in (1, 2, 3, 7, 15, 16, 17, 159, 1281, 4099, 9973):
            for lang in langs:
                timed(name, n, lang, reference(name, n))
    for job in jobs:
        for lang in langs:
            timed(*job, lang, expected[job])
    rng = random.Random(314159)
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(header(builds))
    for pair in range(ROUNDS // 2):
        rng.shuffle(jobs)
        for job in jobs:
            rng.shuffle(langs)
            for j, order in enumerate([langs, langs[::-1]]):
                times = {lang: timed(*job, lang, expected[job]) for lang in order}
                out.writerow([*job, pair * 2 + j, order[0], *(times[b] for b in builds),
                              int(expected[job])])


def samples(path, builds=LANGUAGES, sizes=SIZES):
    with Path(path).open() as f:
        reader = csv.DictReader(f)
        if reader.fieldnames != header(builds):
            raise ValueError("unexpected measurement columns")
        data = list(reader)
    left, right = (b + "_ns" for b in builds)
    if len(data) != len(sizes) * len(PROGRAMS) * ROUNDS:
        raise ValueError("incomplete measurement")
    result = []
    for name in PROGRAMS:
        for size in sizes:
            rows = [r for r in data if r["program"] == name and int(r["iterations"]) == size]
            if (sorted(int(r["round"]) for r in rows) != list(range(ROUNDS))
                    or any(int(r[k]) <= 0 for k in (left, right) for r in rows)
                    or {r["answer"] for r in rows} != {reference(name, size).decode().strip()}):
                raise ValueError((name, size))
            rows.sort(key=lambda r: int(r["round"]))
            for i in range(0, ROUNDS, 2):
                if {r["first"] for r in rows[i:i + 2]} != set(builds):
                    raise ValueError(f"Unbalanced order in {name} at {size}, round {i}")
            a, b = [statistics.median(int(r[k]) for r in rows) / 1e6
                    for k in (left, right)]
            wins = sum(int(r[left]) < int(r[right]) for r in rows)
            result.append((name, size, a, b, wins))
    return result


def table(rows):
    lines = ["| Program | Iterations | Rift ms | Metal ms | Metal / Rift | Rift wins |",
             "|---|---:|---:|---:|---:|---:|"]
    for name, size, a, b, wins in rows:
        lines.append(f"| {name} | {size:,} | {a:.4f} | {b:.4f} | {b/a:.2f} | {wins}/{ROUNDS} |")
    return "\n".join(lines)


def linking_table(rows):
    lines = ["| Program | Iterations | Dynamic ms | Static ms | Time saved |",
             "|---|---:|---:|---:|---:|"]
    for name, size, dynamic, static, _ in rows:
        saved = 1 - static / dynamic
        lines.append(f"| {name} | {size:,} | {dynamic:.4f} | {static:.4f} | {saved:.1%} |")
    return "\n".join(lines)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--linking", action="store_true", help="Compare dynamic and static Rift executables")
    parser.add_argument("csv", nargs="?", help="Read saved measurements instead of timing the programs")
    args = parser.parse_args()
    builds, sizes = (LINKING, SHORT_SIZES) if args.linking else (LANGUAGES, SIZES)
    if args.csv:
        render = linking_table if args.linking else table
        print(render(samples(args.csv, builds, sizes)))
    else:
        measure(builds, sizes)

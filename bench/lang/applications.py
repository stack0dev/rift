"""Measure fresh CLI and search processes. Verify each result before recording it."""

import argparse
import csv
import hashlib
import json
import math
import os
from pathlib import Path
import random
import re
import runpy
import signal
import subprocess
import tempfile
from unittest.mock import patch

from compare import HERE, measure, timed_out

ROOT = HERE.parents[1]
RIFT = ROOT / "target/release/rift"
SEARCH = ROOT / "tools/rift-search"
ROWS = 100_000
QUERIES = ["list push", "proof", "json text", "http request", "type type", "XYZabsent",
           "task spawn", "build wasm", "stop", "match", "function main", "rift run"] * 4
BUILDS = {"greet": ("source", "package", "cached"),
          "stations": ("source", "cached", "rift", "rust", "go"),
          "search": ("source", "cached", "rift", "rust", "go")}


def stations(folder):
    path = folder / "readings.txt"
    cities = {}
    rng = random.Random(321)
    with path.open("w") as file:
        for _ in range(ROWS):
            city = f"station-{rng.randrange(250):03}"
            t = rng.randint(-600, 600)
            print(f"{city};{t / 10:.1f}", file=file)
            cities.setdefault(city, []).append(t)
    expected = "\n".join(f"{c} {len(v)} {sum(v)} {min(v)} {max(v)}" for c, v in sorted(cities.items()))
    return [path], None, expected.encode()


def search(folder):
    path = folder / "guide.txt"
    lines = [re.sub("[^ -~]", " ", line) for line in (ROOT / "docs/guide.md").read_text().splitlines()]
    path.write_text("\n".join(lines) + "\n")
    queries = folder / "queries.txt"
    queries.write_text("\n".join(QUERIES) + "\n")
    reference = runpy.run_path(str(SEARCH / "check.py"))["reference"]
    return [path], queries, list(reference(lines, QUERIES, 10))


def validate(output, expected):
    if isinstance(expected, bytes):
        if output != expected:
            raise ValueError(f"Unexpected output: {output[:100]!r}")
        return output
    for raw, hits in zip(output.splitlines(), expected, strict=True):
        for hit, (line, score, text) in zip(json.loads(raw), hits, strict=True):
            if (hit["line"], hit["text"]) != (line, text) or not math.isclose(hit["score"], score, rel_tol=1e-12):
                raise ValueError(f"Unexpected search hit: {hit!r}")
    return json.dumps(expected).encode()


def commands(name, folder, package, args):
    if name == "greet":
        source = ROOT / "examples/greet"
    elif name == "search":
        source = SEARCH / "search.rift"
    else:
        source = HERE / "workloads/stations.rift"
    result = {"source": [RIFT, "run", source, "--", *args],
              "cached": [RIFT, "run", "--cached-aot", source, "--", *args]}
    if name == "greet":
        result["package"] = [package, "run", source, "--", *args]
    else:
        base = HERE / ("apps" if name == "search" else "workloads") / name
        for key, build in [
            ("rift", [RIFT, "build", source, "--aot-c"]),
            ("rust", ["rustc", "--edition=2024", "-O", base.with_suffix(".rs")]),
            ("go", ["go", "build", "-o", folder / "go", base.with_suffix(".go")]),
        ]:
            binary = folder / key
            subprocess.run(build if key == "go" else [*build, "-o", binary], check=True, timeout=120)
            result[key] = [binary, *args]
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--runs", default=9, type=int)
    parser.add_argument("--package", type=Path)
    args = parser.parse_args()
    if args.runs < 5:
        parser.error("Use at least five rounds")
    signal.signal(signal.SIGALRM, timed_out)
    rng = random.Random(813)
    with tempfile.TemporaryDirectory() as tmp, args.output.open("x", newline="") as file:
        folder = Path(tmp)
        package = args.package
        if not package:
            subprocess.run(["cargo", "build", "--release", "--locked", "--target-dir", folder / "dist"],
                           env=dict(os.environ, CARGO_PROFILE_RELEASE_STRIP="symbols"), cwd=ROOT, check=True)
            package = folder / "dist/release/rift"
        writer = csv.writer(file, lineterminator="\n")
        writer.writerow(["program", "round", "build", "cpu_ms", "wall_ms", "peak_bytes",
                         "executable_bytes", "cache_bytes", "first_ms", "answer_sha256"])
        for name, builds in BUILDS.items():
            params, stdin, expected = {"greet": lambda _: (["Ada"], None, b"Hello, Ada!"),
                                       "stations": stations, "search": search}[name](folder)
            cmds = commands(name, folder, package, params)
            home = folder / (name + "-home")
            home.mkdir(mode=0o700)
            with patch.dict(os.environ, HOME=str(home)):
                for trial in range(args.runs + 1):
                    for key in rng.sample(builds, len(builds)):
                        if stdin:
                            with stdin.open("rb") as input_file:
                                sample = measure(cmds[key], stdin=input_file)
                        else:
                            sample = measure(cmds[key])
                        output, cpu, wall, peak = sample
                        digest = hashlib.sha256(validate(output, expected)).hexdigest()
                        if not trial:
                            if key == "cached":
                                first = wall
                                cached, = (home / ".rift-run-cache").glob("*/program")
                            continue
                        writer.writerow([name, trial, key, f"{cpu:.6f}", f"{wall:.6f}", peak,
                                         cmds[key][0].stat().st_size, cached.stat().st_size if key == "cached" else 0,
                                         f"{first:.6f}" if key == "cached" and trial == 1 else "", digest])
                file.flush()
                print(name, args.runs, "rounds verified", flush=True)


if __name__ == "__main__":
    main()

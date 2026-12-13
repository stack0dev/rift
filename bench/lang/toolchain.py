"""Measure fresh compiler processes, static analysis, and concurrent record and replay."""

import argparse
import csv
import json
from pathlib import Path
import random
import shutil
import signal
import subprocess
import tempfile
import time

from compare import EXPECTED, HERE, PROGRAMS, measure, timed_out

ROOT = HERE.parents[1]
RIFT = ROOT / "target/release/rift"
RACE = ROOT / "bench/tasks/trace-channel-race"


def toolchain(folder, writer, runs):
    rng = random.Random(216)
    for name in PROGRAMS:
        src = HERE / "rift" / (name + ".rift")
        binary = folder / name
        for trial in range(runs + 1):
            for stage in rng.sample(["check", "build"], 2):
                cmd = [RIFT, "check", "--json", src] if stage == "check" else [
                    RIFT, "build", src, "--aot-c", "-o", binary]
                output, cpu, wall, peak = measure(cmd)
                if stage == "check":
                    info = json.loads(output)
                    if not info["ok"] or info["stops"]["fail"]:
                        raise ValueError(info)
                    stats = [info["stops"][k] for k in ("sites", "proved", "open")]
                    size = 0
                else:
                    actual = subprocess.check_output([binary], timeout=60).decode().rstrip("\r\n")
                    if actual != EXPECTED[name]:
                        raise ValueError(f"{name} returned {actual}")
                    stats = ["", "", ""]
                    size = binary.stat().st_size
                    binary.unlink()
                if trial:
                    writer.writerow([name, trial, stage, f"{cpu:.6f}", f"{wall:.6f}", peak, size, *stats])


def replay(folder, writer, runs):
    original = RACE / "rift"
    old_trace = original / "failing.trace"
    recorded = [json.loads(line) for line in old_trace.read_text().splitlines()]
    failure = "".join(e["args"][0] + "\n" for e in recorded if e.get("effect") == "print").encode()
    if b"BAL alice -165\n" not in failure:
        raise ValueError("The trace must reproduce the overdraft")
    project = folder / "fixed"
    project.mkdir()
    shutil.copy(original / "main.rift", project)
    shutil.copy(RACE / "solution/rift/pipeline.rift", project)
    expected = (RACE / "oracle/expected.txt").read_bytes()
    data = (RACE / "oracle/rift/input.txt").read_bytes()

    def execute(path, threads, flags, output, stdin=b""):
        start = time.monotonic_ns()
        got = subprocess.check_output([RIFT, "run", path, "--tasks", str(threads), *flags],
                                      input=stdin, timeout=30)
        elapsed = (time.monotonic_ns() - start) / 1e6
        if got != output:
            raise ValueError(f"{threads} threads, {flags}: unexpected output {got!r}")
        return elapsed

    for trial in range(runs + 1):
        trace = folder / f"{trial}.trace"
        results = {}
        for mode in (["live", "record"] if trial % 2 else ["record", "live"]):
            flags = [] if mode == "live" else ["--record", trace]
            results[mode] = execute(project, 4, flags, expected, data)
        for workers in (1, 4, 8):
            results[f"replay{workers}"] = execute(project, workers, ["--replay", trace], expected)
            results[f"fault{workers}"] = execute(original, workers, ["--replay", old_trace], failure)
        if trial:
            for mode, ms in results.items():
                writer.writerow(["race", trial, mode, "", f"{ms:.6f}", "",
                                 trace.stat().st_size if mode == "record" else 0, "", "", ""])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--runs", type=int, default=5)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("Choose at least one measured run")
    signal.signal(signal.SIGALRM, timed_out)
    with tempfile.TemporaryDirectory(prefix="rift-tools-") as tmp, args.output.open("x", newline="") as f:
        writer = csv.writer(f, lineterminator="\n")
        writer.writerow(("program", "round", "stage", "cpu_ms", "wall_ms", "peak_bytes",
                         "size_bytes", "sites", "proved", "open"))
        replay(Path(tmp), writer, args.runs)
        toolchain(Path(tmp), writer, args.runs)


if __name__ == "__main__":
    main()

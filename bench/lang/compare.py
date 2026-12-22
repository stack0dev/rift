"""Compare compiled programs on Unix. Run from any directory after cargo build --release."""

import argparse
import atexit
import csv
from functools import cache
import hashlib
import json
import math
import os
from pathlib import Path
import random
import signal
import statistics
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
PROGRAMS = "fib loop sieve wordfreq sort json strings trees nbody records".split()
TUNED = {
    "rust": {"loop", "sieve", "wordfreq", "sort", "json", "strings", "trees", "records"},
    "go": {"loop", "sieve", "wordfreq", "sort", "json", "trees", "records"},
}
EXPECTED = json.loads((HERE / "expected.json").read_text())
FIELDS = ("program", "round", "build", "cpu_ms", "wall_ms", "peak_bytes", "output")


def timed_out(signum, frame):
    raise TimeoutError("Benchmark exceeded its time limit")


@cache
def linux_launcher():
    folder = tempfile.TemporaryDirectory(prefix="rift-measure-")
    atexit.register(folder.cleanup)
    binary = Path(folder.name) / "measure"
    subprocess.run([os.getenv("CC") or "cc", "-O2", HERE / "measure_linux.c", "-o", binary],
                   check=True, timeout=60)
    return binary


def measure(command, timeout=120, *, stdin=None):
    # wait4 reports usage for this process only. RUSAGE_CHILDREN would keep
    # the largest resident set of all earlier compilers and programs.
    with tempfile.TemporaryFile() as output:
        if sys.platform == "linux":
            fd = output.fileno()
            stats = subprocess.check_output(
                [linux_launcher(), str(fd), str(timeout), *command],
                stdin=stdin, pass_fds=(fd,), timeout=timeout + 5
            )
            cpu_us, wall_ns, peak = map(int, stats.split())
            output.seek(0)
            return output.read().rstrip(b"\r\n"), cpu_us / 1000, wall_ns / 1e6, peak
        before = time.monotonic_ns()
        with subprocess.Popen(command, stdin=stdin, stdout=output) as child:
            signal.alarm(timeout)
            try:
                _, status, usage = os.wait4(child.pid, 0)
                child.returncode = os.waitstatus_to_exitcode(status)
            except TimeoutError:
                child.kill()
                raise
            finally:
                signal.alarm(0)
            elapsed_ms = (time.monotonic_ns() - before) / 1e6
            if child.returncode:
                raise subprocess.CalledProcessError(child.returncode, command)
        output.seek(0)
        cpu_ms = 1000 * (usage.ru_utime + usage.ru_stime)
        peak = usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024)
        return output.read().rstrip(b"\r\n"), cpu_ms, elapsed_ms, peak


def quartiles(values):
    return statistics.quantiles(values, method="inclusive")


def regression_percent(samples, build="rift", previous="baseline"):
    low, current, _ = quartiles(samples[build])
    _, baseline, high = quartiles(samples[previous])
    if low <= high:
        return 0
    return 100 * (current - baseline) / baseline


def compare(program, commands, runs, rng, writer, reference, digest=False, timeout=120, *, elapsed=False):
    samples = {key: [] for key in commands}
    expected = reference.encode()
    for trial in range(runs + 1):
        order = list(commands)
        rng.shuffle(order)
        for key in order:
            output, cpu, wall, peak = measure(commands[key], timeout)
            if digest:
                output = hashlib.sha256(output).hexdigest().encode()
            if output != expected:
                raise SystemExit(f"{program} mismatch, {key} gave {output!r}, expected {expected!r}")
            if trial:
                samples[key].append(wall if elapsed else cpu)
                writer.writerow((program, trial, key, f"{cpu:.6f}", f"{wall:.6f}", peak, output.decode()))
    values = "  ".join(f"{key} {statistics.median(times):.3f}" for key, times in samples.items())
    print(f"{program:10} {values}", flush=True)
    return samples


def runner_options(parser):
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--rift", type=Path, default=HERE.parents[1] / "target/release/rift")
    parser.add_argument("--runs", type=int, default=21)
    parser.add_argument("--output", type=Path, required=True)


def compare_runners(parser, args, cases, *, seed, digests=()):
    """Measure the same source in two native runners. Start a process for each sample."""
    if args.runs < 1:
        parser.error("Choose at least one measured run")
    signal.signal(signal.SIGALRM, timed_out)
    rng = random.Random(seed)
    with args.output.open("x", newline="") as output:
        writer = csv.writer(output, lineterminator="\n")
        writer.writerow(FIELDS)
        for name, inputs, expected in cases:
            commands = {
                key: [exe, "run", "--native", "typed", *inputs]
                for key, exe in [("baseline", args.baseline), ("rift", args.rift)]
            }
            compare(name, commands, args.runs, rng, writer, expected,
                    digest=name in digests)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rift", type=Path, default=HERE.parents[1] / "target/release/rift")
    parser.add_argument("--baseline", type=Path, help="Also measure an older Rift executable")
    parser.add_argument("--fail-regression", type=float, metavar="PERCENT",
                        help="Check CPU increases against --baseline for AOT and any requested source runs")
    parser.add_argument("--source", action="store_true", help="Also time rift run including compilation")
    parser.add_argument("--scripts", action="store_true", help="Include Node and Python")
    parser.add_argument("--tuned", action="store_true", help="Include tuned Rust and Go alternatives")
    parser.add_argument("--checked", action="store_true", help="Also build Rust with overflow checks")
    parser.add_argument("--runs", type=int, default=9)
    parser.add_argument("--output", type=Path, required=True, help="New CSV file for raw timings")
    parser.add_argument("--program", choices=PROGRAMS, action="append")
    args = parser.parse_args()
    if args.program and len(set(args.program)) != len(args.program):
        parser.error("Specify each program once")
    if args.runs < 1:
        parser.error("Choose at least one measured run")
    if args.fail_regression is not None and (
        not args.baseline or args.runs < 5 or not math.isfinite(args.fail_regression) or args.fail_regression < 0
    ):
        parser.error("--fail-regression needs a nonnegative percentage, --baseline, and at least five runs")
    regressions = []
    signal.signal(signal.SIGALRM, timed_out)
    rng = random.Random(8197)
    for cmd in (["rustc", "--version"], ["go", "version"], [os.getenv("CC") or "cc", "--version"]):
        version = subprocess.check_output(cmd, text=True, timeout=15)
        print(version.splitlines()[0], file=sys.stderr)
    if args.scripts:
        print(subprocess.check_output(["node", "--version"], text=True, timeout=15).strip(), file=sys.stderr)
        print(sys.version.split()[0], file=sys.stderr)
    with tempfile.TemporaryDirectory(prefix="rift-compare-") as directory, args.output.open("x", newline="") as file:
        dest = Path(directory)
        writer = csv.writer(file, lineterminator="\n")
        writer.writerow(FIELDS)
        subprocess.run(["go", "build", "-o", dest / "go", "."], cwd=HERE / "go", check=True, timeout=180)
        if args.tuned:
            subprocess.run(["go", "build", "-o", dest / "goTuned", "./tuned"],
                           cwd=HERE / "go", check=True, timeout=180)
        print(f"Median CPU milliseconds per process over {args.runs} runs")
        for name in args.program or PROGRAMS:
            src = HERE / "rift" / (name + ".rift")
            commands = {}
            for key, compiler in (("rift", args.rift), ("baseline", args.baseline)):
                if compiler:
                    subprocess.run([compiler, "build", src, "--aot-c", "-o", dest / key],
                                   check=True, stdout=sys.stderr, timeout=180)
                    commands[key] = [dest / key]
            rust = ["rust", "rust-checked"] if args.checked else ["rust"]
            if args.tuned and name in TUNED["rust"]:
                rust.append("rustTuned")
            for key in rust:
                sources = HERE / "rs" / ("tuned" if key == "rustTuned" else "")
                flags = ["-C", "overflow-checks=on"] if key == "rust-checked" else []
                subprocess.run(["rustc", "--edition", "2021", "-C", "opt-level=3", "-C", "target-cpu=native",
                                *flags, sources / (name + ".rs"), "-o", dest / key], check=True, timeout=180)
                commands[key] = [dest / key]
            commands["go"] = [dest / "go", name]
            if args.tuned and name in TUNED["go"]:
                commands["goTuned"] = [dest / "goTuned", name]
            if args.source:
                commands["source"] = [args.rift, "run", src]
                if args.baseline:
                    commands["sourceBaseline"] = [args.baseline, "run", src]
            if args.scripts:
                stem = "json_bench" if name == "json" else name
                commands["node"] = ["node", HERE / "js" / (stem + ".js")]
                commands["python"] = [sys.executable, HERE / "py" / (stem + ".py")]
            samples = compare(name, commands, args.runs, rng, writer, EXPECTED[name])
            file.flush()
            if args.fail_regression is not None:
                pairs = [("AOT", "rift", "baseline")]
                if args.source:
                    pairs.append(("rift run", "source", "sourceBaseline"))
                for mode, build, previous in pairs:
                    increase = regression_percent(samples, build, previous)
                    if increase > args.fail_regression:
                        regressions.append(f"{mode} {name} +{increase:.2f}%")
    if regressions:
        raise SystemExit("CPU regression: " + ", ".join(regressions))


if __name__ == "__main__":
    main()

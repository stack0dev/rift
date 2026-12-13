"""Compare compiled programs on Unix. Run from any directory after cargo build --release."""

import argparse
import csv
from pathlib import Path
import random
import os
import signal
import statistics
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
PROGRAMS = "fib loop sieve wordfreq sort json strings trees nbody records".split()


def timed_out(signum, frame):
    raise TimeoutError("Benchmark exceeded 120 seconds")


def measure(command):
    # wait4 reports usage for this process only. RUSAGE_CHILDREN would keep
    # the largest resident set of all earlier compilers and programs.
    with tempfile.TemporaryFile() as output:
        before = time.monotonic_ns()
        with subprocess.Popen(command, stdout=output) as child:
            signal.alarm(120)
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


def compare(program, commands, runs, rng, writer):
    samples = {key: [] for key in commands}
    expected = None
    for trial in range(runs + 1):
        order = list(commands)
        rng.shuffle(order)
        for key in order:
            output, cpu, wall, peak = measure(commands[key])
            if expected is None:
                expected = (key, output)
            if output != expected[1]:
                raise SystemExit(f"{program} mismatch, {key} gave {output!r}, {expected[0]} gave {expected[1]!r}")
            if trial:
                samples[key].append(cpu)
                writer.writerow((program, trial, key, f"{cpu:.6f}", f"{wall:.6f}", peak, output.decode()))
    values = "  ".join(f"{key} {statistics.median(times):.3f}" for key, times in samples.items())
    print(f"{program:10} {values}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rift", type=Path, default=HERE.parents[1] / "target/release/rift")
    parser.add_argument("--baseline", type=Path, help="Also compile with an older Rift executable")
    parser.add_argument("--source", action="store_true", help="Also time rift run including compilation")
    parser.add_argument("--scripts", action="store_true", help="Include Node and Python")
    parser.add_argument("--checked", action="store_true", help="Also build Rust with overflow checks")
    parser.add_argument("--runs", type=int, default=9)
    parser.add_argument("--output", type=Path, required=True, help="New CSV file for raw timings")
    parser.add_argument("--program", choices=PROGRAMS, action="append")
    args = parser.parse_args()
    if args.program and len(set(args.program)) != len(args.program):
        parser.error("Specify each program once")
    if args.runs < 1:
        parser.error("Choose at least one measured run")
    signal.signal(signal.SIGALRM, timed_out)
    rng = random.Random(8197)
    for cmd in (["rustc", "--version"], ["go", "version"], ["cc", "--version"]):
        version = subprocess.check_output(cmd, text=True, timeout=15)
        print(version.splitlines()[0], file=sys.stderr)
    if args.scripts:
        print(subprocess.check_output(["node", "--version"], text=True, timeout=15).strip(), file=sys.stderr)
        print(sys.version.split()[0], file=sys.stderr)
    with tempfile.TemporaryDirectory(prefix="rift-compare-") as directory, args.output.open("x", newline="") as file:
        dest = Path(directory)
        writer = csv.writer(file, lineterminator="\n")
        writer.writerow(("program", "round", "build", "cpu_ms", "wall_ms", "peak_bytes", "output"))
        subprocess.run(["go", "build", "-o", dest / "go", "."], cwd=HERE / "go", check=True, timeout=180)
        print(f"Median CPU milliseconds per process over {args.runs} runs")
        for name in args.program or PROGRAMS:
            src = HERE / "rift" / (name + ".rift")
            commands = {}
            for key, compiler in (("rift", args.rift), ("baseline", args.baseline)):
                if compiler:
                    subprocess.run([compiler, "build", src, "--aot-c", "-o", dest / key],
                                   check=True, stdout=sys.stderr, timeout=180)
                    commands[key] = [dest / key]
            for key in (["rust", "rust-checked"] if args.checked else ["rust"]):
                flags = ["-C", "overflow-checks=on"] if key == "rust-checked" else []
                subprocess.run(["rustc", "--edition", "2021", "-C", "opt-level=3", "-C", "target-cpu=native",
                                *flags, HERE / "rs" / (name + ".rs"), "-o", dest / key], check=True, timeout=180)
                commands[key] = [dest / key]
            commands["go"] = [dest / "go", name]
            if args.source:
                commands["source"] = [args.rift, "run", src]
            if args.scripts:
                stem = "json_bench" if name == "json" else name
                commands["node"] = ["node", HERE / "js" / (stem + ".js")]
                commands["python"] = [sys.executable, HERE / "py" / (stem + ".py")]
            compare(name, commands, args.runs, rng, writer)
            file.flush()


if __name__ == "__main__":
    main()

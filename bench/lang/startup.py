"""Measure a new process that reads one argument and prints a greeting."""

import argparse
import csv
from pathlib import Path
import random
import signal
from statistics import median
import sys
import tempfile

from compare import FIELDS, HERE, measure, timed_out

ROOT = HERE.parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rift", type=Path, default=ROOT / "target/release/rift")
    parser.add_argument("--runs", type=int, default=31)
    parser.add_argument("--output", type=Path, required=True, help="New CSV file for raw timings")
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("Choose at least one measured run")
    signal.signal(signal.SIGALRM, timed_out)
    rng = random.Random(413)
    script = ROOT / "examples/greet"
    body = script.read_text().split("\n", 1)[1]
    run = [args.rift, "run", "--native", "typed"]
    with tempfile.TemporaryDirectory(prefix="rift-startup-") as folder:
        module = Path(folder) / "greet.rift"
        module.write_text("module greet\nfunction main() -> Unit effects { io, env } {\n" + body + "\n}\n")
        commands = {
            "inline": [*run, "-e", body, "--", "Ada"],
            "file": [*run, script, "--", "Ada"],
            "stdin": [*run, "-", "--", "Ada"],
            "module": [*run, module, "--", "Ada"],
            "node": ["node", "-e", 'for (const n of process.argv.slice(1)) console.log(`Hello, ${n}!`)', "Ada"],
            "python": [sys.executable, "-c", 'import sys\nfor n in sys.argv[1:]: print(f"Hello, {n}!")', "Ada"],
        }
        times = {name: [] for name in commands}
        with args.output.open("x", newline="") as file, script.open("rb") as source:
            writer = csv.writer(file, lineterminator="\n")
            writer.writerow(FIELDS)
            for trial in range(args.runs + 1):
                for name in rng.sample(list(commands), len(commands)):
                    if name == "stdin":
                        source.seek(0)
                    output, cpu, wall, peak = measure(
                        commands[name], stdin=source if name == "stdin" else None
                    )
                    if output != b"Hello, Ada!":
                        raise SystemExit(f"{name} returned {output!r}")
                    if trial:
                        times[name].append(wall)
                        writer.writerow(("greet", trial, name, f"{cpu:.6f}", f"{wall:.6f}",
                                         peak, output.decode()))
    for name, samples in times.items():
        print(f"{name:8} median elapsed {median(samples):.3f} ms")


if __name__ == "__main__":
    main()

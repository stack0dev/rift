"""Compare fixed and input-dependent sums in two builds of rift run."""

import argparse
import csv
from pathlib import Path
import random
import signal
import tempfile

from compare import EXPECTED, FIELDS, HERE, compare, timed_out
from extended import fixture


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--rift", type=Path, default=HERE.parents[1] / "target/release/rift")
    parser.add_argument("--runs", type=int, default=31)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("Choose at least one measured run")
    signal.signal(signal.SIGALRM, timed_out)
    rng = random.Random(247)
    with tempfile.TemporaryDirectory(prefix="rift-series-") as folder:
        paths, weighted = fixture("weighted", Path(folder), None)
        n = 50_000_013
        linear = 17 + n * 150_000_038 - 3 * n * (n - 1) // 2 + n
        programs = [
            ("loop", HERE / "rift/loop.rift", [], EXPECTED["loop"]),
            ("linear", HERE / "controls/linear.rift", [], str(linear)),
            ("weighted", HERE / "workloads/weighted.rift", ["--", *paths], weighted),
        ]
        with args.output.open("x", newline="") as output:
            writer = csv.writer(output, lineterminator="\n")
            writer.writerow(FIELDS)
            for name, path, inputs, expected in programs:
                commands = {
                    key: [exe, "run", "--native", "typed", path, *inputs]
                    for key, exe in [("baseline", args.baseline), ("rift", args.rift)]
                }
                compare(name, commands, args.runs, rng, writer, expected)


if __name__ == "__main__":
    main()

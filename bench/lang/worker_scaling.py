"""Compare equal work across worker limits in Rift, Go and Rust."""

import argparse
import csv
import math
from pathlib import Path
import random
import signal
import subprocess
import tempfile

from compare import FIELDS, HERE, compare, regression_percent, runner_options, timed_out

WORKERS = (1, 2, 4, 8, 16, 28)
SUITE = HERE / "scaling"
CHANNELS = ("independent-unbuffered", "shared-unbuffered",
            "independent-buffered", "shared-buffered")
ROUNDS = 9


def cases():
    # Compute the checksum by modular exponentiation, independently of the loops.
    modulus = 2147483647
    factor = pow(48271, 250000, modulus)
    checksum = str(sum(seed * factor % modulus for seed in range(1, 113)))
    for workers in WORKERS:
        yield "compute", workers, checksum
    for channel in CHANNELS:
        total = 40000 if channel.endswith("-unbuffered") else 400000
        for workers in WORKERS:
            yield channel, workers, str(total * (total - 1) // 2)


def builds(case, workers):
    # The Rust channel test always uses four native producers and four readers.
    keys = ["baseline", "rift", "go"]
    if case == "compute" or workers == 8:
        keys.append("rust")
    return keys


def commands(case, workers, args, folder):
    count = str(workers)
    compute = case == "compute"
    name = "compute" if compute else "channels"
    program = SUITE / "compute.rift" if compute else HERE / "controls/contention.rift"
    params = [count] if compute else case.split("-")
    cmd = ["run", "--native", "typed", "--tasks", count, program, "--", *params]
    runners = {
        "baseline": [args.baseline, *cmd],
        "rift": [args.rift, *cmd],
        "go": [folder / f"{name}-go", *([] if compute else [count]), *params],
        "rust": [folder / f"{name}-rust", *params],
    }
    return {key: runners[key] for key in builds(case, workers)}


def run_cases(args, folder, writer):
    rng = random.Random(819)
    regressions = []
    print("Median elapsed time in ms")
    for case, workers, expected in cases():
        name = f"{case}-{workers}"
        samples = compare(name, commands(case, workers, args, folder), args.runs, rng,
                          writer, expected, elapsed=True)
        if args.fail_regression is not None:
            increase = regression_percent(samples)
            if increase > args.fail_regression:
                regressions.append(f"{name} +{increase:.2f}%")
    if regressions:
        raise SystemExit("Elapsed time regression: " + ", ".join(regressions))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    parser.set_defaults(runs=ROUNDS)
    parser.add_argument("--fail-regression", type=float, metavar="PERCENT",
                        help="Fail on separated increases in median elapsed time against the baseline")
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("Choose at least one measured run")
    if args.fail_regression is not None and (
        args.runs < 5 or not math.isfinite(args.fail_regression) or args.fail_regression < 0
    ):
        parser.error("--fail-regression needs a nonnegative percentage and at least five runs")
    signal.signal(signal.SIGALRM, timed_out)
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        for name in ("compute", "channels"):
            subprocess.run(["go", "build", "-o", folder / f"{name}-go", SUITE / f"{name}.go"],
                           check=True, timeout=120)
            subprocess.run(["rustc", "+nightly", "--edition", "2024", "-O", "-C", "target-cpu=native",
                            SUITE / f"{name}.rs", "-o", folder / f"{name}-rust"], check=True, timeout=120)
        with args.output.open("x", newline="") as stream:
            writer = csv.writer(stream, lineterminator="\n")
            writer.writerow(FIELDS)
            run_cases(args, folder, writer)


if __name__ == "__main__":
    main()

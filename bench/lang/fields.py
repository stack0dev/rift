"""Compare split loops and control programs in two builds of rift run."""

import argparse
import csv
from pathlib import Path
import random
import signal
import tempfile

from compare import EXPECTED, FIELDS, HERE, compare, timed_out
from extended import SOURCES, fixture


def programs(folder):
    for name in ("stations", "stationsWide", "events"):
        paths, expected = fixture(name, folder, None)
        source = HERE / "workloads" / (SOURCES.get(name, name) + ".rift")
        yield name, [source, "--", *paths], expected
    for name in ("wordfreq", "json", "records", "strings"):
        yield name, [HERE / "rift" / (name + ".rift")], EXPECTED[name]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--rift", type=Path, default=HERE.parents[1] / "target/release/rift")
    parser.add_argument("--runs", type=int, default=21)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("Choose at least one measured run")
    signal.signal(signal.SIGALRM, timed_out)
    rng = random.Random(457)
    with tempfile.TemporaryDirectory(prefix="rift-fields-") as folder:
        with args.output.open("x", newline="") as output:
            writer = csv.writer(output, lineterminator="\n")
            writer.writerow(FIELDS)
            for name, inputs, expected in programs(Path(folder)):
                commands = {
                    key: [exe, "run", "--native", "typed", *inputs]
                    for key, exe in [("baseline", args.baseline), ("rift", args.rift)]
                }
                compare(name, commands, args.runs, rng, writer, expected,
                        digest=name.startswith("stations"))


if __name__ == "__main__":
    main()

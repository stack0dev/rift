"""Compare split loops or JSON workloads in two builds of rift run."""

import argparse
import csv
import json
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


def json_programs(folder):
    source = HERE / "workloads/events.rift"
    paths, expected = fixture("events", folder, None)
    yield "events", [source, "--", *paths], expected

    n = 50_000
    reference = f"{n} {n * (n - 1) // 2}"
    shapes = {
        "tiny": lambda i: {"id": i},
        "unique": lambda i: {"id": i, f"key{i}": f"different{i}", f"more{i}": i},
        "escaped": lambda i: {"id": i, 'a\\b"c': "some\ntext", "city": "東京", "space": "\t" * 30},
        "long": lambda i: {"id": i, "name": "event", "text": "🐟" * 88, "tags": [1, 2, 3]},
        "many": lambda i: {"id": i, **{f"key{j}": j for j in range(13)}},
        "nested": lambda i: {"id": i, "value": [{"level": [{"active": False, "name": "short"}, None]}]},
    }
    for name, make in shapes.items():
        path = folder / f"{name}.jsonl"
        with path.open("w", encoding="utf-8") as output:
            for i in range(n):
                output.write(json.dumps(make(i), ensure_ascii=False) + "\n")
        yield name, [source, "--", path], reference
    yield "json", [HERE / "rift/json.rift"], EXPECTED["json"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--rift", type=Path, default=HERE.parents[1] / "target/release/rift")
    parser.add_argument("--json", action="store_true", help="Measure JSON lines and a document round trip")
    parser.add_argument("--runs", type=int, default=21)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("Choose at least one measured run")
    signal.signal(signal.SIGALRM, timed_out)
    rng = random.Random(457)
    cases = json_programs if args.json else programs
    with tempfile.TemporaryDirectory(prefix="rift-fields-") as folder:
        with args.output.open("x", newline="") as output:
            writer = csv.writer(output, lineterminator="\n")
            writer.writerow(FIELDS)
            for name, inputs, expected in cases(Path(folder)):
                commands = {
                    key: [exe, "run", "--native", "typed", *inputs]
                    for key, exe in [("baseline", args.baseline), ("rift", args.rift)]
                }
                compare(name, commands, args.runs, rng, writer, expected,
                        digest=name.startswith("stations"))


if __name__ == "__main__":
    main()

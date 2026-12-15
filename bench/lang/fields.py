"""Compare split loops or JSON workloads in two builds of rift run."""

import argparse
import json
from pathlib import Path
import tempfile

from compare import EXPECTED, HERE, compare_runners, runner_options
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
    runner_options(parser)
    parser.add_argument("--json", action="store_true", help="Measure JSON lines and a document round trip")
    args = parser.parse_args()
    cases = json_programs if args.json else programs
    with tempfile.TemporaryDirectory(prefix="rift-fields-") as folder:
        compare_runners(parser, args, cases(Path(folder)), seed=457,
                        digests={"stations", "stationsWide"})


if __name__ == "__main__":
    main()

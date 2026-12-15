"""Compare parsing and writing complete JSON documents and reading event streams."""

import argparse
import hashlib
import json
from pathlib import Path
import tempfile

from compare import HERE, compare_runners, runner_options
from fields import json_programs


DOCUMENTS = {
    "labels": lambda i: ["café", True, None, i % 2],
    "status": lambda i: {"city": "東京", "active": i % 2 == 0, "tags": ["a", "b"]},
    "numbers": lambda i: [i, i + 1, i / 4],
    "objects": lambda i: {"id": i, "name": f"item {i}"},
    "strings": lambda i: {"id": i, "text": "*" * 60, "flag": i % 2 == 0},
}


def programs(folder):
    for name, make in DOCUMENTS.items():
        path = folder / f"{name}.json"
        text = json.dumps([make(i) for i in range(50000)], ensure_ascii=False, separators=(",", ":"))
        path.write_text(text, encoding="utf-8")
        digest = hashlib.sha256(text.encode()).hexdigest()
        yield name, [HERE / "controls/json_document.rift", "--", path], digest
    yield from json_programs(folder)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rift-json-") as folder:
        compare_runners(parser, args, programs(Path(folder)), seed=223, digests=DOCUMENTS)


if __name__ == "__main__":
    main()

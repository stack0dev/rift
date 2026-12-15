"""Compare TOML parsing and JSON output. Requires Python 3.11 or later."""

import argparse
import hashlib
import json
from pathlib import Path
import tempfile
import tomllib

from compare import HERE, compare_runners, runner_options


def documents():
    yield "tiny", 'name = "rift"\n'
    for n in (256, 1024, 4096):
        yield f"flat{n}", "".join(f"k{i} = {i}\n" for i in range(n))
    for name, header, row in [
        ("section", "[section]\n", "k{i} = {i}\n"),
        ("dotted", "", "group.k{i} = {i}\n"),
        ("headers", "", "[pkg{i}]\nid = {i}\n"),
        ("array", "", "[[products]]\nid = {i}\n"),
        ("inline", "", "k{i} = {{ id = {i}, color = 'red' }}\n"),
        ("nested", "", "[[a.b]]\nid = {i}\n[a.b.meta]\nactive = true\n"),
    ]:
        yield name, header + "".join(row.format(i=i) for i in range(1024))


def programs(folder):
    for name, text in documents():
        path = folder / f"{name}.toml"
        path.write_text(text, encoding="utf-8")
        data = json.dumps(tomllib.loads(text), separators=(",", ":"))
        expected = hashlib.sha256(data.encode()).hexdigest()
        yield name, [HERE / "controls/toml.rift", "--", path], expected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rift-toml-") as folder:
        cases = list(programs(Path(folder)))
        compare_runners(parser, args, cases, seed=429, digests={name for name, _, _ in cases})


if __name__ == "__main__":
    main()

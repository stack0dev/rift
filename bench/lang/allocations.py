"""Measure temporary values and idle channels in two native runners."""

import argparse
from pathlib import Path
import tempfile

from compare import EXPECTED, HERE, compare_runners, runner_options


def programs(folder):
    # Each helper has list accesses and no loop. Compile 256 helpers for
    # one call each to make analysis cost visible in a fresh process.
    path = folder / "access.rift"
    source = ["module access"]
    for i in range(256):
        source.append(f"function read_{i}(xs: List<I64>) -> I64 {{ return xs[0] + xs[1] + {i} }}")
    source.append("function main() -> Unit effects { io } { var total = 0")
    source.extend(f"  total += read_{i}([1, 2])" for i in range(256))
    source.append("  print(text_of_int(total)) }")
    path.write_text("\n".join(source), encoding="utf-8")
    yield "access", [path], str(sum(i + 3 for i in range(256)))

    for name, answer in [
        ("transient", "500001500000"),
        ("wrapped", "499999500000"),
        ("idle_channels", "42"),
        ("handoff", "4999950000"),
        ("spawns", "1249975000"),
    ]:
        yield name, [HERE / "controls" / (name + ".rift")], answer
    for name in ["trees", "records", "json"]:
        yield name, [HERE / "rift" / (name + ".rift")], EXPECTED[name]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    with tempfile.TemporaryDirectory(prefix="rift-access-") as folder:
        compare_runners(parser, parser.parse_args(), programs(Path(folder)), seed=815)


if __name__ == "__main__":
    main()

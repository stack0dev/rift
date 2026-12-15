"""Compare loops over character positions in two native runners."""

import argparse
from pathlib import Path
import tempfile

from compare import HERE, compare_runners, runner_options


def programs(folder):
    source = HERE / "controls/indices.rift"
    for name, unit, size, mode in [
        ("small", "aé界🙂", 32, "walk"),
        ("ascii", "abcd", 32768, "walk"),
        ("asciiLarge", "abcd", 1048576, "walk"),
        ("asciiBack", "abcd", 1048576, "reverse"),
        ("forward", "aé界🙂", 16384, "walk"),
        ("reverse", "aé界🙂", 16384, "reverse"),
        ("random", "aé界🙂", 16384, "pick"),
        ("find", "aé界🙂", 16384, "find"),
        ("sparse", "a" + "x" * 30 + "é", 16384, "walk"),
    ]:
        data = unit * (size // len(unit))
        path = folder / name
        path.write_text(data, encoding="utf-8")
        if mode == "reverse":
            data = data[::-1]
        if mode == "pick":
            data = "".join(data[i * 12347 % size] for i in range(size))
        expected = sum(i for i, c in enumerate(data) if c == "a")
        yield name, [source, "--", path, mode], str(expected)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rift-positions-") as folder:
        compare_runners(parser, args, programs(Path(folder)), seed=747)


if __name__ == "__main__":
    main()

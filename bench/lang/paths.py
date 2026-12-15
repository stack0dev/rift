"""Compare path operations in two builds of rift run."""

import argparse
import hashlib
from pathlib import Path
import posixpath
import tempfile

from compare import EXPECTED, HERE, compare_runners, runner_options


CASES = {
    "files": ("", 50_000),
    "short": ("src/lib/", 50_000),
    "deep": ("src/" * 96, 3_000),
    "unicode": ("文書/été/" * 48, 3_000),
}


def programs(folder):
    for name, (prefix, count) in CASES.items():
        path = folder / f"{name}.txt"
        expected = hashlib.sha256()
        with path.open("w", encoding="utf-8") as output:
            for i in range(count):
                filename = f"{prefix}file{i}.tar.gz"
                output.write(filename + "\n")
                parent, base = posixpath.split(filename)
                ext = posixpath.splitext(base)[1][1:]
                if i:
                    expected.update(b"\n")
                expected.update(f"{parent or '.'}\t{base}\t{ext}".encode())
        yield name, [HERE / "controls/paths.rift", "--", path], expected.hexdigest()
    yield "strings", [HERE / "rift/strings.rift"], EXPECTED["strings"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rift-paths-") as folder:
        compare_runners(parser, args, programs(Path(folder)), seed=946, digests=CASES)


if __name__ == "__main__":
    main()

"""Compare the CPU cost and peak memory of file reads in two native runners."""

import argparse
from pathlib import Path
import tempfile

from compare import HERE, compare_runners, runner_options
from extended import SOURCES, fixture


def programs(folder):
    source = HERE / "controls/read_file.rift"
    mib = 1024 * 1024
    for name, mode, block, copies, length in [
        ("small", "text", b"a", 4096, 4096),
        ("ascii", "text", b"a" * 1024, 32 * 1024, 32 * mib),
        ("unicode", "text", "a界🦀".encode(), 4 * mib, 12 * mib),
        ("binary", "bytes", bytes(range(256)), 128 * 1024, 32 * mib),
    ]:
        path = folder / name
        path.write_bytes(block * copies)
        yield name, [source, "--", path, mode], str(length)

    for name in ("events", "stationsWide", "image", "rle"):
        paths, expected = fixture(name, folder, None)
        source = HERE / "workloads" / (SOURCES.get(name, name) + ".rift")
        yield name, [source, "--", *paths], expected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rift-input-") as folder:
        compare_runners(parser, args, programs(Path(folder)), seed=463, digests={"stationsWide"})


if __name__ == "__main__":
    main()

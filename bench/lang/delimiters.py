"""Compare byte searches, binary splits and text fields in two native runners."""

import argparse
from pathlib import Path
import tempfile

from compare import HERE, compare_runners, runner_options
from fields import row_programs


def binary_programs(folder):
    for name, block, count, mode in [
        ("byte", b"\xff" * 255 + b"\n", 65536, "byte"),
        ("pair", b"\x00" * 254 + b"\r\n", 65536, "pair"),
        ("short", b"ab\x00cd\r\n", 250000, "pair"),
        ("absent", b"\xff" * 1024, 16384, "::"),
        ("fields", b"ab\x00cd::", 150000, "::"),
        ("partial", b"abacxababx", 150000, "ababx"),
        ("fallback", b"ab" * 128, 16384, "abababababaxab"),
        ("repeat", b"ab" * 128, 16384, "ababababababx"),
    ]:
        data = block * count
        path = folder / name
        path.write_bytes(data)
        if mode in ("byte", "pair"):
            needle = b"\n" if mode == "byte" else b"\r\n"
            assert block.count(needle) == 1
            expected = sum(i * len(block) + block.index(needle) for i in range(count))
        else:
            expected = sum(i * (len(part) + 1) for i, part in enumerate(data.split(mode.encode()), 1))
        yield name, [path, mode], str(expected)


def programs(folder):
    for name, inputs, expected in binary_programs(folder):
        yield name, [HERE / "controls/delimiters.rift", "--", *inputs], expected
    for case in row_programs(folder):
        if case[0] in ("stationsWide", "wordfreq", "rows", "longRows"):
            yield case


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rift-delimiters-") as folder:
        compare_runners(parser, args, programs(Path(folder)), seed=724, digests={"stationsWide"})


if __name__ == "__main__":
    main()

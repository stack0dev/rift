"""Compare decimal output in two native runners."""

import argparse
import hashlib

from compare import EXPECTED, HERE, compare_runners, runner_options

CASES = [
    ("whole", "text", 1),
    ("cents", "text", 100),
    ("four", "text", 10000),
    ("sevenths", "text", 7),
    ("fixed", "fixed", 8),
    ("round", "fixed", 1000),
    ("array", "json", 100),
    ("precise", "json", 7),
]


def programs():
    source = HERE / "controls/decimals.rift"
    for name, mode, divisor in CASES:
        values = (i / divisor for i in range(-100000, 100000))
        if mode == "fixed":
            parts = (format(x, ".2f") for x in values)
            text = "\n".join("0.00" if part == "-0.00" else part for part in parts)
        elif mode == "json":
            text = "[" + ",".join(map(repr, values)) + "]"
        else:
            text = "\n".join(map(repr, values))
        digest = hashlib.sha256(text.encode()).hexdigest()
        yield name, [source, "--", mode, str(divisor)], digest
    for name in ("json", "nbody", "strings"):
        yield name, [HERE / "rift" / (name + ".rift")], EXPECTED[name]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    args = parser.parse_args()
    compare_runners(parser, args, programs(), seed=415, digests={name for name, _, _ in CASES})


if __name__ == "__main__":
    main()

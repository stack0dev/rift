"""Compare two Rift native runners on all ten core programs."""

import argparse

from compare import EXPECTED, HERE, PROGRAMS, compare_runners, runner_options


def programs():
    for name in PROGRAMS:
        yield name, [HERE / "rift" / f"{name}.rift"], EXPECTED[name]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    compare_runners(parser, parser.parse_args(), programs(), seed=9011)

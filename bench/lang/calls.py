"""Compare calls to local functions and list callbacks in two builds of rift run."""

import argparse

from compare import EXPECTED, HERE, compare_runners, runner_options


def programs():
    for name, expected in [
        ("local", "3500000"),
        ("captured", "1250000"),
        ("searches", "499999"),
        ("escape", "2500000"),
    ]:
        yield name, [HERE / "controls" / (name + ".rift")], expected
    yield "records", [HERE / "rift/records.rift"], EXPECTED["records"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    args = parser.parse_args()
    compare_runners(parser, args, programs(), seed=683)


if __name__ == "__main__":
    main()

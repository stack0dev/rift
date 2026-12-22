"""Measure native channel operations and check every result in two Rift builds."""

import argparse

from compare import EXPECTED, HERE, compare_runners, runner_options


def programs():
    controls = HERE / "controls"
    yield "handoff", [controls / "handoff.rift"], "4999950000"
    for mode, count in [("rendezvous", 20000), ("single", 50000), ("buffered", 500000)]:
        for tasks in (1, 2):
            inputs = ["--tasks", str(tasks), controls / "transfer.rift", "--", mode]
            yield mode + str(tasks), inputs, str(count * (count - 1) // 2)
    for name in ("records", "trees"):
        yield name, [HERE / "rift" / (name + ".rift")], EXPECTED[name]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    compare_runners(parser, parser.parse_args(), programs(), seed=817)


if __name__ == "__main__":
    main()

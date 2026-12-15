"""Compare range loops and scalar list construction in two builds of rift run."""

import argparse

from compare import EXPECTED, HERE, compare_runners, runner_options


def programs():
    lo = 17
    hi = lo + 4_000_000
    total = (hi - lo) * (lo + hi - 1) // 2
    for name, answer in [("scan", total), ("first", 1024), ("shared", total + lo)]:
        inputs = [HERE / "controls/ranges.rift", "--", name, str(lo), str(hi)]
        yield name, inputs, str(answer)
    n = 2_000_000
    for name, answer in [("flags", 4_000_000), ("numbers", 7 * n), ("varying", n * (n - 1) // 2)]:
        yield name, [HERE / "controls/fills.rift", "--", name], str(answer)
    for name in ("sieve", "records", "loop"):
        yield name, [HERE / "rift" / (name + ".rift")], EXPECTED[name]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    args = parser.parse_args()
    compare_runners(parser, args, programs(), seed=947)


if __name__ == "__main__":
    main()

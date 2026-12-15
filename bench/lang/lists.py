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


def literals():
    n = 1_000_000
    cases = {
        "numbers": sum((i, n, i)[i % 3] for i in range(n)),
        "flags": sum((i % 2 == 0, True, False)[i % 3] for i in range(n)),
        "floats": sum((i, 0, 1, 2)[i % 4] for i in range(n)),
        "texts": sum(len(("abc", "世界", "d")[i % 3]) for i in range(n)),
    }
    for name, answer in cases.items():
        yield name, [HERE / "controls/literals.rift", "--", name], str(answer)
    for name in ("json", "nbody", "records"):
        yield name, [HERE / "rift" / (name + ".rift")], EXPECTED[name]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    parser.add_argument("--literals", action="store_true", help="Measure list literals inside loops")
    args = parser.parse_args()
    compare_runners(parser, args, literals() if args.literals else programs(), seed=947)


if __name__ == "__main__":
    main()

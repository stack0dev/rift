"""Check four producer and consumer pairs on shared and independent channels."""

import argparse

from compare import HERE, compare_runners, runner_options
from transfers import programs as transfer_programs
from worker_scaling import WORKERS


def channel(group, buffer, workers, *, sustained=False):
    n = 40000 if buffer == "unbuffered" else 400000
    name = f"{group}-{buffer}-{workers}"
    args = ["--tasks", str(workers), HERE / "controls/contention.rift", "--", group, buffer]
    if sustained:
        n *= 10
        args.append("sustained")
    return name, args, str(n * (n - 1) // 2)


def shared_buffered():
    for workers in (2, 4):
        yield channel("shared", "buffered", workers)


def channel_rechecks():
    yield channel("independent", "unbuffered", 16)
    yield channel("independent", "buffered", 1)
    yield channel("independent", "buffered", 28)


def independent_channels():
    for buffer in ("unbuffered", "buffered"):
        for workers in WORKERS:
            yield channel("independent", buffer, workers)


def sustained_channels():
    for group in ("independent", "shared"):
        for buffer in ("unbuffered", "buffered"):
            for workers in (4, 8, 28):
                yield channel(group, buffer, workers, sustained=True)


def programs():
    for group in ("independent", "shared"):
        for buffer in ("unbuffered", "buffered"):
            for workers in (2, 8):
                yield channel(group, buffer, workers)
    for name, args, answer in transfer_programs():
        if name in ("rendezvous1", "rendezvous2", "single2", "buffered2", "handoff"):
            yield name, args, answer


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    suite = parser.add_mutually_exclusive_group()
    suite.add_argument("--shared-buffered", action="store_true",
                       help="Check one shared 64-slot channel on two and four workers")
    suite.add_argument("--recheck", action="store_true",
                       help="Repeat the independent channel tests with 1, 16 and 28 workers")
    suite.add_argument("--independent", action="store_true",
                       help="Repeat the independent channel tests at every worker limit")
    suite.add_argument("--sustained", action="store_true",
                       help="Send ten times as many messages on four, eight and 28 workers")
    args = parser.parse_args()
    if args.recheck:
        compare_runners(parser, args, channel_rechecks(), seed=3471)
    elif args.independent:
        compare_runners(parser, args, independent_channels(), seed=3471)
    elif args.sustained:
        compare_runners(parser, args, sustained_channels(), seed=152315)
    elif args.shared_buffered:
        compare_runners(parser, args, shared_buffered(), seed=813)
    else:
        compare_runners(parser, args, programs(), seed=818)


if __name__ == "__main__":
    main()

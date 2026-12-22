"""Compare channel storage, transfers and signed division in two native runners."""

import argparse

from compare import HERE, compare_runners, runner_options
from transfers import programs as transfers


def programs():
    n = 1 << 20
    mailboxes = 50000
    # Signed division truncates toward zero. The terms for -n and n
    # cancel, leaving only the positive end of the range.
    tail = sum((i // 8) % 64 + i % 8 for i in range(10000001, 10000123))
    for name, answer in [
        ("signed_division", tail),
        ("idle_channels", 42),
        ("mailboxes", mailboxes * (mailboxes - 1) // 2),
        ("queued", n * (n - 1) // 2),
        ("float_queue", n),
        ("flags_queue", (n + 2) // 3),
    ]:
        yield name, [HERE / "controls" / (name + ".rift")], str(answer)
    for case in transfers():
        if case[0] not in ("trees", "records"):
            yield case


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    compare_runners(parser, parser.parse_args(), programs(), seed=3577)

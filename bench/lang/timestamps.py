"""Compare UTC calendar conversions and RFC 3339 parsing in two native runners."""

import argparse
from datetime import datetime, timedelta, timezone
from pathlib import Path
import random
import tempfile

from compare import EXPECTED, HERE, compare_runners, runner_options


def programs(folder):
    rng = random.Random(228)
    epoch = datetime(1970, 1, 1, tzinfo=timezone.utc)
    zones = [timezone(timedelta(minutes=m)) for m in (0, 345, -600, -225, 0, 0, 60)]
    count = 100_000
    totals = {"utc": 0, "offsets": 0, "reject": count, "dates": 0}
    with (
        (folder / "utc").open("w") as utc,
        (folder / "offsets").open("w") as offsets,
        (folder / "reject").open("w") as reject,
        (folder / "dates").open("w") as dates,
    ):
        for i in range(count):
            ms = rng.randrange(-2_177_452_800_000, 4_102_444_800_000)
            date = epoch + timedelta(milliseconds=ms)
            utc.write(date.strftime("%Y-%m-%dT%H:%M:%SZ\n"))
            totals["utc"] += ms // 1000 * 1000
            local = date.astimezone(zones[i % len(zones)])
            stamp = local.isoformat(timespec="milliseconds").replace("+00:00", "Z")
            offsets.write(stamp + "\n")
            totals["offsets"] += ms
            at = (1, 9, 14, 18)[i % 4]
            reject.write(stamp[:at] + "x" + stamp[at + 1:] + "\n")
            dates.write(f"{ms}\n")
            totals["dates"] += ms + (date.weekday() + 1) % 7
    for name, total in totals.items():
        yield name, [HERE / "controls/timestamps.rift", "--", name, folder / name], str(total)
    yield "strings", [HERE / "rift/strings.rift"], EXPECTED["strings"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rift-timestamps-") as folder:
        compare_runners(parser, args, programs(Path(folder)), seed=56051)


if __name__ == "__main__":
    main()

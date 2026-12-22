"""Count errors by HTTP status in a deterministic JSON Lines stream."""

import argparse
import csv
import json
from pathlib import Path
import random
import signal
import sys
import tempfile

from compare import FIELDS, HERE, measure, timed_out

TOOLS = ("rift", "source", "jq", "python")
ROOT = HERE.parents[1]
QUERY = ["--where", "level", '"error"', "--count-by", "http.code"]
JQ = """
reduce inputs as $row ({};
  if $row.level == "error" then
    ($row.http.code | tostring) as $k | .[$k] += 1
  else . end)
| to_entries | sort_by(-.value)[] | {key:(.key|tonumber), count:.value}
"""
PYTHON = """
import collections, json, sys
counts = collections.Counter()
for line in sys.stdin.buffer:
    row = json.loads(line)
    if row["level"] == "error":
        counts[row["http"]["code"]] += 1
for code, count in counts.most_common():
    print(json.dumps(dict(key=code, count=count), separators=(",", ":")))
"""


def megabyte():
    # Include a non-error 500 response. Ignoring the level must change the answer.
    rows = []
    for i in range(2048):
        code = (503, 500, 429, 503, 500, 503, 503, 500)[i % 8]
        level = "error" if i % 16 < 7 else "info"
        row = dict(id=i, level=level, http=dict(code=code if i % 16 < 8 else 200,
                   path=f"/api/items/{i % 31}"), message="")
        data = json.dumps(row, separators=(",", ":")).encode()
        rows.append(data[:-2] + b"x" * (511 - len(data)) + b'"}\n')
    return b"".join(rows)


def expected(mib):
    return "\n".join(json.dumps(dict(key=k, count=n * 128 * mib), separators=(",", ":"))
                     for k, n in [(503, 4), (500, 2), (429, 1)])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rift", type=Path, default=ROOT / "target/release/rift")
    parser.add_argument("--rlog", type=Path, default=ROOT / "target/rlog")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--mib", type=int, default=1024)
    parser.add_argument("--runs", type=int, default=5)
    args = parser.parse_args()
    if min(args.mib, args.runs) < 1:
        parser.error("Use positive input size and run count")
    signal.signal(signal.SIGALRM, timed_out)
    commands = {
        "rift": [args.rlog, *QUERY],
        "source": [args.rift, "run", "--native", "typed", ROOT / "tools/rift-log", "--", *QUERY],
        "jq": ["jq", "-cn", JQ],
        "python": [sys.executable, "-c", PYTHON],
    }
    rng = random.Random(816)
    block = megabyte()
    with tempfile.TemporaryFile() as data, args.output.open("x", newline="") as out:
        for _ in range(args.mib):
            data.write(block)
        data.flush()
        writer = csv.writer(out, lineterminator="\n")
        writer.writerow(FIELDS)
        answer = expected(args.mib)
        for trial in range(args.runs + 1):
            for name in rng.sample(TOOLS, len(TOOLS)):
                data.seek(0)
                output, cpu, wall, peak = measure(commands[name], timeout=300, stdin=data)
                if output != answer.encode():
                    raise SystemExit(f"{name} gave {output!r}, expected {answer!r}")
                if trial:
                    writer.writerow((f"logs{args.mib}", trial, name, f"{cpu:.6f}",
                                     f"{wall:.6f}", peak, answer))
                    out.flush()
                print(f"round {trial} {name} {wall:.1f} ms {peak / 1e6:.1f} MB", flush=True)


if __name__ == "__main__":
    main()

"""Compare repeated CLI calls with one batch, including startup and shutdown."""

import argparse
import csv
import json
from pathlib import Path
import random
import signal
from statistics import median
import subprocess
import time

from compare import HERE, timed_out

ROOT = HERE.parents[1]


def separate(command, names):
    for name in names:
        signal.alarm(15)
        try:
            out = subprocess.check_output([*command, "--", name])
        finally:
            signal.alarm(0)
        if out != f"Hello, {name}!\n".encode():
            raise ValueError(f"unexpected output for {name}: {out!r}")


def batch(command, names):
    # Send the next input only after the caller has received the previous reply.
    with subprocess.Popen([*command, "--batch"], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE) as child:
        try:
            signal.alarm(30)
            for i, name in enumerate(names):
                child.stdin.write((json.dumps({"args": [name]}) + "\n").encode())
                child.stdin.flush()
                reply = json.loads(child.stdout.readline())
                if (reply.get("ok") is not True or "exit_status" in reply
                        or reply.get("output_truncated") is not False
                        or reply.get("output") != f"Hello, {name}!\n"
                        or reply.get("reused") is not (i > 0)
                        or (i and reply.get("compiled_functions") != 0)):
                    raise ValueError(f"unexpected reply for {name}: {reply}")
            child.stdin.close()
            if child.stdout.read() or child.wait() != 0:
                raise ValueError("extra batch output or failed process")
        except BaseException:
            child.kill()
            raise
        finally:
            signal.alarm(0)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rift", type=Path, default=ROOT / "target/release/rift")
    parser.add_argument("--runs", type=int, default=31)
    parser.add_argument("--requests", type=int, default=20)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.runs < 1 or args.requests < 2:
        parser.error("Choose at least one round and two requests")
    signal.signal(signal.SIGALRM, timed_out)
    script = ROOT / "examples/greet"
    body = script.read_text().split("\n", 1)[1]
    sources = {"inline": ["-e", body], "file": [script]}
    cases = [(src, run) for src in sources for run in (separate, batch)]
    samples = {case: [] for case in cases}
    rng = random.Random(4421)
    with args.output.open("x", newline="") as file:
        writer = csv.writer(file, lineterminator="\n")
        writer.writerow(("round", "source", "mode", "requests", "elapsed_ms"))
        for trial in range(args.runs + 1):
            names = [f"guest-{trial}-{i}" for i in range(args.requests)]
            for src, run in rng.sample(cases, len(cases)):
                cmd = [args.rift, "run", "--native", "typed", *sources[src]]
                start = time.monotonic_ns()
                run(cmd, names)
                ms = (time.monotonic_ns() - start) / 1e6
                if trial:
                    samples[src, run].append(ms)
                    writer.writerow((trial, src, run.__name__, args.requests, f"{ms:.6f}"))
    for (src, run), times in samples.items():
        print(f"{src:6} {run.__name__:8} median for {args.requests} requests: {median(times):.3f} ms")


if __name__ == "__main__":
    main()

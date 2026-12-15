"""Compare byte searches and splits in programs built by two Rift compilers."""

import argparse
import csv
from pathlib import Path
import random
import signal
import subprocess
import tempfile

from compare import EXPECTED, FIELDS, HERE, compare, runner_options, timed_out
from delimiters import binary_programs


def cases(folder):
    for name, inputs, expected in binary_programs(folder):
        yield name, "delimiters", inputs, expected

    letters = random.Random(773)
    block = bytes(letters.randrange(97, 123) for _ in range(2048))
    for name, data, sep in [
        ("similar", b"a" * (2 << 20), "ab"),
        ("interior", b"a" * (2 << 20), "a" * 30 + "b" + "a" * 30),
        ("almost", b"a" * (4 << 20), "a" * 511 + "x"),
        ("middle", b"a" * (4 << 20), "a" * 256 + "x" + "a" * 255),
        ("periodic", b"ab" * (1 << 20), "ab" * 32 + "aa" + "ab" * 32),
        ("prefix", b"ab" * (1 << 20), "ab" * 64 + "aa" + "ab" * 32),
        ("sparse", block * 2048, "abcde" * 25),
        ("chunks", (b"a" * 254 + b"!") * 2048, "a" * 127 + "!"),
        ("many", b"abcdefgh|" * 100000, "|"),
        ("distinct", b"".join(f"{i:08d}|".encode() for i in range(100000)), "|"),
    ]:
        path = folder / name
        path.write_bytes(data)
        expected = sum(i * (len(part) + 1) for i, part in enumerate(data.split(sep.encode()), 1))
        yield name, "delimiters", [path, sep], str(expected)
    for name in ("strings", "wordfreq"):
        yield name, name, [], EXPECTED[name]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("Choose at least one measured run")
    signal.signal(signal.SIGALRM, timed_out)
    rng = random.Random(1936)
    with tempfile.TemporaryDirectory(prefix="rift-binary-") as tmp, args.output.open("x", newline="") as out:
        folder = Path(tmp)
        writer = csv.writer(out, lineterminator="\n")
        writer.writerow(FIELDS)
        binaries = {}
        for source in ("controls/delimiters.rift", "rift/strings.rift", "rift/wordfreq.rift"):
            name = Path(source).stem
            binaries[name] = {}
            for key, exe in [("baseline", args.baseline), ("rift", args.rift)]:
                binary = folder / f"{key}-{name}"
                subprocess.run([exe, "build", HERE / source, "--aot-c", "-o", binary],
                               check=True, timeout=180, stdout=subprocess.DEVNULL)
                binaries[name][key] = binary
        for name, program, inputs, expected in cases(folder):
            commands = {key: [binary, *inputs] for key, binary in binaries[program].items()}
            compare(name, commands, args.runs, rng, writer, expected)


if __name__ == "__main__":
    main()

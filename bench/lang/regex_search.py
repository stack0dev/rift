"""Compare regular expression searches in two builds of rift run."""

import argparse
import hashlib
from pathlib import Path
import re
import tempfile

from compare import HERE, compare_runners, runner_options
from extended import fixture


def reference(operation, pattern, text):
    if operation == "find":
        match = re.search(pattern, text)
        return f"{match.start()} {match.end()}" if match else "none"
    if operation == "all":
        spans = [m.span() for m in re.finditer(pattern, text)]
        return f"{len(spans)} {sum(a + b for a, b in spans)}"
    if operation == "split":
        out = "|".join(re.split(pattern, text))
    elif operation == "replace":
        out = re.sub(pattern, r"\2:\1", text)
    else:
        raise ValueError(operation)
    return hashlib.sha256(out.encode()).hexdigest()


def programs(folder):
    cases = [
        ("short", "find", "[0-9]+", "id=123"),
        ("tail", "find", "target", "é" * 120_000 + "target!"),
        ("absent", "find", "[0-9]+", "no matches " * 10_000),
        ("anchored", "find", "^z+", "a" * 120_000),
        ("greedy", "find", "a+", "a" * 110_000 + "!"),
        ("fields", "all", "[0-9]+", "abc0123456z " * 4_000),
        ("empty", "all", "a*", "abc" * 4_500),
        ("split", "split", ", *", "a, b, cd, ef, " * 2_000),
        ("capture", "replace", "([a-z]+)=([0-9]+)", "a=1 b=28 c=441 " * 1_000),
    ]
    for name, operation, pattern, text in cases:
        path = folder / name
        path.write_text(text, encoding="utf-8")
        inputs = [HERE / "controls/regex_search.rift", "--", operation, path, pattern]
        yield name, inputs, reference(operation, pattern, text)
    paths, expected = fixture("regex", folder, None)
    yield "regex", [HERE / "workloads/regex.rift", "--", *paths], expected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rift-regex-") as folder:
        compare_runners(parser, args, programs(Path(folder)), seed=427, digests={"split", "capture"})


if __name__ == "__main__":
    main()

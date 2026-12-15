"""Compare fresh rift run processes on small inputs and two full programs."""

import argparse
from pathlib import Path
import tempfile

from compare import EXPECTED, HERE, compare_runners, runner_options


def programs(folder):
    yield "greet", [HERE.parents[1] / "examples/greet", "--", "Ada"], "Hello, Ada!"
    for name, text, args, expected in [
        ("paths", "a/b.txt\n", [], "a\tb.txt\ttxt"),
        ("timestamps", "1970-01-01T00:00:00Z\n", ["utc"], "0"),
    ]:
        path = folder / name
        path.write_text(text, encoding="utf-8")
        yield name, [HERE / f"controls/{name}.rift", "--", *args, path], expected
    path = folder / "short"
    path.write_text("id=123", encoding="utf-8")
    yield "short", [HERE / "controls/regex_search.rift", "--", "find", path, "[0-9]+"], "3 6"
    yield "toml", [HERE / "controls/config.rift", "--", 'name = "rift"'], "rift"
    for name in ("nbody", "records"):
        yield name, [HERE / f"rift/{name}.rift"], EXPECTED[name]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rift-compiler-") as folder:
        compare_runners(parser, args, programs(Path(folder)), seed=428)


if __name__ == "__main__":
    main()

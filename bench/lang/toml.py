"""Compare TOML parsing and JSON output. Requires Python 3.11 or later."""

import argparse
import hashlib
import json
from pathlib import Path
import tempfile
import tomllib

from compare import HERE, compare_runners, runner_options


def documents():
    yield "tiny", 'name = "rift"\n'
    for n in (256, 1024, 4096):
        yield f"flat{n}", "".join(f"k{i} = {i}\n" for i in range(n))
    for name, header, row in [
        ("section", "[section]\n", "k{i} = {i}\n"),
        ("dotted", "", "group.k{i} = {i}\n"),
        ("headers", "", "[pkg{i}]\nid = {i}\n"),
        ("array", "", "[[products]]\nid = {i}\n"),
        ("inline", "", "k{i} = {{ id = {i}, color = 'red' }}\n"),
        ("nested", "", "[[a.b]]\nid = {i}\n[a.b.meta]\nactive = true\n"),
    ]:
        yield name, header + "".join(row.format(i=i) for i in range(1024))


def scans():
    yield "comment", "#" + "x" * (1024 * 1024) + "\n"
    yield "space", " \t" * (512 * 1024) + "port = 443\n"
    yield "lines", (" # local config\r\n" * 32768) + "v = true\n"
    value = "ab-1" * 64
    yield "strings", "".join(f'k{i} = "{value}"\n' for i in range(1024))
    yield "literal", "description = '" + "abc123" * 65536 + "'"
    yield "multiline", 'text = """\r\n' + ("abc\\\r\n  def\r\n" * 32768) + '"""'
    yield "numbers", "n = [" + ",".join(map(str, range(-16384, 16384))) + "]"
    yield "limits", "n = [" + "+9_223_372_036_854_775_807,-9223372036854775808," * 4096 + "]"
    for name, text in documents():
        if name in ("tiny", "flat4096", "nested", "inline"):
            yield name, text


def programs(folder, inputs=documents):
    for name, text in inputs():
        path = folder / f"{name}.toml"
        path.write_text(text, encoding="utf-8")
        data = json.dumps(tomllib.loads(text), separators=(",", ":"))
        expected = hashlib.sha256(data.encode()).hexdigest()
        yield name, [HERE / "controls/toml.rift", "--", path], expected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    runner_options(parser)
    parser.add_argument("--scans", action="store_true", help="compare comments, strings and numbers")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rift-toml-") as folder:
        cases = list(programs(Path(folder), scans if args.scans else documents))
        compare_runners(parser, args, cases, seed=429, digests={name for name, _, _ in cases})


if __name__ == "__main__":
    main()

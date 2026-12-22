"""Compare the Rift index with a separate full scan. Use only the standard library."""

import argparse
from collections import Counter
import json
import math
from pathlib import Path
import random
import re
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent


def words(line):
    return re.findall(r"[a-z0-9\u0080-\U0010ffff]+", line.lower())


def reference(lines, queries, limit):
    docs = [Counter(words(line)) for line in lines]
    lengths = [sum(doc.values()) for doc in docs]
    total = sum(lengths)
    df = Counter(key for doc in docs for key in doc)
    for query in queries:
        hits = []
        terms = dict.fromkeys(words(query))
        for i, (doc, length) in enumerate(zip(docs, lengths)):
            score = 0.0
            for t in terms:
                if t in doc:
                    weight = math.log(1 + (len(docs) - df[t] + 0.5) / (df[t] + 0.5))
                    norm = 1.2 * (0.25 + 0.75 * length / (total / len(docs)))
                    score += weight * doc[t] * 2.2 / (doc[t] + norm)
            if score:
                hits.append((i + 1, score, lines[i]))
        yield sorted(hits, key=lambda h: -h[1])[:limit]


def check(command, path, lines, queries, limit):
    path.write_bytes(("".join(line + "\r\n" for line in lines)).encode())
    output = subprocess.run([*command, str(path), str(limit)], input="".join(q + "\n" for q in queries),
                            text=True, capture_output=True, timeout=120, check=True)
    for row, expected in zip(output.stdout.splitlines(), reference(lines, queries, limit), strict=True):
        for hit, (line, score, text) in zip(json.loads(row), expected, strict=True):
            if (hit["line"], hit["text"]) != (line, text) or not math.isclose(hit["score"], score, rel_tol=1e-12):
                raise AssertionError((hit, line, score, text))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rift", type=Path, default=HERE.parents[1] / "target/release/rift")
    args = parser.parse_args()
    rng = random.Random(9177)
    terms = ["apple", "pear", "CAFÉ", "apple", "42", "rust", "rift", "中国", "go", "flight"]
    queries = ["", "unknown!", "RIFT, rift", "pear 42", "café", "中国", "go"]
    queries += [" ".join(rng.choices(terms, k=4)) for _ in range(32)]
    corpus = [" ".join(rng.choices(terms, k=rng.randrange(16))) for _ in range(4099)]
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / "data.txt"
        for mode, workers in [("off", 1), ("tir", 1), ("typed", 1), ("typed", 8)]:
            command = [args.rift, "run", "--tasks", str(workers), "--native", mode, HERE / "search.rift", "--"]
            for lines in [[], ["", "?!"], ['"Rift"', "rift", "café", "中国", "42", "pear pear", "go"]]:
                check(command, path, lines, queries[:7], 1)
            check(command, path, corpus[:79], queries, 10)
            if mode == "typed":
                check(command, path, corpus, queries, 25)
            for bad in ("0", "101", "bad"):
                result = subprocess.run([*command, path, bad], capture_output=True, timeout=30)
                if result.returncode != 1 or b"limit must be" not in result.stderr:
                    raise AssertionError(result)
            print(mode, workers, "ok", flush=True)


if __name__ == "__main__":
    main()

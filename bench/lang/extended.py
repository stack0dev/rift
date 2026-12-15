"""Run the data, algorithms, and C comparisons on a 64-bit Unix host."""

import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import random
import shutil
import signal
import subprocess
import sys
import tempfile

from compare import EXPECTED, FIELDS, HERE, compare, timed_out

ROOT = HERE.parents[1]
WORK = HERE / "workloads"
PROGRAMS = {
    "stations": "rust go java", "stationsWide": "rust go java",
    "csv_rows": "go", "events": "rust go node python", "regex": "go",
    "unicode": "rust go", "graph": "rust go", "lru": "rust go",
    "weighted": "rust go", "image": "rust go", "rle": "rust go", "matmul": "c", "axpy": "c",
    "fnv": "rust go", "sha": "rust go",
    "loop": "c", "sieve": "c", "nbody": "c",
}
SOURCES = {"stationsWide": "stations", "fnv": "hash", "sha": "hash"}
IMPORTS = {"regex": "std_regex", "csv_rows": "std_csv"}


def stations(folder, rows, width):
    # Limit memory per reader. A billion rows can use the same paths as a short run.
    rng = random.Random(125)
    keys = [f"{('Lima', 'Zürich', '東京', 'Accra')[i % 4]}-{i}" for i in range(width)]
    stats = {}
    paths = []
    chunk = max(100_000, (rows + 999) // 1000)
    for start in range(0, rows, chunk):
        path = folder / f"stations-{start}.txt"
        paths.append(path)
        with path.open("w", encoding="utf-8") as file:
            for _ in range(min(rows - start, chunk)):
                key = rng.choice(keys)
                t = rng.randint(-999, 999)
                file.write(f"{key};{t / 10:.1f}\n")
                count, total, low, high = stats.get(key, (0, 0, t, t))
                stats[key] = (count + 1, total + t, min(low, t), max(high, t))
    lines = [" ".join(map(str, (key, *stats[key]))) for key in sorted(stats)]
    return paths, hashlib.sha256("\n".join(lines).encode()).hexdigest()


def fixture(name, folder, rows):
    path = folder / "input"
    if name.startswith("stations"):
        if name == "stationsWide":
            return stations(folder, rows or 1_000_000, 4096)
        return stations(folder, rows or 100_000, 128)
    if name == "events":
        n = 30_000
        with path.open("w", encoding="utf-8") as stream:
            for i in range(n):
                item = dict(id=i, path=f"/café/{i}", user={"name": 'Li "林"', "admin": i % 2 == 0},
                            tags=["a", "b", None], weight=(i % 500) / 7)
                stream.write(json.dumps(item, ensure_ascii=False) + "\n")
        return [path], f"{n} {n * (n - 1) // 2}"
    if name == "csv_rows":
        n, total, size = 20_000, 0, 0
        with path.open("w", encoding="utf-8", newline="") as file:
            writer = csv.writer(file)
            for i in range(n):
                text = f'café, "{i}"' if i % 2 else f"two\nlines {i}"
                amount = i % 211 - 100
                writer.writerow([i, text, amount])
                size += len(text)
                total += amount
        return [path], f"{n} {total} {size}"
    if name == "regex":
        lines = ["GET /items/42 200", "POST /items/7 201", "GET /items/42 404",
                 "GET /items/x 200", "GET /items/1 200 extra"]
        path.write_text("\n".join(lines * 2000))
        return [path], "4000"
    if name == "unicode":
        text = "東京 🧭 Zürich Ελληνικά 東京 A\u0301\n" * 80_000
        path.write_text(text, encoding="utf-8")
        changed = text.replace("東京", "東京駅")
        return [path], f"{len(changed)} {sum(map(ord, changed))}"
    if name == "weighted":
        data = random.Random(219).randbytes(8 * 1024 * 1024)
        path.write_bytes(data)
        total = sum(i * byte for i, byte in enumerate(data, 1))
        return [path], str(total % 1_000_000_007)
    if name == "image":
        path.write_bytes(random.Random(17).randbytes(1024 * 1024))
        return [path], EXPECTED[name]
    if name == "rle":
        path.write_bytes(b"".join(bytes([i % 256]) * (i % 511 + 1) for i in range(16000)))
        return [path], str(sum(2 * ((i % 511 + 255) // 255) for i in range(16000)))
    if name in ("fnv", "sha"):
        return [name], EXPECTED[name]
    return [], EXPECTED[name]


def build(*args, cwd=HERE):
    subprocess.run(args, check=True, cwd=cwd, timeout=180, stdout=sys.stderr)


def commands(name, folder, args, rift):
    stem = SOURCES.get(name, name)
    source = WORK / (stem + ".rift")
    if not source.exists():
        source = HERE / "rift" / (stem + ".rift")
    if stem in IMPORTS:
        project = folder / stem
        project.mkdir()
        shutil.copy(source, project)
        shutil.copy(ROOT / "packages/rift-std" / (IMPORTS[stem] + ".rift"), project)
        source = project
    build(rift, "build", source, "--aot-c", "-o", folder / "rift")
    result = {"rift": [folder / "rift", *args],
              "source": [rift, "run", source, *(["--", *args] if args else [])]}
    for lang in PROGRAMS[name].split():
        exe = folder / lang
        if lang == "rust":
            src = HERE / "rs/hash.rs" if stem == "hash" else WORK / (stem + ".rs")
            build("rustc", "--edition", "2021", "-C", "opt-level=3", "-C", "target-cpu=native",
                  src, "-o", exe)
        elif lang == "go":
            if stem == "hash":
                build("go", "build", "-o", exe, "./hash", cwd=HERE / "go")
            else:
                build("go", "build", "-o", exe, WORK / (stem + ".go"))
        elif lang == "c":
            build(os.getenv("CC") or "cc", "-O3", "-ffp-contract=off", HERE / "c" / (stem + ".c"), "-lm", "-o", exe)
        elif lang == "java":
            build("javac", "-d", folder, WORK / "Stations.java")
            result[lang] = ["java", "-Dfile.encoding=UTF-8", "-cp", folder, "Stations", *args]
            continue
        elif lang in ("node", "python"):
            tool, suffix = ("node", ".js") if lang == "node" else (sys.executable, ".py")
            result[lang] = [tool, WORK / (stem + suffix), *args]
            continue
        else:
            raise ValueError(lang)
        result[lang] = [exe, *args]
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--rift", type=Path, default=ROOT / "target/release/rift")
    parser.add_argument("--program", choices=PROGRAMS, action="append")
    parser.add_argument("--runs", type=int, default=9)
    parser.add_argument("--station-rows", type=int)
    args = parser.parse_args()
    if args.runs < 1 or (args.station_rows is not None and args.station_rows < 1):
        parser.error("Run and row counts must be positive")
    if args.program and len(set(args.program)) != len(args.program):
        parser.error("Repeat programs with --runs")
    signal.signal(signal.SIGALRM, timed_out)
    rng = random.Random(703)
    with args.output.open("x", newline="") as file:
        writer = csv.writer(file, lineterminator="\n")
        writer.writerow(FIELDS)
        for name in args.program or PROGRAMS:
            with tempfile.TemporaryDirectory(prefix="rift-workload-") as tmp:
                folder = Path(tmp)
                params, expected = fixture(name, folder, args.station_rows)
                builds = commands(name, folder, params, args.rift.resolve())
                if not args.station_rows and expected != EXPECTED[name]:
                    raise ValueError(f"Fixture changed for {name}")
                compare(name, builds, args.runs, rng, writer, expected,
                        digest=name.startswith("stations"), timeout=3600 if args.station_rows else 120)
                file.flush()


if __name__ == "__main__":
    main()

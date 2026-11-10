"""Writes larger-size copies of the five benchmark programs that finish in under 20 ms
in some language (fib, sieve, nbody, sort, records), for Rift, Go, and Rust.

Usage, from the repository root: python3 -I bench/ceiling/large.py OUT_DIR

Each change is an exact text replacement that must match the stated number of times,
so a change to a source program makes this script fail instead of measuring the wrong
size. Only the sizes change:

  fib      fib(32) -> fib(40)
  sieve    n = 5,000,000 -> 50,000,000
  nbody    200,000 steps -> 2,000,000
  sort     1,000,000 numbers -> 10,000,000 (the check still reads every 1000th)
  records  steps 1,000,000 -> 10,000,000, updates 200,000 -> 2,000,000,
           calls 1,000,000 -> 10,000,000

The Go copy is one program like bench/lang/go/main.go. Its replacements also change
the sizes of wordfreq and strings; use the copy only for the five programs above.
"""
import os
import sys

RIFT = {
    "fib": [("fib(32)", "fib(40)", 1)],
    "sieve": [("const n = 5000000", "const n = 50000000", 1)],
    "nbody": [("while step < 200000", "while step < 2000000", 1)],
    "sort": [
        ("while i < 1000000", "while i < 10000000", 1),
        ("while j < 1000000", "while j < 10000000", 1),
        ("sorted[999999]", "sorted[9999999]", 1),
    ],
    "records": [
        ("const steps = 1000000", "const steps = 10000000", 1),
        ("const updates = 200000", "const updates = 2000000", 1),
        ("const calls = 1000000", "const calls = 10000000", 1),
    ],
}

RUST = {
    "fib": [("println!(\"{}\", fib(32))", "println!(\"{}\", fib(40))", 1)],
    "sieve": [("let n: usize = 5_000_000;", "let n: usize = 50_000_000;", 1)],
    "nbody": [("for _ in 0..200_000", "for _ in 0..2_000_000", 1)],
    "sort": [
        ("for _ in 0..1_000_000", "for _ in 0..10_000_000", 1),
        ("while j < 1_000_000", "while j < 10_000_000", 1),
        ("xs[999_999]", "xs[9_999_999]", 1),
    ],
    "records": [
        ("let steps: i64 = 1_000_000;", "let steps: i64 = 10_000_000;", 1),
        ("let updates: i64 = 200_000;", "let updates: i64 = 2_000_000;", 1),
        ("let calls: i64 = 1_000_000;", "let calls: i64 = 10_000_000;", 1),
    ],
}

GO = [
    ("fmt.Println(fib(32))", "fmt.Println(fib(40))", 1),
    ("n := 5000000", "n := 50000000", 1),
    ("s < 200000", "s < 2000000", 1),
    # sort, records (twice), and also wordfreq and strings
    ("i := 0; i < 1000000; i++", "i := 0; i < 10000000; i++", 5),
    ("j := 0; j < 1000000; j += 1000", "j := 0; j < 10000000; j += 1000", 1),
    ("xs[999999]", "xs[9999999]", 1),
    ("i := 0; i < 200000; i++", "i := 0; i < 2000000; i++", 1),
]


def replaced(text, subs, where):
    for old, new, count in subs:
        found = text.count(old)
        if found != count:
            sys.exit(f"{where}: expected {count} of {old!r}, found {found}")
        text = text.replace(old, new)
    return text


def main():
    out = sys.argv[1]
    for d in ("rift", "rs", "go"):
        os.makedirs(os.path.join(out, d), exist_ok=True)
    for name, subs in RIFT.items():
        src = f"bench/lang/rift/{name}.rift"
        with open(src) as f:
            text = replaced(f.read(), subs, src)
        with open(os.path.join(out, "rift", f"{name}.rift"), "w") as f:
            f.write(text)
    for name, subs in RUST.items():
        src = f"bench/lang/rs/{name}.rs"
        with open(src) as f:
            text = replaced(f.read(), subs, src)
        with open(os.path.join(out, "rs", f"{name}.rs"), "w") as f:
            f.write(text)
    src = "bench/lang/go/main.go"
    with open(src) as f:
        text = replaced(f.read(), GO, src)
    with open(os.path.join(out, "go", "main.go"), "w") as f:
        f.write(text)
    with open("bench/lang/go/go.mod") as f:
        mod = f.read()
    with open(os.path.join(out, "go", "go.mod"), "w") as f:
        f.write(mod)


main()

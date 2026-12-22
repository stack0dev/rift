"""Build Rift and collect the scorecard measurements in a new directory."""

import argparse
from datetime import date
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys

from scorecard import (
    BATCH_REQUESTS, EXTENDED, HERE, ROOT, SCRIPT_ROUNDS, application_section, http_section, read_samples,
    script_results, summary_table, tool_sections,
)

# The compiler embeds the guides and the standard and web libraries.
BUILD_INPUTS = (
    "src", "Cargo.toml", "Cargo.lock", "docs/guide.md", "docs/guide-brief.md",
    "docs/guide-mini.md",
    "packages/rift-std/*.rift", "packages/rift-web/*.rift",
)


def command(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True, timeout=30).strip()


def version(*args):
    text = command(*args)
    match = re.search(r"\d+\.\d+(?:\.\d+)*", text)
    if not match:
        raise ValueError(f"Unknown version in {text!r}")
    return match.group()


def metadata():
    mac = sys.platform == "darwin"
    machine = platform.machine()
    if mac:
        machine = command("sysctl", "-n", "machdep.cpu.brand_string")
    elif Path("/proc/cpuinfo").exists():
        match = re.search(r"^model name\s*:\s*(.+)", Path("/proc/cpuinfo").read_text(), re.M)
        if match:
            machine = match.group(1)
    cc = os.getenv("CC") or "cc"
    banner = command(cc, "--version").splitlines()[0]
    if "clang" in banner:
        banner = ("Apple Clang " if "Apple" in banner else "Clang ") + version(cc, "--version")
    revision = "unversioned"
    if (ROOT / ".git").exists():
        revision = command("git", "rev-parse", "--short", "HEAD")
        if command("git", "status", "--porcelain", "--", *BUILD_INPUTS):
            revision += "-dirty"
    return {
        "date": date.today().isoformat(), "machine": machine, "os": "macOS" if mac else platform.system(),
        "cc": banner, "rust": version("rustc", "--version"), "go": version("go", "version"),
        "node": version("node", "--version"), "python": platform.python_version(),
        "java": version("java", "--version"), "revision": revision,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--runs", type=int, default=9, help="Rounds per program (at least five)")
    args = parser.parse_args()
    if args.runs < 5:
        parser.error("Use at least five rounds")
    if os.environ.get("RIFT_NATIVE", "typed") != "typed" or os.environ.get("RIFT_AUDIT_PROOFS"):
        parser.error("Use Rift's default execution mode")
    out = args.output.resolve()
    out.mkdir(parents=True)
    info = metadata()
    (out / "results.json").write_text(json.dumps(info, indent=2) + "\n")
    print(info, flush=True)
    subprocess.run(["cargo", "build", "--locked", "--release", "--target-dir", ROOT / "target"],
                   cwd=ROOT, check=True)

    def run(script, result, *flags):
        subprocess.run([sys.executable, "-B", script, "--output", out / result, *flags],
                       cwd=ROOT, check=True)

    run(HERE / "compare.py", "results.csv", "--source", "--scripts", "--tuned", "--runs", str(args.runs))
    run(HERE / "extended.py", "extended.csv", "--runs", str(args.runs))
    run(HERE / "toolchain.py", "toolchain.csv")
    run(ROOT / "bench/net/http_bench.py", "http.csv", "--seconds", "15")
    run(HERE / "applications.py", "applications.csv", "--runs", str(args.runs))
    run(HERE / "startup.py", "startup.csv", "--runs", str(SCRIPT_ROUNDS))
    run(HERE / "batch.py", "batch.csv", "--runs", str(SCRIPT_ROUNDS), "--requests", str(BATCH_REQUESTS))
    script_results(out)
    rounds, data = read_samples(out / "results.csv")
    extra_rounds, _ = read_samples(out / "extended.csv", EXTENDED)
    if rounds != args.runs or rounds != extra_rounds:
        raise ValueError("Incomplete runtime suites")
    tool_sections(out / "toolchain.csv")
    application_section(out / "applications.csv")
    http_section(out / "http.csv")
    print(summary_table(data))
    print(f"Validated all seven suites in {out}")


if __name__ == "__main__":
    main()

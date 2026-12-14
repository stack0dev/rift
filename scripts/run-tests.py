#!/usr/bin/env python3
"""Build cargo test binaries once and run them across modes in parallel.

Used by scripts/verify.sh to avoid running 140+ integration test binaries one
at a time across multiple execution modes while keeping CPU-timing tests in a
quiet serial tail and preventing any binary from running concurrently with
itself across modes.
"""

import argparse
import json
import os
import re
import subprocess
import sys
import threading
import time
from collections import deque

# Binaries that assert wall/thread CPU-time ratios (assert_cpu_linear /
# least_cpu_time) or sensitive multi-thread step timings; run these serially
# after the parallel pool finishes.
CPU_TIMING_BINS = {
    "channels",  # Compares one busy loop with two concurrent loops.
    "list_functions",
    "replay_of_stopped_channel_waits",
    "review_map_table",
    "review_or3",
    "review_scale",
    "review_wal2",
    "rift_web_pg_pool",  # Live database requests have wall-clock deadlines.
    "slow_effects",  # Eight 300 ms processes must finish within 600 ms.
    "text",
    "tty_io",  # Checks the deadline for cancellation of a blocked read.
}

# Keep tests within a binary separate when they compete for resources.
SINGLE_THREAD_BINS = {
    "cycle_memory",  # Other test threads affect process-wide allocation counts.
    "rift_web_pg_pool",  # Keep the two live PostgreSQL clusters separate.
}

# Longest-job-first priority so heavy suites start at t=0 rather than forming a
# long tail at the end of the run.
HEAVY_PRIORITY = {
    "sync": 100,
    "parallel_tasks": 98,
    "review_lists": 95,
    "network": 92,
    "bench_tasks": 88,
    "bench_harness": 87,
    "showcase": 85,
    "review_owned_code": 84,
    "rift": 82,
    "timers": 80,
    "select": 78,
    "review_tasks": 76,
    "review_owned": 74,
    "review_values": 72,
    "review_lower": 70,
    "review_tir": 68,
    "review_shapes": 66,
    "review_one_allocation": 64,
    "review_functions": 62,
    "replay_of_stopped_channel_waits": 60,
    "review_typed_code": 58,
    "review_budget": 56,
}

VALID_MODES = ("typed", "tir", "off", "audit")


def repo_root():
    return os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def read_pkg_version(root):
    with open(os.path.join(root, "Cargo.toml"), "r", encoding="utf-8") as f:
        for line in f:
            m = re.match(r'^\s*version\s*=\s*"([^"]+)"', line)
            if m:
                return m.group(1)
    return "0.0.0"


def build_test_binaries(root, profile):
    cmd = ["cargo", "test", "--no-run", "--message-format=json-render-diagnostics"]
    if profile == "release":
        cmd.insert(2, "--release")
    t0 = time.monotonic()
    proc = subprocess.Popen(
        cmd,
        cwd=root,
        stdout=subprocess.PIPE,
        stderr=sys.stderr,
        text=True,
    )
    test_bins = []
    seen = set()
    rift_bin = None
    assert proc.stdout is not None
    for line in proc.stdout:
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        if msg.get("reason") != "compiler-artifact":
            continue
        exe = msg.get("executable")
        if not exe:
            continue
        target = msg.get("target", {})
        name = target.get("name", "")
        kinds = target.get("kind", [])
        is_test = msg.get("profile", {}).get("test", False)
        if not is_test and name == "rift" and "bin" in kinds:
            rift_bin = exe
        elif is_test and exe not in seen:
            seen.add(exe)
            # Distinguish lib unittests from bin/integration tests.
            label = f"{name}(lib)" if "lib" in kinds else name
            test_bins.append((name, label, exe))
    rc = proc.wait()
    if rc != 0:
        sys.exit(rc)
    if not test_bins:
        print("run-tests.py: no compiled test binaries found", file=sys.stderr)
        sys.exit(1)
    if rift_bin is None:
        # Fallback to standard cargo path if binary was already up to date.
        subdir = "release" if profile == "release" else "debug"
        cand = os.path.join(root, "target", subdir, "rift")
        if os.path.exists(cand):
            rift_bin = cand
    elapsed = time.monotonic() - t0
    print(
        f"built {len(test_bins)} {profile} test binaries in {elapsed:.1f}s",
        flush=True,
    )
    return test_bins, rift_bin


def mode_env(base_env, mode):
    env = dict(base_env)
    env.pop("RIFT_NATIVE", None)
    env.pop("RIFT_AUDIT_PROOFS", None)
    if mode == "tir":
        env["RIFT_NATIVE"] = "tir"
    elif mode == "off":
        env["RIFT_NATIVE"] = "off"
    elif mode == "audit":
        env["RIFT_AUDIT_PROOFS"] = "1"
    return env


def run_one(root, base_env, mode, label, exe, skips, test_threads):
    cmd = [exe]
    if test_threads is not None:
        cmd.append(f"--test-threads={test_threads}")
    for pat in skips:
        cmd.extend(["--skip", pat])
    t0 = time.monotonic()
    res = subprocess.run(
        cmd,
        cwd=root,
        env=mode_env(base_env, mode),
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    dt = time.monotonic() - t0
    return res.returncode, dt, res.stdout


def parse_counts(output):
    passed = 0
    ignored = 0
    for m in re.finditer(
        r"test result: ok\. (\d+) passed; \d+ failed; (\d+) ignored;", output
    ):
        passed += int(m.group(1))
        ignored += int(m.group(2))
    return passed, ignored


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--profile", choices=("release", "debug"), required=True)
    parser.add_argument("--mode", action="append", choices=VALID_MODES, required=True)
    parser.add_argument("--skip", action="append", default=[])
    parser.add_argument(
        "--mode-skip",
        action="append",
        default=[],
        help="MODE=PATTERN skip applied only to MODE",
    )
    parser.add_argument("--jobs", type=int, default=0)
    parser.add_argument("--test-threads", type=int, default=4)
    args = parser.parse_args()

    root = repo_root()
    cpus = os.cpu_count() or 4
    jobs = args.jobs if args.jobs > 0 else min(max(cpus // 3, 2), 8)

    mode_skips = {m: list(args.skip) for m in args.mode}
    for item in args.mode_skip:
        if "=" not in item:
            parser.error(f"--mode-skip expects MODE=PATTERN, got {item!r}")
        m, pat = item.split("=", 1)
        if m in mode_skips:
            mode_skips[m].append(pat)

    test_bins, rift_bin = build_test_binaries(root, args.profile)

    tmpdir = os.path.join(root, "target", "tmp")
    os.makedirs(tmpdir, exist_ok=True)
    base_env = dict(os.environ)
    base_env["CARGO_MANIFEST_DIR"] = root
    base_env["CARGO_PKG_VERSION"] = read_pkg_version(root)
    base_env["CARGO_TARGET_TMPDIR"] = tmpdir
    if rift_bin:
        base_env["CARGO_BIN_EXE_rift"] = rift_bin

    # Build job lists: parallel pool + serial CPU-timing tail.
    parallel_jobs = []
    serial_jobs = []
    for mode in args.mode:
        for name, label, exe in test_bins:
            job = (mode, name, label, exe)
            if name in CPU_TIMING_BINS:
                serial_jobs.append(job)
            else:
                parallel_jobs.append(job)

    # Longest-job-first across all scheduled parallel jobs (typed first on ties
    # so sync.rs in typed launches immediately at t=0).
    mode_order = {m: i for i, m in enumerate(args.mode)}
    parallel_jobs.sort(
        key=lambda j: (-HEAVY_PRIORITY.get(j[1], 0), mode_order[j[0]], j[2])
    )

    total_jobs = len(parallel_jobs) + len(serial_jobs)
    t_start = time.monotonic()
    print(
        f"running {total_jobs} test binaries ({args.profile}, modes={','.join(args.mode)}, jobs={jobs})",
        flush=True,
    )

    lock = threading.Lock()
    cond = threading.Condition(lock)
    pending = deque(parallel_jobs)
    active_bins = set()
    done_count = 0
    total_passed = 0
    total_ignored = 0
    failures = []

    def next_runnable():
        # Pick the highest-priority pending job whose binary is not currently
        # running in another mode.
        for i, job in enumerate(pending):
            if job[1] not in active_bins:
                del pending[i]
                return job
        return None

    def worker():
        nonlocal done_count, total_passed, total_ignored
        while True:
            with cond:
                while True:
                    if failures or not pending:
                        return
                    job = next_runnable()
                    if job is not None:
                        active_bins.add(job[1])
                        break
                    cond.wait()
            mode, name, label, exe = job
            rc, dt, out = run_one(
                root,
                base_env,
                mode,
                label,
                exe,
                mode_skips[mode],
                1 if name in SINGLE_THREAD_BINS else args.test_threads,
            )
            with cond:
                active_bins.discard(name)
                done_count += 1
                idx = done_count
                if rc != 0:
                    failures.append((mode, label, rc, dt, out))
                    print(
                        f"[{idx}/{total_jobs}] FAIL {mode} {label} (exit {rc}, {dt:.1f}s)",
                        file=sys.stderr,
                        flush=True,
                    )
                    print(out, file=sys.stderr, flush=True)
                else:
                    p, ign = parse_counts(out)
                    total_passed += p
                    total_ignored += ign
                    if dt >= 5.0 or idx == total_jobs or idx % 25 == 0:
                        print(
                            f"[{idx}/{total_jobs}] ok {mode} {label} ({p} passed, {dt:.1f}s)",
                            flush=True,
                        )
                cond.notify_all()

    threads = [threading.Thread(target=worker) for _ in range(jobs)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()

    if not failures and serial_jobs:
        print(
            f"running {len(serial_jobs)} CPU-timing binaries serially...",
            flush=True,
        )
        for mode, name, label, exe in serial_jobs:
            rc, dt, out = run_one(
                root,
                base_env,
                mode,
                label,
                exe,
                mode_skips[mode],
                1 if name in SINGLE_THREAD_BINS else None,
            )
            done_count += 1
            if rc != 0:
                failures.append((mode, label, rc, dt, out))
                print(
                    f"[{done_count}/{total_jobs}] FAIL {mode} {label} (exit {rc}, {dt:.1f}s)",
                    file=sys.stderr,
                    flush=True,
                )
                print(out, file=sys.stderr, flush=True)
                break
            p, ign = parse_counts(out)
            total_passed += p
            total_ignored += ign
            print(
                f"[{done_count}/{total_jobs}] ok {mode} {label} ({p} passed, {dt:.1f}s)",
                flush=True,
            )

    elapsed = time.monotonic() - t_start
    if failures:
        print(
            f"FAILED: {len(failures)} binary run(s) failed in {elapsed:.1f}s",
            file=sys.stderr,
            flush=True,
        )
        sys.exit(1)

    print(
        f"passed {total_passed} tests ({total_ignored} ignored) across {total_jobs} binaries in {elapsed:.1f}s",
        flush=True,
    )


if __name__ == "__main__":
    main()

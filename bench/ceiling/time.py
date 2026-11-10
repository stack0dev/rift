"""Times commands: 10 runs each, the minimum user plus system time, from os.wait4.

Usage, from the repository root: python3 -I bench/ceiling/time.py SPEC [RUNS]

SPEC has one command per line: `LABEL | EXPECTED | COMMAND ARGS...`, split on ` | `.
EXPECTED is the last line the command must print; a command that prints anything
else, or exits with a status other than 0, stops the script. Lines that start with
`#` and empty lines are skipped.

Prints one line per command: the label, the minimum and median seconds (user plus
system), and the peak memory in MB (the largest maximum resident size of the runs).
Started from plan 033's time10.py.
"""
import os
import statistics
import sys


def run_once(argv):
    r, w = os.pipe()
    pid = os.fork()
    if pid == 0:
        os.close(r)
        os.dup2(w, 1)
        devnull = os.open(os.devnull, os.O_WRONLY)
        os.dup2(devnull, 2)
        try:
            os.execvp(argv[0], argv)
        finally:
            os._exit(127)
    os.close(w)
    out = b""
    while True:
        chunk = os.read(r, 65536)
        if not chunk:
            break
        out += chunk
    os.close(r)
    _, status, ru = os.wait4(pid, 0)
    code = os.waitstatus_to_exitcode(status)
    lines = out.decode().strip().splitlines()
    # ru_maxrss is in bytes on macOS.
    return ru.ru_utime + ru.ru_stime, ru.ru_maxrss, code, lines[-1] if lines else ""


def main():
    spec = sys.argv[1]
    runs = int(sys.argv[2]) if len(sys.argv) > 2 else 10
    with open(spec) as f:
        lines = [l.rstrip("\n") for l in f]
    for line in lines:
        if not line.strip() or line.startswith("#"):
            continue
        label, expected, command = line.split(" | ", 2)
        argv = command.split()
        times = []
        peak = 0
        for _ in range(runs):
            t, rss, code, last = run_once(argv)
            if code != 0 or last != expected:
                sys.exit(f"{label}: status {code}, printed {last!r}, expected {expected!r}")
            times.append(t)
            peak = max(peak, rss)
        print(
            f"{label:32} min {min(times):8.4f}  median {statistics.median(times):8.4f}"
            f"  peak {peak / 1048576:8.1f} MB",
            flush=True,
        )


main()
